use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Child, ChildStdout, Command, Output, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde_json::Value;

struct Session {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Session {
    fn start(repo: &AstroRepo, args: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_astro-diagnostics"))
            .arg("session")
            .arg(repo.path())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        Self { child, output }
    }

    // Wait for each reply before editing the next file, with stdin still open.
    fn send(&mut self, line: &str) -> Value {
        writeln!(self.child.stdin.as_mut().unwrap(), "{line}").unwrap();
        let mut reply = String::new();
        self.output.read_line(&mut reply).unwrap();
        serde_json::from_str(&reply).unwrap()
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        assert!(self.child.wait().unwrap().success());
        assert!(self.output.fill_buf().unwrap().is_empty());
    }
}

#[test]
fn session_rechecks_changed_targets_and_matches_fresh_reports() {
    let repo = AstroRepo::new("session");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("src/guide.md", "# Hello");
    repo.file("src/view.mdx", "[go](./guide.md#hello)");
    let args = [
        "--rule",
        "broken-link-fragment",
        "--fail-on",
        "info",
        "--include",
        "src/view.mdx",
    ];
    let mut session = Session::start(&repo, &args);
    let fresh = || {
        let out = Command::new(env!("CARGO_BIN_EXE_astro-diagnostics"))
            .arg("check")
            .arg(repo.path())
            .args(args)
            .args(["--json", "-"])
            .output()
            .unwrap();
        stdout_json(&out)
    };
    let opened = session.send(r#"{"op":"refresh"}"#);
    assert_eq!(opened["exit_code"], 0);
    assert_eq!(opened["report"], fresh());
    assert!(opened["update"].is_null());
    repo.file("src/guide.md", "# Other");
    let changed = session.send(r#"{"op":"update","paths":["src/guide.md","src/guide.md"]}"#);
    assert_eq!(changed["exit_code"], 1);
    assert_eq!(changed["report"], fresh());
    assert_eq!(changed["update"]["reparsed"], 1);
    assert_eq!(changed["update"]["rebuilt"], false);
    repo.file("src/guide.md", "# Hello");
    repo.file("src/added.md", "# New");
    let refreshed = session.send(r#"{"op":"refresh"}"#);
    assert_eq!(refreshed["update"]["rebuilt"], true);
    assert_eq!(refreshed["report"], fresh());
    assert_eq!(refreshed["exit_code"], 0);
    session.finish();
}

#[test]
fn session_serializes_reused_entries_and_new_positions_in_the_same_reply() {
    let repo = AstroRepo::new("session-json");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("src/pages/a.md", "[link](./日本語.md)");
    repo.file("src/pages/z.md", "[link](./other.md)");
    let mut session = Session::start(&repo, &["--rule", "broken-relative-link"]);
    let first = session.send(r#"{"op":"refresh"}"#);
    assert_eq!(first["report"]["diagnostics"].as_array().unwrap().len(), 2);
    repo.file("src/pages/z.md", "\n\n[link](./other.md)");
    let next = session.send(r#"{"op":"update","paths":["src/pages/z.md"]}"#);
    let old = &first["report"]["diagnostics"];
    let new = &next["report"]["diagnostics"];
    assert_eq!(old[0], new[0]);
    assert_eq!(old[1]["fingerprint"], new[1]["fingerprint"]);
    assert_eq!(old[1]["line"], 1);
    assert_eq!(new[1]["line"], 3);
    assert_eq!(next["exit_code"], 1);
    let again = session.send(r#"{"op":"update","paths":[]}"#);
    assert_eq!(next["report"], again["report"]);
    session.finish();
}

#[test]
fn session_recovers_from_invalid_requests_and_reloads_configuration() {
    let repo = AstroRepo::new("session-retry");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("src/content/page.mdx", "---\ntitle: OK\n---\n");
    let mut session = Session::start(&repo, &[]);
    let unchanged = r#"{"op":"update","paths":[]}"#;
    assert_eq!(session.send(unchanged)["exit_code"], 0);
    repo.file("src/content/page.mdx", "# Missing title");
    for invalid in [
        "{",
        r#"{"op":"update"}"#,
        r#"{"op":"refresh","extra":1}"#,
        r#"{"op":"update","paths":["../page.mdx"]}"#,
        r#"{"op":"update","paths":["/page.mdx"]}"#,
    ] {
        let reply = session.send(invalid);
        assert_eq!(reply["exit_code"], 2);
        assert!(reply["error"].is_string());
    }
    let recovered = session.send(unchanged);
    assert!(recovered["update"].is_null());
    assert_eq!(
        recovered["report"]["diagnostics"][0]["rule"],
        "frontmatter-missing-title"
    );
    repo.file("astro-diagnostics.toml", "fail-on = 'info'");
    let configured = session.send(unchanged);
    assert_eq!(configured["exit_code"], 1);
    assert_eq!(configured["update"]["reparsed"], 0);
    repo.file("astro-diagnostics.toml", "oops = [");
    assert_eq!(session.send(unchanged)["exit_code"], 2);
    repo.file(
        "astro-diagnostics.toml",
        "disabled-rules = ['frontmatter-missing-title']",
    );
    let fixed = session.send(unchanged);
    assert_eq!(fixed["report"]["diagnostics"], serde_json::json!([]));
    session.finish();
}

#[test]
fn session_profile_records_only_the_current_request() {
    let repo = AstroRepo::new("session-profile");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("src/view.astro", "<h1>View</h1>");
    repo.file("src/other.md", "# Hello");
    let profile = repo.path().join("timings.json");
    let mut session = Session::start(&repo, &["--profile-json", profile.to_str().unwrap()]);
    let read = || serde_json::from_slice::<Value>(&fs::read(&profile).unwrap()).unwrap();
    let opened = session.send(r#"{"op":"refresh"}"#);
    assert_eq!(read()["root"]["children"][1]["name"], "open");
    let next = session.send(r#"{"op":"update","paths":["src/view.astro"]}"#);
    assert_eq!(opened["report"], next["report"]);
    let data = read();
    assert_eq!(data["root"]["name"], "cli_session");
    let phases = data["root"]["children"].as_array().unwrap();
    assert_eq!(phases[1]["name"], "update");
    assert_eq!(phases[1]["children"][0]["counts"]["read"], 1);
    assert_eq!(phases[1]["children"][0]["counts"]["reused"], 1);
    assert_eq!(phases[2]["name"], "session_check");
    session.finish();
}

#[test]
fn check_json_stdout_reports_warning_without_failing_default_error_threshold() {
    let repo = AstroRepo::new("missing-title");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/content/docs/page.mdx", "---\n---\n\n# Page\n");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    assert!(
        output.stderr.is_empty(),
        "stderr should stay quiet without --verbose: {}",
        stderr(&output),
    );

    let json = stdout_json(&output);
    assert_eq!(json["schema_version"], 1);
    assert_eq!(json["diagnostics"][0]["rule"], "frontmatter-missing-title");
    assert_eq!(json["diagnostics"][0]["severity"], "warning");
}

#[test]
fn check_survives_non_utf8_file_and_reports_parse_warning() {
    let repo = AstroRepo::new("non-utf8-page");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/content/docs/good.mdx",
        "---\n---\n\n# Good page without a title\n",
    );
    repo.file_bytes(
        "src/content/docs/broken.md",
        &[0xFF, 0xFE, 0x00, 0x41, 0x0A],
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    let json = stdout_json(&output);

    let unreadable = diagnostics_for_rule(&json, "parse-warning");
    assert_eq!(
        unreadable.len(),
        1,
        "the unreadable file must surface as a parse-warning: {json:#?}"
    );
    assert_eq!(unreadable[0]["path"], "src/content/docs/broken.md");
    assert!(
        unreadable[0]["message"]
            .as_str()
            .unwrap()
            .contains("could not be read as UTF-8"),
        "message should explain the skip: {:?}",
        unreadable[0]["message"]
    );

    let missing_title = diagnostics_for_rule(&json, "frontmatter-missing-title");
    assert_eq!(
        missing_title.len(),
        1,
        "diagnostics from readable files must still be produced, and the \
         unreadable file must not be flagged for a missing title: {json:#?}"
    );
    assert_eq!(missing_title[0]["path"], "src/content/docs/good.mdx");
}

#[test]
fn check_survives_non_utf8_component_file() {
    let repo = AstroRepo::new("non-utf8-component");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\nimport Widget from '../components/Widget.tsx';\n---\n<Widget />\n",
    );
    repo.file_bytes("src/components/Widget.tsx", &[0xC3, 0x28, 0x0A]);

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    let json = stdout_json(&output);
    // Unreadable component reads as empty source: non-interactive, so the
    // island rule stays silent (sound-first) and nothing crashes.
    let islands = diagnostics_for_rule(&json, "island-without-client-directive");
    assert!(
        islands.is_empty(),
        "an unreadable component must be treated as non-interactive: {json:#?}"
    );
}

#[test]
fn check_discovers_app_with_mts_config() {
    let repo = AstroRepo::new("mts-config");
    repo.file("astro.config.mts", "export default {};\n");
    repo.file("src/content/docs/page.mdx", "---\n---\n\n# Page\n");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    let json = stdout_json(&output);
    assert_eq!(
        json["diagnostics"][0]["rule"], "frontmatter-missing-title",
        "an app with only astro.config.mts must be discovered and analyzed: {json:#?}"
    );
}

#[test]
fn check_without_astro_config_reports_what_was_searched() {
    let repo = AstroRepo::new("no-config");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Hello</h1>\n");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .run();

    assert_exit(&output, 2);
    let err = stderr(&output);
    assert!(
        err.contains("astro.config.mjs") && err.contains("node_modules"),
        "the error must say what was searched and what is ignored: {err}"
    );
}

#[cfg(unix)]
#[test]
fn check_skips_symlinked_directories_without_panicking() {
    let outside = AstroRepo::new("symlink-target");
    outside.file(
        "linked.md",
        "---\ntitle: Linked\n---\n\n[gone](./gone.md)\n",
    );

    let repo = AstroRepo::new("symlinked-dir");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    std::os::unix::fs::symlink(outside.path(), repo.path().join("src/pages/linked"))
        .expect("symlink should be created");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    assert!(
        !stderr(&output).contains("panicked"),
        "symlinked dirs must not panic the walker: {}",
        stderr(&output)
    );
    let json = stdout_json(&output);
    let paths = json["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["path"].as_str())
        .collect::<Vec<_>>();
    assert!(
        paths.iter().all(|path| !path.contains("linked")),
        "content behind a symlink must not be analyzed: {paths:?}"
    );
}

#[cfg(unix)]
#[test]
fn check_survives_symlink_cycle() {
    let repo = AstroRepo::new("symlink-cycle");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    std::os::unix::fs::symlink(
        repo.path().join("src/pages"),
        repo.path().join("src/pages/loop"),
    )
    .expect("symlink should be created");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .run();

    assert_exit(&output, 0);
}

#[test]
fn check_fail_on_warning_promotes_warning_diagnostics_to_exit_one() {
    let repo = AstroRepo::new("missing-image-dimensions");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\n---\n<img src=\"/hero.png\" alt=\"Hero\">\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--fail-on")
        .arg("warning")
        .run();

    assert_exit(&output, 1);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("[image-missing-dimensions]"),
        "without --json -, stdout carries the human-readable report: {text}"
    );
    assert!(
        text.contains("1 warning"),
        "summary line should tally severities: {text}"
    );
}

#[test]
fn diff_fails_only_for_new_or_worsened_diagnostics() {
    let base = AstroRepo::new("diff-base");
    base.file("astro.config.mjs", "export default {};\n");
    base.file(
        "src/content/docs/page.mdx",
        "---\ntitle: Page\n---\n\n[missing](./missing.md)\n",
    );

    let head = AstroRepo::new("diff-head");
    head.file("astro.config.mjs", "export default {};\n");
    head.file(
        "src/content/docs/page.mdx",
        "---\ntitle: Page\n---\n\n[fixed](./target.md)\n",
    );
    head.file("src/content/docs/target.md", "---\ntitle: Target\n---\n");

    let output = AstroDiagnosticsCli::new()
        .arg("diff")
        .arg("--base")
        .arg(base.path())
        .arg("--head")
        .arg(head.path())
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    let json = stdout_json(&output);
    assert_eq!(json["changes"][0]["kind"], "improved");
    assert_eq!(
        json["changes"][0]["diagnostic"]["rule"],
        "broken-relative-link"
    );
}

#[test]
fn check_writes_html_and_json_artifacts_when_paths_are_provided() {
    let repo = AstroRepo::new("artifact-output");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Hello</h1>\n");
    let html = repo.path().join("astro-diagnostics-report.html");
    let json = repo.path().join("astro-diagnostics-report.json");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--html")
        .arg(&html)
        .arg("--json")
        .arg(&json)
        .run();

    assert_exit(&output, 0);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        !text.contains("schema_version"),
        "file output should not echo JSON to stdout: {text}"
    );
    assert!(
        text.contains("no diagnostics"),
        "human-readable summary still prints alongside file artifacts: {text}"
    );
    assert!(fs::read_to_string(&html)
        .unwrap()
        .contains("Astro Diagnostics Check Report"));
    assert_eq!(
        serde_json::from_str::<Value>(&fs::read_to_string(&json).unwrap()).unwrap()
            ["schema_version"],
        1,
    );
}

#[test]
fn broken_internal_doc_link_matrix_from_real_docs_repos() {
    struct Case {
        name: &'static str,
        source_path: &'static str,
        source_body: &'static str,
        target_path: &'static str,
    }

    let cases = [
        Case {
            name: "withastro_docs_locale_absolute_link",
            source_path: "src/content/docs/en/install-and-setup.mdx",
            source_body:
                "[start the dev server](/en/develop-and-build/#start-the-astro-dev-server)",
            target_path: "src/content/docs/en/develop-and-build.mdx",
        },
        Case {
            name: "withastro_starlight_root_locale_link",
            source_path: "src/content/docs/guides/overriding-components.mdx",
            source_body: "[configuration options](/guides/customization/)",
            target_path: "src/content/docs/guides/customization.mdx",
        },
        Case {
            name: "cloudflare_partial_to_docs_route",
            source_path: "src/content/partials/r2/link-to-workers-r2-api.mdx",
            source_body: "[R2 Workers API reference](/r2/api/workers/workers-api-reference/)",
            target_path: "src/content/docs/r2/api/workers/workers-api-reference.mdx",
        },
        Case {
            name: "cloudflare_content_to_custom_page_route",
            source_path: "src/content/docs/get-started/index.mdx",
            source_body: "[agent setup](/agent-setup/)",
            target_path: "src/pages/agent-setup/index.astro",
        },
        Case {
            name: "directory_index_relative_link",
            source_path: "src/content/docs/en/start.mdx",
            source_body: "[Guide](./guides/install/)",
            target_path: "src/content/docs/en/guides/install/index.mdx",
        },
        Case {
            name: "dynamic_page_route_segment",
            source_path: "src/content/docs/en/start.mdx",
            source_body: "[404](/workers/404/)",
            target_path: "src/pages/[product]/404.astro",
        },
        Case {
            name: "catch_all_page_route",
            source_path: "src/content/docs/en/start.mdx",
            source_body: "[Generated](/generated/deep/path/)",
            target_path: "src/pages/generated/[...slug].astro",
        },
        Case {
            name: "public_asset_absolute_link",
            source_path: "src/content/docs/en/start.mdx",
            source_body: "[Logo](/images/logo.png)",
            target_path: "public/images/logo.png",
        },
        Case {
            name: "mdx_jsx_href_prop",
            source_path: "src/content/docs/en/start.mdx",
            source_body: "<LinkCard href=\"/en/guides/install/\" />",
            target_path: "src/content/docs/en/guides/install.mdx",
        },
        Case {
            name: "mdx_jsx_link_prop",
            source_path: "src/content/docs/en/start.mdx",
            source_body: "<Card link=\"/en/guides/install/\" />",
            target_path: "src/content/docs/en/guides/install.mdx",
        },
    ];

    assert!(
        !cases.is_empty(),
        "the route matrix must exercise at least one case"
    );

    for case in cases {
        let repo = AstroRepo::new(case.name);
        repo.file("astro.config.mjs", "export default {};\n");
        repo.file(
            case.source_path,
            &format!("---\ntitle: Source\n---\n\n{}\n", case.source_body),
        );
        repo.file(case.target_path, "---\ntitle: Target\n---\n");

        let json = check_json_for_rule(&repo, "broken-relative-link");
        assert_eq!(
            diagnostics_for_rule(&json, "broken-relative-link").len(),
            0,
            "{} should resolve without diagnostics: {json:#?}",
            case.name,
        );
    }
}

#[test]
fn absolute_links_are_not_reported_as_broken() {
    // Root-absolute links resolve through Astro's build-time routing (redirects,
    // generated routes, integrations) that static analysis can't see, so even a
    // target with no source file must not be flagged — only relative links are.
    let repo = AstroRepo::new("absolute-link-unverified");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/content/docs/en/install-and-setup.mdx",
        "---\ntitle: Source\n---\n\n[missing](/en/not-real/#section)\n",
    );

    let json = check_json_for_rule(&repo, "broken-relative-link");
    let diagnostics = diagnostics_for_rule(&json, "broken-relative-link");

    assert!(diagnostics.is_empty(), "{json:#?}");
}

#[test]
fn broken_internal_doc_link_resolves_routes_inside_monorepo_app_roots() {
    let repo = AstroRepo::new("monorepo-app-route-index");
    repo.file("apps/docs/astro.config.mjs", "export default {};\n");
    repo.file(
        "apps/docs/src/content/docs/start.mdx",
        "---\ntitle: Source\n---\n\n[Guide](/guides/install/)\n[Logo](/images/logo.png)\n",
    );
    repo.file(
        "apps/docs/src/content/docs/guides/install.mdx",
        "---\ntitle: Target\n---\n",
    );
    repo.file("apps/docs/public/images/logo.png", "png");

    let json = check_json_for_rule(&repo, "broken-relative-link");
    assert_eq!(
        diagnostics_for_rule(&json, "broken-relative-link").len(),
        0,
        "{json:#?}",
    );
}

#[test]
fn check_counts_public_assets_but_never_analyzes_them_as_pages() {
    let repo = AstroRepo::new("asset-summary");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("public/robots.txt", "User-agent: *\n");
    repo.file("public/sample.astro", "<img src=\"example.png\" />\n");
    repo.file("public/ignored.png", "png");
    repo.file(
        "src/components/Widget.tsx",
        "export const Widget = () => null;",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--exclude")
        .arg("public/ignored.png")
        .arg("--json")
        .arg("-")
        .run();
    assert_exit(&output, 0);
    let json = stdout_json(&output);
    assert_eq!(json["workspace"]["file_count"], 2);
    assert_eq!(json["workspace"]["apps"][0]["file_count"], 2);
    assert!(json["diagnostics"].as_array().unwrap().is_empty());
}

#[test]
fn check_reports_oversized_frontmatter() {
    let repo = AstroRepo::new("oversized-frontmatter");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/content/docs/page.mdx",
        "---\ntitle: Page\nk01: v\nk02: v\nk03: v\nk04: v\nk05: v\nk06: v\nk07: v\nk08: v\nk09: v\nk10: v\nk11: v\nk12: v\nk13: v\nk14: v\nk15: v\nk16: v\nk17: v\nk18: v\nk19: v\nk20: v\n---\n\nBody\n",
    );

    let json = check_json_for_rule(&repo, "oversized-frontmatter");
    let diagnostics = diagnostics_for_rule(&json, "oversized-frontmatter");

    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["severity"], "warning");
    assert_eq!(diagnostics[0]["path"], "src/content/docs/page.mdx");
}

#[test]
fn check_reports_unused_local_import() {
    let repo = AstroRepo::new("unused-local-import");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\nimport Used from './Used.astro';\nimport Unused from './Unused.astro';\n---\n<Used />\n",
    );
    repo.file("src/pages/Used.astro", "---\n---\n");
    repo.file("src/pages/Unused.astro", "---\n---\n");

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");

    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["severity"], "warning");
    assert_eq!(
        diagnostics[0]["message"],
        "Local import `Unused` is never used."
    );
}

#[test]
fn unused_import_resolves_bindings_instead_of_matching_text() {
    let repo = AstroRepo::new("astro-bindings");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/pages/index.astro",
        r#"---
import { label, title, count, Card, value } from './lib';
const text = 'label'; // title
const object = { count: 42 };
function echo(value: string) { return value; }
---
<!-- Card -->
<p title="title">label {object.count} {['x'].map(value => value)}</p>
<script>console.log(Card)</script>
"#,
    );

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");
    assert_eq!(diagnostics.len(), 5, "{json:#?}");
    for name in ["label", "title", "count", "Card", "value"] {
        assert!(diagnostics
            .iter()
            .any(|d| d["message"] == format!("Local import `{name}` is never used.")));
    }
}

#[test]
fn unused_import_tracks_exact_statements_and_template_expressions() {
    let repo = AstroRepo::new("astro-references");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/pages/index.astro",
        r"---
import { name as label, /* note */ type Props } from './data'; const text: Props = label;
import Card from './Card.astro'; import { ignored } from './more';
import * as UI from './ui';
import { props, title, color, Icon, items, child } from './view';
export { child };
---
<Card {...props} {title} class:list={[color]} data-label=`prefix-${label}`>
  <UI.Button />{items.map(item => <Icon name={item} />)}
</Card>
",
    );

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["line"], 3);
    assert_eq!(
        diagnostics[0]["message"],
        "Local import `ignored` is never used."
    );
}

#[test]
fn unused_import_ignores_commented_imports_and_handles_compact_syntax() {
    let repo = AstroRepo::new("compact-import");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/pages/index.astro",
        "---\r\n/*\r\nimport Fake from './fake';\r\n*/\r\nimport{名前 as local}from'./real';\r\n---\r\n",
    );

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["line"], 5);
    assert_eq!(
        diagnostics[0]["message"],
        "Local import `local` is never used."
    );
}

#[test]
fn unused_import_keeps_references_when_script_or_template_syntax_is_unsupported() {
    let repo = AstroRepo::new("astro-recovery");
    repo.file("astro.config.mjs", "export default {};");
    for (name, source) in [
        (
            "script",
            "---\nimport Card from './card';\nconst x = ;\n---\n<Card />",
        ),
        (
            "unicode",
            "---\nimport 日本語 from './card';\n---\n<日本語 />",
        ),
        (
            "attribute",
            "---\nimport Card from './card';\n---\n<Card @click='go' />",
        ),
        (
            "fragment",
            "---\nimport Fragment from './card';\n---\n<Fragment />",
        ),
    ] {
        repo.file(&format!("src/pages/{name}.astro"), source);
    }

    let json = check_json_for_rule(&repo, "unused-local-import");
    assert!(
        diagnostics_for_rule(&json, "unused-local-import").is_empty(),
        "{json:#?}"
    );
}

#[test]
fn unused_import_keeps_references_after_semicolonless_side_effect_imports() {
    let repo = AstroRepo::new("side-effect-imports");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        r#"---
import Card from './Card.astro'
import {
  label as title,
  unused,
} from './labels'
import './theme.css'
import "reset.css"
const heading = title
---
<Card>{heading}</Card>
"#,
    );

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");

    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["line"], 3);
    assert_eq!(
        diagnostics[0]["message"],
        "Local import `unused` is never used."
    );
}

#[test]
fn unused_import_checks_mdx_between_imports_and_after_a_stylesheet() {
    let repo = AstroRepo::new("mdx-side-effect-import");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/guide.mdx",
        "---\ntitle: Café\n---\nimport Intro from './Intro.astro'\n\n<Intro />\n\nimport Note from './Note.astro'\nimport './theme.css'\n\n<Note />\n",
    );

    let json = check_json_for_rule(&repo, "unused-local-import");
    assert!(
        diagnostics_for_rule(&json, "unused-local-import").is_empty(),
        "{json:#?}"
    );
}

#[test]
fn unused_import_respects_mdx_comments_and_same_line_exports() {
    let repo = AstroRepo::new("mdx-import-syntax");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/guide.mdx",
        r"import { Card /* rendered */, Dead } from './ui';
import Note from './Note.astro'; export const note = Note;
import {
    Box as Panel, // the component's alias
    Badge
} from './widgets';

{/*
import Hidden from './Hidden.astro';
*/ }

<Card /><Panel /><Badge />
",
    );

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["line"], 1);
    assert_eq!(
        diagnostics[0]["message"],
        "Local import `Dead` is never used."
    );
}

fn reported_names<'a>(json: &'a Value, rule: &str) -> Vec<&'a str> {
    let mut names: Vec<_> = diagnostics_for_rule(json, rule)
        .iter()
        .map(|d| d["message"].as_str().unwrap().split('`').nth(1).unwrap())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn mdx_hydration_uses_the_requested_export_per_binding() {
    let repo = AstroRepo::new("mdx-binding-targets");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/ui.tsx",
        concat!(
            "export function Label() { return <span>Label</span> }\n",
            "export function Counter() { return <button onClick={() => alert('ok')}/> }\n",
            "export default Counter;\n",
        ),
    );
    repo.file(
        "src/barrel.ts",
        "export { Label as default, Counter as Action } from './ui';",
    );
    repo.file(
        "src/page.mdx",
        r"import Main, { Label as Static, Counter as Active } from './ui';
import Plain, { Action as Click } from './barrel';
import * as UI from './ui';
import type { Counter as TypeOnly } from './ui';

<Main /><Static /><Active /><Plain /><Click /><UI.Label /><UI.Counter /><TypeOnly />
<Click client:load />
",
    );
    let rule = "island-without-client-directive";
    let json = check_json_for_rule_with_exit(&repo, rule, 1);
    assert_eq!(
        reported_names(&json, rule),
        ["Active", "Click", "Main", "UI.Counter"],
        "{json:#?}"
    );
}

#[test]
fn mdx_expression_islands_resolve_imports_in_their_lexical_scope() {
    let repo = AstroRepo::new("mdx-expression-islands");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/ui.tsx",
        "export function Counter() { return <button onClick={() => alert('ok')}/> }",
    );
    repo.file(
        "src/page.mdx",
        r#"import { Counter as Hit, Counter as Shadow } from './ui';
import * as UI from './ui';
import type { Counter as TypeOnly } from './ui';

日本語 {[1].map(x => <Hit value={x} />)}
{[1].map(Shadow => <Shadow />)}
{[1].map(UI => <UI.Counter />)}
{ok && <UI.Counter client:visible />}
<Wrapper slot={<UI.Counter />} />
{ok && <TypeOnly />}
{"<Hit />"} {/* <Hit /> */}
`{ok && <Hit />}`
"#,
    );
    let rule = "island-without-client-directive";
    let json = check_json_for_rule_with_exit(&repo, rule, 1);
    assert_eq!(
        reported_names(&json, rule),
        ["Hit", "UI.Counter"],
        "{json:#?}"
    );
    let warnings = diagnostics_for_rule(&json, rule);
    assert_eq!(warnings[0]["line"], 5);
    assert_eq!(warnings[1]["line"], 9);
    let rule = "unused-local-import";
    let json = check_json_for_rule(&repo, rule);
    // A value reference in JSX cannot use a type-only binding.
    assert_eq!(
        reported_names(&json, rule),
        ["Shadow", "TypeOnly"],
        "{json:#?}"
    );
}

#[test]
fn mdx_unused_import_requires_a_reference_to_the_imported_binding() {
    let repo = AstroRepo::new("mdx-usage");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/page.mdx",
        r#"---
title: Front
---
import { Front, Text, Comment, Shadow, Quoted, Code, Prop, Key } from './unused';
import { Card as Panel, data, attrs, inner, external, nested, exposed, Inside } from './used';

export const value = external;
export { exposed as publicValue };

Text and `Code` {/* <Comment /> */}

```jsx
<Code />
```

<Panel Prop="Quoted" value={data.Key} {...attrs} />
{[1].map(Shadow => <span>{Shadow}</span>)}
{[1].map(x => <Inside value={nested(x)} />)}
{({Key: inner, label: "Quoted"})}
"#,
    );
    let rule = "unused-local-import";
    let json = check_json_for_rule(&repo, rule);
    assert_eq!(
        reported_names(&json, rule),
        ["Code", "Comment", "Front", "Key", "Prop", "Quoted", "Shadow", "Text"],
        "{json:#?}"
    );
}

#[test]
fn island_rule_distinguishes_shadowed_globals_from_aliased_hooks() {
    let repo = AstroRepo::new("island-bindings");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/pages/index.astro",
        "---\nimport Label from './Label.tsx';\nimport Counter from './Counter.tsx';\n---\n<Label /><Counter />",
    );
    repo.file(
        "src/pages/Label.tsx",
        "export default function Label({ window }) { return <span>{window}</span>; }",
    );
    repo.file(
        "src/pages/Counter.tsx",
        "import { useState as state } from 'react'; export default function Counter() { const [n] = state<number>(0); return <b>{n}</b>; }",
    );

    let json = check_json_for_rule_with_exit(&repo, "island-without-client-directive", 1);
    let diagnostics = diagnostics_for_rule(&json, "island-without-client-directive");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap()
        .contains("`Counter`"));
}

#[test]
fn island_without_client_directive_survives_complex_attribute_expressions() {
    let repo = AstroRepo::new("island-complex-attrs");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\nimport { Foo, Bar, Baz } from '../components/islands.tsx';\n---\n<Foo code={\"a } b { c\"} />\n<Bar code={`x ${ obj.f({k: 1}) } y`} />\n<Baz code={/* } */ value} />\n",
    );
    repo.file(
        "src/components/islands.tsx",
        "import { useState } from 'react';\nexport function Foo() { const [x] = useState(0); return <button>{x}</button>; }\nexport function Bar() { return <button onClick={() => {}}>Bar</button>; }\nexport function Baz() { return <span>{window.location.href}</span>; }\n",
    );

    let json = check_json_for_rule_with_exit(&repo, "island-without-client-directive", 1);
    let diagnostics = diagnostics_for_rule(&json, "island-without-client-directive");
    let names = diagnostics
        .iter()
        .map(|diagnostic| diagnostic["message"].as_str().unwrap())
        .collect::<Vec<_>>();

    assert_eq!(diagnostics.len(), 3, "{json:#?}");
    assert!(names.iter().any(|message| message.contains("`Foo`")));
    assert!(names.iter().any(|message| message.contains("`Bar`")));
    assert!(names.iter().any(|message| message.contains("`Baz`")));
}

#[test]
fn island_without_client_directive_accepts_all_client_directives() {
    let repo = AstroRepo::new("island-client-directives");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\nimport { Load, Idle, Visible, Media, Only, Future } from '../components/islands.tsx';\n---\n<Load client:load />\n<Idle client:idle />\n<Visible client:visible />\n<Media client:media=\"(min-width: 40rem)\" />\n<Only client:only=\"react\" />\n<Future client:experimental />\n",
    );

    let json = check_json_for_rule(&repo, "island-without-client-directive");

    assert!(
        diagnostics_for_rule(&json, "island-without-client-directive").is_empty(),
        "{json:#?}"
    );
}

#[test]
fn island_rules_count_nested_component_candidates_from_astro_and_mdx() {
    let astro = AstroRepo::new("nested-astro-islands");
    astro.file("astro.config.mjs", "export default {};\n");
    astro.file(
        "src/pages/index.astro",
        "---\n---\n<Shell>\n  <A client:load />\n  <B client:load />\n  <C client:load />\n  <D client:load />\n</Shell>\n",
    );

    let astro_json = check_json_for_rule(&astro, "client-load-overuse");
    assert_eq!(
        diagnostics_for_rule(&astro_json, "client-load-overuse").len(),
        1,
        "{astro_json:#?}"
    );

    let mdx = AstroRepo::new("nested-mdx-islands");
    mdx.file("astro.config.mjs", "export default {};\n");
    mdx.file(
        "src/content/docs/page.mdx",
        "---\ntitle: Page\n---\n\n<Shell>\n  <A client:load />\n  <B client:load />\n  <C client:load />\n  <D client:load />\n</Shell>\n",
    );

    let mdx_json = check_json_for_rule(&mdx, "client-load-overuse");
    assert_eq!(
        diagnostics_for_rule(&mdx_json, "client-load-overuse").len(),
        1,
        "{mdx_json:#?}"
    );
}

#[test]
fn island_extraction_ignores_raw_text_bodies() {
    let repo = AstroRepo::new("raw-text-islands");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\nimport Scripted from '../components/Scripted.tsx';\n---\n<script>\n  const html = '<Scripted />';\n</script>\n<style>\n  .x::before { content: '<Scripted />'; }\n</style>\n",
    );

    let json = check_json_for_rule(&repo, "island-without-client-directive");

    assert!(
        diagnostics_for_rule(&json, "island-without-client-directive").is_empty(),
        "{json:#?}"
    );
}

#[test]
fn check_reports_heading_level_skipped() {
    let repo = AstroRepo::new("heading-level-skipped");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\n---\n<h1>Top</h1>\n<h3>Skipped</h3>\n",
    );

    let json = check_json_for_rule(&repo, "heading-level-skipped");
    let diagnostics = diagnostics_for_rule(&json, "heading-level-skipped");

    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["severity"], "warning");
    assert_eq!(
        diagnostics[0]["message"],
        "Heading level skips from h1 to h3."
    );
}

#[test]
fn check_reports_duplicate_frontmatter_title() {
    let repo = AstroRepo::new("duplicate-frontmatter-title");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/content/docs/a.mdx", "---\ntitle: Same Title\n---\nA\n");
    repo.file("src/content/docs/b.mdx", "---\ntitle: Same Title\n---\nB\n");
    repo.file("src/content/docs/c.mdx", "---\ntitle: Unique\n---\nC\n");

    let json = check_json_for_rule(&repo, "duplicate-frontmatter-title");
    let diagnostics = diagnostics_for_rule(&json, "duplicate-frontmatter-title");

    assert_eq!(diagnostics.len(), 2, "{json:#?}");
    let paths: Vec<&str> = diagnostics
        .iter()
        .map(|diagnostic| diagnostic["path"].as_str().unwrap())
        .collect();
    assert!(paths.contains(&"src/content/docs/a.mdx"));
    assert!(paths.contains(&"src/content/docs/b.mdx"));
    assert!(diagnostics.iter().all(|diagnostic| diagnostic["message"]
        .as_str()
        .unwrap()
        .contains("Same Title")));
}

#[test]
fn check_reports_image_missing_alt_text() {
    let repo = AstroRepo::new("image-missing-alt-text");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\n---\n<img src=\"/missing.png\" width=\"100\" height=\"100\">\n<img src=\"/empty.png\" alt=\"\" width=\"100\" height=\"100\">\n<img src=\"/good.png\" alt=\"Good\" width=\"100\" height=\"100\">\n",
    );

    let json = check_json_for_rule(&repo, "image-missing-alt-text");
    let diagnostics = diagnostics_for_rule(&json, "image-missing-alt-text");

    assert_eq!(diagnostics.len(), 2, "{json:#?}");
    assert!(diagnostics
        .iter()
        .all(|diagnostic| diagnostic["severity"] == "warning"));
}

#[test]
fn check_does_not_flag_duplicate_titles_across_directories() {
    // The same title in separate directories — notably i18n locale trees —
    // is expected, not a collision. Only sibling pages should be flagged.
    let repo = AstroRepo::new("duplicate-title-i18n");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/content/docs/en/page.mdx",
        "---\ntitle: Layouts\n---\nA\n",
    );
    repo.file(
        "src/content/docs/de/page.mdx",
        "---\ntitle: Layouts\n---\nB\n",
    );

    let json = check_json_for_rule(&repo, "duplicate-frontmatter-title");
    let diagnostics = diagnostics_for_rule(&json, "duplicate-frontmatter-title");

    assert!(
        diagnostics.is_empty(),
        "translations in separate locale dirs must not collide: {json:#?}"
    );
}

#[test]
fn check_ignores_markup_outside_src() {
    // Repo-meta markdown (README, `.github/`, …) is not Astro content and must
    // not be analyzed, even though it shares the `.md` extension.
    let repo = AstroRepo::new("outside-src");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Hi</h1>\n");
    repo.file(
        "README.md",
        "---\ntitle: Readme\n---\n\n[broken](./does-not-exist.md)\n",
    );
    repo.file(".github/PULL_REQUEST_TEMPLATE.md", "[broken](./nope.md)\n");

    let json = check_json_for_rule(&repo, "broken-relative-link");
    let diagnostics = diagnostics_for_rule(&json, "broken-relative-link");

    assert!(
        diagnostics.is_empty(),
        "markdown outside src/ must be ignored: {json:#?}"
    );
}

#[test]
fn heading_level_skip_reports_the_offending_heading_line() {
    let repo = AstroRepo::new("heading-skip-line");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\n---\n<h1>One</h1>\n<h2>Two</h2>\n<h4>Four</h4>\n",
    );

    let json = check_json_for_rule(&repo, "heading-level-skipped");
    let diagnostics = diagnostics_for_rule(&json, "heading-level-skipped");

    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    // Line numbers are source-absolute: the `<h4>` sits on file line 5
    // (after the two frontmatter delimiter lines).
    assert_eq!(diagnostics[0]["line"], 5, "{json:#?}");
}

#[test]
fn check_detects_unused_import_via_tsconfig_path_alias() {
    // Local component imports in real Astro projects use tsconfig path aliases
    // (`@/…`), not just `./…`. The rule must resolve aliases to flag them.
    let repo = AstroRepo::new("unused-alias-import");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "tsconfig.json",
        "{\n  \"compilerOptions\": {\n    \"paths\": { \"@/*\": [\"./src/*\"] }\n  }\n}\n",
    );
    repo.file(
        "src/pages/index.astro",
        "---\nimport Used from \"@/components/Used.astro\";\nimport Unused from \"@/components/Unused.astro\";\n---\n<Used />\n",
    );
    repo.file("src/components/Used.astro", "---\n---\n");
    repo.file("src/components/Unused.astro", "---\n---\n");

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");

    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap()
        .contains("Unused"));
}

#[test]
fn unused_import_only_uses_aliases_visible_from_the_importing_app() {
    let repo = AstroRepo::new("sibling-imports");
    repo.file("docs/astro.config.mjs", "export default {};");
    repo.file("shop/astro.config.mjs", "export default {};");
    repo.file(
        "docs/tsconfig.json",
        r#"{"compilerOptions":{"paths":{"@ui/*":["./src/components/*"]}}}"#,
    );
    repo.file("docs/src/components/Card.astro", "<div />");
    for app in ["docs", "shop"] {
        repo.file(
            &format!("{app}/src/pages/index.astro"),
            "---\nimport Card from '@ui/Card';\n---\n<p>Hello</p>",
        );
    }

    let json = check_json_for_rule(&repo, "unused-local-import");
    let diagnostics = diagnostics_for_rule(&json, "unused-local-import");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["path"], "docs/src/pages/index.astro");
}

#[test]
fn unresolved_component_only_suppresses_prop_findings_in_its_own_app() {
    let repo = AstroRepo::new("sibling-props");
    for app in ["docs", "shop"] {
        repo.file(&format!("{app}/astro.config.mjs"), "export default {};");
        repo.file(
            &format!("{app}/src/components/Card.astro"),
            "---\ninterface Props {\n  title: string;\n}\n---\n<div />",
        );
        repo.file(
            &format!("{app}/src/pages/index.astro"),
            "---\nimport Card from '../components/Card.astro';\n---\n<Card />",
        );
    }
    repo.file(
        "shop/src/pages/other.astro",
        "---\nimport Card from './missing/Card.astro';\n---\n<Card title='Hi' />",
    );

    let json = check_json_for_rule(&repo, "unused-component-prop");
    let diagnostics = diagnostics_for_rule(&json, "unused-component-prop");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["path"], "docs/src/components/Card.astro");
}

#[test]
fn nested_app_prefers_its_own_alias_and_can_fall_back_to_the_root() {
    let repo = AstroRepo::new("nested-aliases");
    for prefix in ["", "docs/"] {
        repo.file(&format!("{prefix}astro.config.mjs"), "export default {};");
        repo.file(
            &format!("{prefix}tsconfig.json"),
            r#"{"compilerOptions":{"paths":{"@ui/*":["./src/components/*"]}}}"#,
        );
    }
    let component = "---\ninterface Props {\n  title: string;\n}\n---\n<div />";
    repo.file("src/components/Card.astro", component);
    repo.file("src/components/Link.astro", component);
    repo.file("docs/src/components/Card.astro", component);
    repo.file(
        "docs/src/pages/index.astro",
        "---\nimport Card from '@ui/Card.astro';\nimport Link from '@ui/Link.astro';\n---\n<Card /><Link />",
    );

    let json = check_json_for_rule(&repo, "unused-component-prop");
    let paths = diagnostics_for_rule(&json, "unused-component-prop")
        .into_iter()
        .map(|d| d["path"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        [
            "docs/src/components/Card.astro",
            "src/components/Link.astro"
        ]
    );
}

#[test]
fn unused_component_prop_reports_props_no_caller_passes() {
    let repo = AstroRepo::new("unused-component-prop");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/components/Card.astro",
        "---\ninterface Props {\n  title: string;\n  subtitle: string;\n}\nconst { title, subtitle } = Astro.props;\n---\n<div>{title}{subtitle}</div>\n",
    );
    repo.file(
        "src/pages/index.astro",
        "---\nimport Card from \"../components/Card.astro\";\n---\n<Card title=\"Hi\" />\n",
    );

    let json = check_json_for_rule(&repo, "unused-component-prop");
    let diagnostics = diagnostics_for_rule(&json, "unused-component-prop");

    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["path"], "src/components/Card.astro");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap()
        .contains("subtitle"));
}

#[test]
fn unused_component_prop_bails_on_spread_call_site() {
    let repo = AstroRepo::new("unused-component-prop-spread");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/components/Card.astro",
        "---\ninterface Props {\n  title: string;\n  subtitle: string;\n}\n---\n<div></div>\n",
    );
    repo.file(
        "src/pages/index.astro",
        "---\nimport Card from \"../components/Card.astro\";\nconst rest = getProps();\n---\n<Card {...rest} title=\"Hi\" />\n",
    );

    let json = check_json_for_rule(&repo, "unused-component-prop");
    assert!(
        diagnostics_for_rule(&json, "unused-component-prop").is_empty(),
        "{json:#?}"
    );
}

#[test]
fn unused_component_prop_skips_components_with_no_call_sites() {
    let repo = AstroRepo::new("unused-component-prop-orphan");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/components/Card.astro",
        "---\ninterface Props {\n  title: string;\n}\n---\n<div></div>\n",
    );

    let json = check_json_for_rule(&repo, "unused-component-prop");
    assert!(
        diagnostics_for_rule(&json, "unused-component-prop").is_empty(),
        "{json:#?}"
    );
}

#[test]
fn unused_component_prop_collects_call_sites_across_excluded_files() {
    // Soundness: a prop passed only from an --excluded file must NOT be reported
    // as unused — call-site collection ignores include/exclude.
    let repo = AstroRepo::new("unused-component-prop-exclude");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/components/Card.astro",
        "---\ninterface Props {\n  title: string;\n  subtitle: string;\n}\n---\n<div></div>\n",
    );
    repo.file(
        "src/pages/a.astro",
        "---\nimport Card from \"../components/Card.astro\";\n---\n<Card title=\"x\" />\n",
    );
    repo.file(
        "src/pages/b.astro",
        "---\nimport Card from \"../components/Card.astro\";\n---\n<Card subtitle=\"y\" />\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--rule")
        .arg("unused-component-prop")
        .arg("--exclude")
        .arg("src/pages/b.astro")
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    let json = stdout_json(&output);
    assert!(
        diagnostics_for_rule(&json, "unused-component-prop").is_empty(),
        "subtitle is passed from an excluded file and must not be flagged: {json:#?}"
    );
}

#[test]
fn unused_component_prop_uses_callers_outside_the_include_pattern() {
    let repo = AstroRepo::new("prop-included-component");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/components/Card.astro",
        "---\ninterface Props {\n  title: string;\n  subtitle: string;\n}\n---\n<div></div>\n",
    );
    repo.file(
        "src/pages/index.astro",
        "---\nimport Card from \"../components/Card.astro\";\n---\n<Card title=\"x\" />\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--include")
        .arg("src/components/**")
        .arg("--rule")
        .arg("unused-component-prop")
        .arg("--json")
        .arg("-")
        .run();
    assert_exit(&output, 0);
    let json = stdout_json(&output);
    assert_eq!(json["workspace"]["file_count"], 1);
    let diagnostics = diagnostics_for_rule(&json, "unused-component-prop");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap()
        .contains("subtitle"));
}

#[test]
fn island_without_directive_is_detected_through_tsconfig_alias_import() {
    let repo = AstroRepo::new("alias-island");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "tsconfig.json",
        "{\n  \"compilerOptions\": {\n    \"paths\": { \"@/*\": [\"./src/*\"] }\n  }\n}\n",
    );
    repo.file(
        "src/components/Counter.tsx",
        "import { useState } from \"react\";\nexport default function Counter() {\n  const [n, setN] = useState(0);\n  return <button onClick={() => setN(n + 1)}>{n}</button>;\n}\n",
    );
    repo.file(
        "src/pages/index.astro",
        "---\nimport Counter from \"@/components/Counter.tsx\";\n---\n<Counter />\n",
    );

    let json = check_json_for_rule_with_exit(&repo, "island-without-client-directive", 1);
    let diagnostics = diagnostics_for_rule(&json, "island-without-client-directive");
    assert_eq!(
        diagnostics.len(),
        1,
        "alias-imported interactive island without a client directive must be flagged: {json:#?}"
    );
}

#[test]
fn baseline_saved_report_enables_diff_without_rechecking_base() {
    let repo = AstroRepo::new("baseline-workflow");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/content/docs/page.mdx",
        "---\ntitle: Page\n---\n\n[missing](./missing.md)\n",
    );
    let baseline = repo.path().join("baseline.json");

    // Save the baseline; exit 1 is fine (the broken link is an error).
    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--save-baseline")
        .arg(&baseline)
        .run();
    assert_exit(&output, 1);
    assert!(baseline.exists(), "baseline file must be written");

    // Fix the link, introduce a new warning-level issue.
    repo.file(
        "src/content/docs/page.mdx",
        "---\ntitle: Page\n---\n\n[fixed](./target.md)\n",
    );
    repo.file("src/content/docs/target.md", "---\ntitle: Target\n---\n");
    repo.file("src/content/docs/untitled.md", "---\n---\nBody\n");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--baseline")
        .arg(&baseline)
        .arg("--json")
        .arg("-")
        .run();
    // New diagnostics are warnings; the default error threshold keeps exit 0.
    assert_exit(&output, 0);
    let json = stdout_json(&output);
    let kinds = json["changes"]
        .as_array()
        .expect("diff changes should be an array")
        .iter()
        .map(|change| change["kind"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        kinds.contains(&"improved".to_owned()),
        "fixed broken link must show as improved: {json:#?}"
    );
    assert!(
        kinds.contains(&"new".to_owned()),
        "the added untitled page must show as new: {json:#?}"
    );

    // Promoting warnings to failures makes the regression fail the run.
    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--baseline")
        .arg(&baseline)
        .arg("--fail-on")
        .arg("warning")
        .run();
    assert_exit(&output, 1);
}

#[test]
fn baseline_and_diff_share_output_and_use_the_head_threshold() {
    let base = AstroRepo::new("compare-base");
    let head = AstroRepo::new("compare-head");
    for repo in [&base, &head] {
        repo.file("astro.config.mjs", "export default {};");
        repo.file("src/pages/index.astro", "<h1>Hello</h1>");
    }
    head.file("astro-diagnostics.toml", "fail-on = \"warning\"\n");
    head.file("src/content/untitled.md", "---\n---\nBody\n");
    let baseline = base.path().join("baseline.json");
    let save = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(base.path())
        .arg("--save-baseline")
        .arg(&baseline)
        .run();
    assert_exit(&save, 0);

    let from_file = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(head.path())
        .arg("--baseline")
        .arg(&baseline);
    let from_checkout = AstroDiagnosticsCli::new()
        .arg("diff")
        .arg("--base")
        .arg(base.path())
        .arg("--head")
        .arg(head.path());

    let compare = |command: AstroDiagnosticsCli, name: &str| {
        let html = base.path().join(name);
        let output = command
            .arg("--json")
            .arg("-")
            .arg("--html")
            .arg(&html)
            .arg("--verbose")
            .run();
        assert_exit(&output, 1);
        assert_eq!(stdout_json(&output)["changes"][0]["kind"], "new");
        assert!(stderr(&output).contains("Completed diff with 1 change"));
        (output.stdout, fs::read(html).unwrap())
    };
    assert_eq!(
        compare(from_file, "baseline.html"),
        compare(from_checkout, "diff.html")
    );
}

#[test]
fn report_write_errors_are_printed_once_before_any_text_output() {
    let repo = AstroRepo::new("write-error");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("src/pages/index.astro", "<h1>Hello</h1>");
    let check = AstroDiagnosticsCli::new().arg("check").arg(repo.path());
    let diff = AstroDiagnosticsCli::new()
        .arg("diff")
        .arg("--base")
        .arg(repo.path())
        .arg("--head")
        .arg(repo.path());
    for command in [check, diff] {
        let output = command
            .arg("--json")
            .arg(repo.path().join("missing/report.json"))
            .run();
        assert_exit(&output, 2);
        assert!(output.stdout.is_empty());
        assert_eq!(stderr(&output).matches("report.json").count(), 1);
    }
}

#[test]
fn baseline_with_invalid_json_is_an_invocation_error() {
    let repo = AstroRepo::new("baseline-invalid");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Hi</h1>\n");
    repo.file("stale.json", "{ not json }");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--baseline")
        .arg(repo.path().join("stale.json"))
        .run();
    assert_exit(&output, 2);
    assert!(
        stderr(&output).contains("Invalid baseline report"),
        "corrupt baseline must be a loud invocation error"
    );
}

#[test]
fn astro_assets_image_components_are_checked_for_dimensions_and_alt() {
    let repo = AstroRepo::new("astro-assets-image");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        concat!(
            "---\n",
            "import { Image } from \"astro:assets\";\n",
            "import hero from \"../assets/hero.png\";\n",
            "---\n",
            "<Image src=\"https://example.com/a.png\" alt=\"Remote without dims\" />\n",
            "<Image src={hero} alt=\"Imported asset infers dims\" />\n",
            "<Image src=\"https://example.com/b.png\" width=\"10\" height=\"5\" />\n",
            "<Image src=\"https://example.com/c.png\" inferSize alt=\"inferSize opts out\" />\n",
        ),
    );

    let json = check_json_for_rule(&repo, "image-missing-dimensions");
    let dims = diagnostics_for_rule(&json, "image-missing-dimensions");
    assert_eq!(
        dims.len(),
        1,
        "only the remote string-src Image without dimensions may be flagged: {json:#?}"
    );
    assert_eq!(dims[0]["line"], 5);

    let json = check_json_for_rule(&repo, "image-missing-alt-text");
    let alts = diagnostics_for_rule(&json, "image-missing-alt-text");
    assert_eq!(
        alts.len(),
        1,
        "only the Image with no alt attribute may be flagged: {json:#?}"
    );
    assert_eq!(alts[0]["line"], 7);
}

#[test]
fn astro_diagnostics_toml_fail_on_and_disabled_rules_apply_without_flags() {
    let repo = AstroRepo::new("config-fail-on");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\n---\n<img src=\"/hero.png\" alt=\"Hero\">\n",
    );

    // fail-on = "warning" promotes the CLS warning to exit 1 without any flag.
    repo.file("astro-diagnostics.toml", "fail-on = \"warning\"\n");
    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .run();
    assert_exit(&output, 1);

    // An explicit CLI flag still wins over the config value.
    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--fail-on")
        .arg("error")
        .run();
    assert_exit(&output, 0);

    // Disabling the rule removes the diagnostic entirely.
    repo.file(
        "astro-diagnostics.toml",
        "fail-on = \"warning\"\ndisabled-rules = [\"image-missing-dimensions\"]\n",
    );
    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();
    assert_exit(&output, 0);
    let json = stdout_json(&output);
    assert!(
        diagnostics_for_rule(&json, "image-missing-dimensions").is_empty(),
        "disabled-rules must drop the rule from the default selection: {json:#?}"
    );
}

#[test]
fn astro_diagnostics_toml_unknown_disabled_rule_is_an_invocation_error() {
    let repo = AstroRepo::new("config-unknown-rule");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Hi</h1>\n");
    repo.file(
        "astro-diagnostics.toml",
        "disabled-rules = [\"no-such-rule\"]\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .run();
    assert_exit(&output, 2);
    assert!(
        stderr(&output).contains("no-such-rule"),
        "typo in disabled-rules must be reported, not silently ignored"
    );
}

#[test]
fn broken_relative_link_skips_content_outside_pages_and_content_dirs() {
    // Modeled on astrowind: posts live in `src/data/post/` and are served
    // through a `[...blog]` catch-all with custom permalinks, so the file
    // tree says nothing about where their relative links land at runtime.
    let repo = AstroRepo::new("relative-links-data-dir");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/[...blog]/index.astro",
        "---\n---\n<h1>Post</h1>\n",
    );
    repo.file(
        "src/pages/landing/lead-generation.astro",
        "---\n---\n<h1>LP</h1>\n",
    );
    repo.file(
        "src/data/post/landing.md",
        "---\ntitle: Landing pages\n---\n\n[lead gen](landing/lead-generation)\n",
    );
    // A file with a file-derived route must still be checked.
    repo.file(
        "src/content/docs/guide.md",
        "---\ntitle: Guide\n---\n\n[gone](./gone.md)\n",
    );

    let json = check_json_for_rule_with_exit(&repo, "broken-relative-link", 1);
    let broken = diagnostics_for_rule(&json, "broken-relative-link");
    assert_eq!(
        broken.len(),
        1,
        "only the src/content file may report; src/data must be skipped: {json:#?}"
    );
    assert_eq!(broken[0]["path"], "src/content/docs/guide.md");
}

#[test]
fn broken_relative_link_resolves_sibling_page_via_directory_urls() {
    // Modeled on tauri-docs: with directory-format URLs, `../opener/` from
    // `plugin/shell.mdx` (served at /plugin/shell/) is the sibling page
    // `plugin/opener.mdx`, not a `plugin/`-parent path.
    let repo = AstroRepo::new("relative-links-sibling");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/content/docs/plugin/shell.mdx",
        "---\ntitle: Shell\n---\n\n[opener](../opener/)\n\n[gone](../gone/)\n",
    );
    repo.file(
        "src/content/docs/plugin/opener.mdx",
        "---\ntitle: Opener\n---\n\nok\n",
    );

    let json = check_json_for_rule_with_exit(&repo, "broken-relative-link", 1);
    let broken = diagnostics_for_rule(&json, "broken-relative-link");
    assert_eq!(
        broken.len(),
        1,
        "the sibling page resolves via the page-as-directory base; only the \
         truly missing target reports: {json:#?}"
    );
    assert!(broken[0]["message"].as_str().unwrap().contains("../gone/"));
}

#[test]
fn frontmatter_with_regex_literal_or_leading_blank_line_parses_cleanly() {
    let repo = AstroRepo::new("frontmatter-edge-cases");
    repo.file("astro.config.mjs", "export default {};\n");
    // Regex literal with quotes inside .astro frontmatter (astro.build's
    // StripWidth.astro pattern).
    repo.file(
        "src/pages/strip.astro",
        "---\nlet html = await Astro.slots.render('default');\nhtml = html.replace(/width=\"[^\"]+\"/, '');\n---\n<Fragment set:html={html} />\n",
    );
    // Leading blank line before the fence (biome-website pattern).
    repo.file(
        "src/content/docs/guide.mdx",
        "\n---\ntitle: Getting Started\n---\n\n# Guide\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    let json = stdout_json(&output);
    assert!(
        diagnostics_for_rule(&json, "parse-warning").is_empty(),
        "regex literal must not trigger unterminated-frontmatter: {json:#?}"
    );
    assert!(
        diagnostics_for_rule(&json, "frontmatter-missing-title").is_empty(),
        "title after a leading blank line must be recognized: {json:#?}"
    );
}

#[test]
fn broken_absolute_link_detected_on_plain_pages_only_site() {
    let repo = AstroRepo::new("absolute-links-plain");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    repo.file("src/pages/guides/setup.md", "---\ntitle: Setup\n---\nok\n");
    repo.file("src/pages/blog/[slug].astro", "---\n---\n<h1>Post</h1>\n");
    repo.file("public/robots.txt", "User-agent: *\n");
    repo.file(
        "src/pages/links.md",
        concat!(
            "---\ntitle: Links\n---\n\n",
            "[home](/)\n",
            "[setup](/guides/setup/)\n",
            "[post](/blog/some-post/)\n",
            "[robots](/robots.txt)\n",
            "[missing](/guides/uninstall/)\n",
        ),
    );

    let json = check_json_for_rule(&repo, "broken-absolute-link");
    let broken = diagnostics_for_rule(&json, "broken-absolute-link");
    assert_eq!(
        broken.len(),
        1,
        "static route, dynamic prefix, and public file links resolve; only the \
         missing route reports: {json:#?}"
    );
    assert!(broken[0]["message"]
        .as_str()
        .unwrap()
        .contains("/guides/uninstall/"));
}

#[test]
fn broken_absolute_link_fires_when_config_only_mentions_base_like_identifiers() {
    // `baseUrl`/`basePath`/`database` contain the keyword `base` as a
    // substring but are not the route-shaping `base` option: the verification
    // gate must stay open.
    let repo = AstroRepo::new("absolute-links-base-like");
    repo.file(
        "astro.config.mjs",
        concat!(
            "// basePath and baseUrl are documented in the README\n",
            "const database = null;\n",
            "export default { site: 'https://example.com' };\n",
        ),
    );
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    repo.file(
        "src/pages/links.md",
        "---\ntitle: Links\n---\n\n[missing](/guides/uninstall/)\n",
    );

    let json = check_json_for_rule(&repo, "broken-absolute-link");
    let broken = diagnostics_for_rule(&json, "broken-absolute-link");
    assert_eq!(
        broken.len(),
        1,
        "base-like identifiers must not close the route verification gate: {json:#?}"
    );
}

#[test]
fn broken_absolute_link_stays_silent_when_routes_are_not_enumerable() {
    // Content collections can generate routes statically invisible to astro-diagnostics,
    // so the completeness gate must keep the rule silent.
    let repo = AstroRepo::new("absolute-links-gated");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    repo.file(
        "src/content/docs/guide.md",
        "---\ntitle: Guide\n---\n\n[maybe-generated](/api/reference/)\n",
    );

    let json = check_json_for_rule(&repo, "broken-absolute-link");
    assert!(
        diagnostics_for_rule(&json, "broken-absolute-link").is_empty(),
        "content collections must close the verification gate: {json:#?}"
    );

    // Same for a config that mentions redirects.
    let repo = AstroRepo::new("absolute-links-redirects");
    repo.file(
        "astro.config.mjs",
        "export default { redirects: { '/old/': '/new/' } };\n",
    );
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    repo.file(
        "src/pages/links.md",
        "---\ntitle: Links\n---\n\n[old](/old/)\n",
    );

    let json = check_json_for_rule(&repo, "broken-absolute-link");
    assert!(
        diagnostics_for_rule(&json, "broken-absolute-link").is_empty(),
        "a redirects config must close the verification gate: {json:#?}"
    );

    // Same for a config that sets the route-shaping `base` option.
    let repo = AstroRepo::new("absolute-links-base");
    repo.file("astro.config.mjs", "export default { base: '/docs' };\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    repo.file(
        "src/pages/links.md",
        "---\ntitle: Links\n---\n\n[somewhere](/docs/somewhere/)\n",
    );

    let json = check_json_for_rule(&repo, "broken-absolute-link");
    assert!(
        diagnostics_for_rule(&json, "broken-absolute-link").is_empty(),
        "a `base` config must close the verification gate: {json:#?}"
    );
}

#[test]
fn inline_ignore_comments_suppress_line_and_file_scoped_diagnostics() {
    let repo = AstroRepo::new("inline-ignore");
    repo.file("astro.config.mjs", "export default {};\n");
    // Line-scoped: the ignored broken link is silent, the other one reports.
    repo.file(
        "src/content/docs/page.md",
        "---\ntitle: Page\n---\n\n<!-- astro-diagnostics-ignore broken-relative-link -->\n[gone](./gone.md)\n\n[also-gone](./also-gone.md)\n",
    );
    // File-scoped: every heading skip in the file is silent.
    repo.file(
        "src/content/docs/other.md",
        "---\ntitle: Other\n---\n<!-- astro-diagnostics-ignore-file heading-level-skipped -->\n\n# One\n\n### Three\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();
    let json = stdout_json(&output);

    let broken = diagnostics_for_rule(&json, "broken-relative-link");
    assert_eq!(
        broken.len(),
        1,
        "only the un-ignored broken link may report: {json:#?}"
    );
    assert_eq!(broken[0]["line"], 8);
    assert!(
        diagnostics_for_rule(&json, "heading-level-skipped").is_empty(),
        "astro-diagnostics-ignore-file must silence the whole file: {json:#?}"
    );
}

#[test]
fn inline_ignore_inside_code_fence_does_not_suppress() {
    let repo = AstroRepo::new("inline-ignore-fenced");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/content/docs/page.md",
        "---\ntitle: Page\n---\n\n```md\n<!-- astro-diagnostics-ignore-file broken-relative-link -->\n```\n\n[gone](./gone.md)\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();
    let json = stdout_json(&output);
    assert_eq!(
        diagnostics_for_rule(&json, "broken-relative-link").len(),
        1,
        "an ignore comment shown as a code example must not suppress: {json:#?}"
    );
}

#[test]
fn astro_diagnostics_toml_overrides_suppress_rules_per_path_glob() {
    let repo = AstroRepo::new("config-overrides");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "astro-diagnostics.toml",
        "[[overrides]]\npaths = [\"src/content/docs/legacy/**\"]\ndisabled-rules = [\"broken-relative-link\"]\n",
    );
    repo.file(
        "src/content/docs/legacy/old.md",
        "---\ntitle: Old\n---\n\n[gone](./gone.md)\n",
    );
    repo.file(
        "src/content/docs/current.md",
        "---\ntitle: Current\n---\n\n[gone](./gone.md)\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--json")
        .arg("-")
        .run();
    let json = stdout_json(&output);
    let broken = diagnostics_for_rule(&json, "broken-relative-link");
    assert_eq!(
        broken.len(),
        1,
        "the override must only silence the legacy path: {json:#?}"
    );
    assert_eq!(broken[0]["path"], "src/content/docs/current.md");
}

#[test]
fn astro_diagnostics_toml_thresholds_override_rule_defaults() {
    let repo = AstroRepo::new("config-thresholds");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file(
        "src/pages/index.astro",
        "---\n---\n<Counter client:load />\n<Timer client:load />\n",
    );
    repo.file(
        "astro-diagnostics.toml",
        "[thresholds]\nclient-load-warning = 1\nclient-load-error = 10\n",
    );

    let json = check_json_for_rule(&repo, "client-load-overuse");
    let diagnostics = diagnostics_for_rule(&json, "client-load-overuse");
    assert_eq!(
        diagnostics.len(),
        1,
        "two client:load islands must exceed the configured threshold of 1: {json:#?}"
    );
    assert_eq!(diagnostics[0]["severity"], "warning");
}

#[test]
fn check_automatically_validates_links_in_fresh_build_output() {
    let repo = AstroRepo::new("built-link-validation");
    repo.file("astro.config.mjs", "export default { base: '/docs' };\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");

    // Build files are intentionally written after source files: automatic
    // rendered-link validation only trusts fresh output.
    repo.file(
        "dist/index.html",
        "<!doctype html>\n<a href=\"/docs/guides/\">Guide</a>\n<a href=\"/docs/missing/\">Missing</a>\n<a href=\"/docs/guides/#overview\">Overview</a>\n<a href=\"/docs/guides/#unknown\">Unknown section</a>\n<a href=\"https://example.com/\">External</a>\n<img src=\"/docs/assets/good.png\" alt=\"\">\n<img src=\"/docs/assets/missing.png\" alt=\"\">\n",
    );
    repo.file(
        "dist/guides/index.html",
        "<!doctype html><h1 id=\"overview\">Overview</h1>",
    );
    repo.file("dist/assets/good.png", "png");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--rule")
        .arg("broken-built-link")
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 1);
    let json = stdout_json(&output);
    let diagnostics = diagnostics_for_rule(&json, "broken-built-link");
    assert_eq!(diagnostics.len(), 3, "{json:#?}");
    assert!(diagnostics
        .iter()
        .all(|diagnostic| diagnostic["path"] == "dist/index.html"));
    let messages = diagnostics
        .iter()
        .map(|diagnostic| diagnostic["message"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(messages.iter().any(|message| message.contains("/missing")));
    assert!(messages.iter().any(|message| message.contains("#unknown")));
    assert!(messages
        .iter()
        .any(|message| message.contains("assets/missing.png")));
}

#[test]
fn built_link_filter_matches_output_paths_outside_the_source_index() {
    let repo = AstroRepo::new("filtered-built-links");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "<h1>Home</h1>");
    repo.file("dist/index.html", "<a href=\"/missing/\">Missing</a>");
    repo.file("dist/skip.html", "<a href=\"/other/\">Other</a>");

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--rule")
        .arg("broken-built-link")
        .arg("--include")
        .arg("dist/**")
        .arg("--exclude")
        .arg("dist/skip.html")
        .arg("--json")
        .arg("-")
        .run();
    assert_exit(&output, 1);
    let json = stdout_json(&output);
    assert_eq!(json["workspace"]["file_count"], 0);
    let diagnostics = diagnostics_for_rule(&json, "broken-built-link");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["path"], "dist/index.html");
}

#[test]
fn check_ignores_placeholder_anchor_links_in_build_output() {
    let repo = AstroRepo::new("placeholder-anchor-built-link");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");

    // `#_` and bare `#` are idiomatic no-op placeholders (interactive/demo
    // components emit them); only the genuinely missing `#missing` fragment
    // should be reported.
    repo.file(
        "dist/index.html",
        "<!doctype html>\n<a href=\"#_\">Placeholder</a>\n<a href=\"#\">Top</a>\n<a href=\"#missing\">Broken</a>\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--rule")
        .arg("broken-built-link")
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 1);
    let json = stdout_json(&output);
    let diagnostics = diagnostics_for_rule(&json, "broken-built-link");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    let message = diagnostics[0]["message"].as_str().unwrap_or_default();
    assert!(message.contains("#missing"), "{message}");
    assert!(
        !diagnostics.iter().any(|diagnostic| diagnostic["message"]
            .as_str()
            .unwrap_or_default()
            .contains("`#_`")),
        "placeholder `#_` must not be reported: {json:#?}"
    );
}

#[test]
fn check_does_not_trust_stale_build_output() {
    let repo = AstroRepo::new("stale-built-link-validation");
    repo.file("astro.config.mjs", "export default {};\n");
    repo.file("src/pages/index.astro", "---\n---\n<h1>Home</h1>\n");
    repo.file(
        "dist/index.html",
        "<!doctype html><a href=\"/missing/\">Old link</a>",
    );

    // Make the write ordering observable on the test filesystem.
    std::thread::sleep(Duration::from_millis(20));
    repo.file(
        "src/pages/index.astro",
        "---\n---\n<h1>Updated after the build</h1>\n",
    );

    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--rule")
        .arg("broken-built-link")
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, 0);
    let json = stdout_json(&output);
    let diagnostics = diagnostics_for_rule(&json, "broken-built-link");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert_eq!(diagnostics[0]["severity"], "info");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap_or_default()
        .contains("older than the Astro source"));
}

struct AstroDiagnosticsCli {
    command: Command,
}

impl AstroDiagnosticsCli {
    fn new() -> Self {
        Self {
            command: Command::new(env!("CARGO_BIN_EXE_astro-diagnostics")),
        }
    }

    fn arg(mut self, arg: impl AsRef<std::ffi::OsStr>) -> Self {
        self.command.arg(arg);
        self
    }

    fn run(mut self) -> Output {
        self.command
            .output()
            .expect("astro-diagnostics command should run")
    }
}

struct AstroRepo {
    root: PathBuf,
}

impl AstroRepo {
    fn new(name: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "astro-diagnostics-cli-harness-{name}-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir_all(&root).expect("temp repo root should be created");
        Self { root }
    }

    fn path(&self) -> &Path {
        &self.root
    }

    fn file(&self, relative_path: &str, content: &str) {
        self.file_bytes(relative_path, content.as_bytes());
    }

    fn file_bytes(&self, relative_path: &str, bytes: &[u8]) {
        let path = self.root.join(relative_path);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("fixture parent dir should be created");
        }
        fs::write(path, bytes).expect("fixture file should be written");
    }
}

impl Drop for AstroRepo {
    fn drop(&mut self) {
        drop(fs::remove_dir_all(&self.root));
    }
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout:\n{}\nstderr:\n{}",
        stdout(output),
        stderr(output),
    );
}

fn stdout_json(output: &Output) -> Value {
    serde_json::from_str(&stdout(output)).expect("stdout should be JSON")
}

fn check_json_for_rule(repo: &AstroRepo, rule: &str) -> Value {
    check_json_for_rule_with_exit(repo, rule, 0)
}

fn check_json_for_rule_with_exit(repo: &AstroRepo, rule: &str, exit_code: i32) -> Value {
    let output = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--rule")
        .arg(rule)
        .arg("--json")
        .arg("-")
        .run();

    assert_exit(&output, exit_code);
    let json = stdout_json(&output);

    let leaked = json["diagnostics"]
        .as_array()
        .expect("diagnostics should be an array")
        .iter()
        .filter(|diagnostic| diagnostic["rule"] != rule)
        .collect::<Vec<_>>();
    assert!(
        leaked.is_empty(),
        "`--rule {rule}` must scope output to that rule, but other rules leaked: {leaked:#?}",
    );

    json
}

fn diagnostics_for_rule<'a>(json: &'a Value, rule: &str) -> Vec<&'a Value> {
    json["diagnostics"]
        .as_array()
        .expect("diagnostics should be an array")
        .iter()
        .filter(|diagnostic| diagnostic["rule"] == rule)
        .collect()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn inherited_aliases_resolve_index_reexports_and_nested_usages() {
    let repo = AstroRepo::new("reexports");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("tsconfig.json", r#"{"extends":"./config/base.json"}"#);
    repo.file(
        "config/base.json",
        r#"{
        // Inherited relative paths are based on this file.
        "compilerOptions":{"baseUrl":"..","paths":{"@ui":["missing","src/ui"]}}
    }"#,
    );
    repo.file(
        "src/ui/Card.astro",
        "---\nexport type Props = { title: string, color?: string };\n---\n<div/>",
    );
    repo.file(
        "src/ui/Toggle.tsx",
        "export default function Toggle(){return <input onInput={() => {}}/>}",
    );
    repo.file(
        "src/ui/index.ts",
        "export {default as Profile} from './Card'; export {default as Switch} from './Toggle';",
    );
    repo.file("src/pages/index.astro","---\nimport {Profile as Item, Switch} from '@ui';\n---\n{rows.map(title => <Item {title}/>)}{ok && <Switch />}");
    let props = check_json_for_rule(&repo, "unused-component-prop");
    let warnings = diagnostics_for_rule(&props, "unused-component-prop");
    assert_eq!(warnings.len(), 1, "{props:#?}");
    assert!(warnings[0]["message"].as_str().unwrap().contains("color"));
    assert_eq!(warnings[0]["line"], 2);
    let islands = check_json_for_rule_with_exit(&repo, "island-without-client-directive", 1);
    assert_eq!(
        diagnostics_for_rule(&islands, "island-without-client-directive").len(),
        1,
        "{islands:#?}"
    );
}

#[test]
fn cyclic_and_ambiguous_reexports_do_not_guess_a_component() {
    let repo = AstroRepo::new("cycle");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/a.ts",
        "export * from './b'; export * from './one'; export * from './two';",
    );
    repo.file("src/b.ts", "export * from './a';");
    for file in ["one", "two"] {
        repo.file(
            &format!("src/{file}.ts"),
            &format!("export {{default as Card}} from './{file}.astro'"),
        );
        repo.file(
            &format!("src/{file}.astro"),
            "---\ninterface Props { title: string }\n---\n<div/>",
        );
    }
    repo.file(
        "src/pages/index.astro",
        "---\nimport {Card, Unknown} from '../a';\n---\n<Card/><Unknown/>",
    );
    let props = check_json_for_rule(&repo, "unused-component-prop");
    assert!(
        diagnostics_for_rule(&props, "unused-component-prop").is_empty(),
        "{props:#?}"
    );
}

#[test]
fn dynamic_component_selection_may_hide_another_call_site() {
    let repo = AstroRepo::new("dynamic-selection");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/Card.astro",
        "---\ntype Props = {title: string}\n---\n<div/>",
    );
    repo.file("src/pages/index.astro","---\nimport Card from '../Card';\nconst Selected = ok ? Card : Other;\n---\n<Card/><Selected title='yes'/>");
    let props = check_json_for_rule(&repo, "unused-component-prop");
    assert!(
        diagnostics_for_rule(&props, "unused-component-prop").is_empty(),
        "{props:#?}"
    );
}

#[test]
fn interactive_exports_do_not_contaminate_siblings_or_shadowed_calls() {
    let repo = AstroRepo::new("named-exports");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/widgets.tsx",
        r"
        const Toggle=()=> <button onClick={()=>{}}/>, Caption=()=> <b/>;
        export { Toggle as Button, Caption as Title };
        export default Caption;
    ",
    );
    repo.file(
        "src/index.ts",
        "export { Button as Action, Title } from './widgets';",
    );
    repo.file("src/pages/page.astro","---\nimport Label from '../widgets';\nimport {Action as Save, Title} from '../index';\nimport * as UI from '../widgets';\n---\n<Title/><Label/><Save/>{list.map(Save=><Save/>)}<UI.Button/><UI.Title/>");
    let json = check_json_for_rule_with_exit(&repo, "island-without-client-directive", 1);
    let messages = diagnostics_for_rule(&json, "island-without-client-directive");
    assert_eq!(messages.len(), 2, "{json:#?}");
    for name in ["Save", "UI.Button"] {
        assert!(messages.iter().any(|m| m["message"]
            .as_str()
            .unwrap()
            .contains(&format!("`{name}`"))));
    }
}

#[test]
fn constant_spreads_prove_missing_props_and_image_attributes() {
    let repo = AstroRepo::new("known-spread");
    repo.file("astro.config.mjs", "export default {}");
    repo.file(
        "src/data.ts",
        "export const props = {}; export const size = { width: 50 };",
    );
    repo.file(
        "src/components/Card.astro",
        "---\ninterface Props { project: string }\n---\n<div/>",
    );
    repo.file("src/pages/a.astro","---\nimport Card from '../components/Card';\nimport {props, size} from '../data';\n---\n<Card {...props} />\n<img {...size} alt='Example' />\n<img {...runtime} />");
    let props = check_json_for_rule(&repo, "unused-component-prop");
    assert_eq!(
        diagnostics_for_rule(&props, "unused-component-prop").len(),
        1
    );
    let dims = check_json_for_rule(&repo, "image-missing-dimensions");
    let matches = diagnostics_for_rule(&dims, "image-missing-dimensions");
    assert_eq!(matches.len(), 1);
    assert!(matches[0]["message"]
        .as_str()
        .unwrap()
        .contains("missing height"));
}

#[test]
fn props_supplied_by_jsx_callers_are_used() {
    let repo = AstroRepo::new("tsx-caller");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/Card.astro",
        "---\ninterface Props { title: string; category: string }\n---\n<slot/>",
    );
    repo.file(
        "src/pages/index.astro",
        "---\nimport Card from '../Card.astro';\n---\n<Card />",
    );
    repo.file(
        "src/View.tsx",
        "import Card from './Card.astro'; export const View = () => <Card title='TSX' />;",
    );
    let json = check_json_for_rule(&repo, "unused-component-prop");
    let diagnostics = diagnostics_for_rule(&json, "unused-component-prop");
    assert_eq!(diagnostics.len(), 1, "{json:#?}");
    assert!(diagnostics[0]["message"]
        .as_str()
        .unwrap()
        .contains("category"));
}

#[test]
fn fragment_links_match_headings_with_nonbreaking_spaces() {
    let repo = AstroRepo::new("fragment-spaces");
    repo.file("astro.config.mjs", "export default {};");
    repo.file(
        "src/pages/guide.mdx",
        "## Référence\u{a0}: Syntaxe Astro\n\n## Les balises «\u{202f}link\u{202f}»\n",
    );
    repo.file(
        "src/pages/index.md",
        "[Syntaxe](./guide/#référence-syntaxe-astro)\n\
         [Balises](./guide/#les-balises-link)\n\
         [Extra hyphen](./guide/#référence--syntaxe-astro)\n",
    );

    let json = check_json_for_rule(&repo, "broken-link-fragment");
    let warnings = diagnostics_for_rule(&json, "broken-link-fragment");
    assert_eq!(warnings.len(), 1, "{json:#?}");
    assert_eq!(warnings[0]["line"], 3);
}

#[test]
fn parallel_fragment_checks_share_excluded_targets_and_keep_report_order() {
    let repo = AstroRepo::new("parallel-fragments");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("src/pages/guide.md", "# Setup\n");
    for i in 0..12 {
        repo.file(
            &format!("src/pages/page-{i}.mdx"),
            "[OK](./guide.md#setup)\r\n[missing](./guide.md#unknown)\r\n<img />",
        );
    }
    let check = |threads: &str| {
        let mut cli = AstroDiagnosticsCli::new()
            .arg("check")
            .arg(repo.path())
            .arg("--exclude")
            .arg("**/guide.md")
            .arg("--json")
            .arg("-");
        cli.command.env("RAYON_NUM_THREADS", threads);
        let output = cli.run();
        assert_exit(&output, 0);
        output
    };
    let single = check("1");
    let parallel = check("4");
    assert_eq!(single.stdout, parallel.stdout);
    let json = stdout_json(&parallel);
    let warnings = diagnostics_for_rule(&json, "broken-link-fragment");
    assert_eq!(warnings.len(), 12);
    assert!(warnings.iter().all(|d| d["line"] == 2));
}

#[test]
fn profile_is_separate_from_diagnostics_and_saved_reports() {
    let repo = AstroRepo::new("profile-output");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("src/content/page.mdx", "# Secret page title\n");
    let profile = repo.path().join("timings.json");
    let baseline = repo.path().join("baseline.json");
    let html = repo.path().join("report.html");
    let check = || {
        AstroDiagnosticsCli::new()
            .arg("check")
            .arg(repo.path())
            .arg("--json")
            .arg("-")
            .arg("--html")
            .arg(&html)
            .arg("--save-baseline")
            .arg(&baseline)
            .arg("--fail-on")
            .arg("warning")
    };
    let before = check().run();
    assert_exit(&before, 1);
    let saved = fs::read(&baseline).unwrap();
    let rendered = fs::read(&html).unwrap();
    let after = check()
        .arg("--profile")
        .arg("--profile-json")
        .arg(&profile)
        .run();
    assert_exit(&after, 1);
    assert_eq!(after.stdout, before.stdout);
    assert_eq!(fs::read(&baseline).unwrap(), saved);
    assert_eq!(fs::read(&html).unwrap(), rendered);
    let text = stderr(&after);
    for label in [
        "Performance profile",
        "Slowest files",
        "Slowest rules",
        "save_baseline",
    ] {
        assert!(text.contains(label), "{text}");
    }
    let data = fs::read_to_string(&profile).unwrap();
    assert!(!data.contains("Secret page title"));
    let data: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(data["schema_version"], 1);
    assert_eq!(data["root"]["name"], "cli_check");
    assert_eq!(data["root"]["children"][0]["name"], "configuration");

    let compare = AstroDiagnosticsCli::new()
        .arg("check")
        .arg(repo.path())
        .arg("--baseline")
        .arg(&baseline)
        .arg("--profile-json")
        .arg(&profile)
        .arg("--json")
        .arg("-")
        .run();
    assert_exit(&compare, 0);
    assert!(compare.stderr.is_empty());
    assert!(stdout_json(&compare)["changes"].is_array());
    let data: Value = serde_json::from_slice(&fs::read(&profile).unwrap()).unwrap();
    let names = data["root"]["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|phase| phase["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        [
            "configuration",
            "check",
            "load_baseline",
            "compare",
            "report"
        ]
    );
}

#[test]
fn profile_writes_cannot_replace_a_baseline_or_report() {
    let repo = AstroRepo::new("profile-collision");
    repo.file("astro.config.mjs", "export default {};");
    repo.file("out.json", "untouched");
    let path = repo.path().join("out.json");
    let check = || {
        AstroDiagnosticsCli::new()
            .arg("check")
            .arg(repo.path())
            .arg("--profile-json")
    };
    for flag in ["--json", "--html", "--save-baseline", "--baseline"] {
        let result = check()
            .arg(&path)
            .arg(flag)
            .arg(repo.path().join("./out.json"))
            .run();
        assert_exit(&result, 2);
        assert!(stderr(&result).contains("--profile-json"));
        assert_eq!(fs::read_to_string(&path).unwrap(), "untouched");
    }
    assert_exit(&check().arg("-").run(), 2);
    let failed = check().arg(repo.path().join("absent/profile.json")).run();
    assert_exit(&failed, 2);
    assert!(stderr(&failed).contains("profile.json"));
}

#[test]
fn diff_profile_reports_each_checkout_and_preserves_stdout() {
    let base = AstroRepo::new("profile-base");
    let head = AstroRepo::new("profile-head");
    for repo in [&base, &head] {
        repo.file("astro.config.mjs", "export default {};");
        repo.file("src/a.md", "# Unchanged");
        repo.file("src/pages/page.md", "# Page");
    }
    head.file("src/pages/page.md", "[missing](./absent.md)");
    let profile = head.path().join("time.json");
    let diff = || {
        AstroDiagnosticsCli::new()
            .arg("diff")
            .arg("--base")
            .arg(base.path())
            .arg("--head")
            .arg(head.path())
            .arg("--json")
            .arg("-")
    };
    let before = diff().run();
    let measured = diff().arg("--profile-json").arg(&profile).run();
    assert_exit(&measured, 1);
    assert_eq!(measured.stdout, before.stdout);
    assert_eq!(measured.stderr, before.stderr);
    let data: Value = serde_json::from_slice(&fs::read(profile).unwrap()).unwrap();
    let diff = &data["root"]["children"][1];
    assert_eq!(diff["name"], "diff");
    let phases = diff["children"].as_array().unwrap();
    let refresh = phases.iter().find(|p| p["name"] == "head_refresh").unwrap();
    assert_eq!(refresh["counts"]["reparsed"], 1);
    let sources = refresh["children"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["name"] == "sources")
        .unwrap();
    assert_eq!(sources["counts"]["reused"], 1);
    assert_eq!(phases.last().unwrap()["name"], "compare");
}

#[test]
fn bounded_readers_keep_diff_order_and_profile_each_input_once() {
    fn child<'a>(node: &'a Value, name: &str) -> &'a Value {
        node["children"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .unwrap()
    }

    let base = AstroRepo::new("reader-base");
    let head = AstroRepo::new("reader-head");
    for repo in [&base, &head] {
        repo.file("astro.config.mjs", "export default {};");
        for i in 0..133 {
            repo.file(&format!("src/pages/{i}.mdx"), &format!("# Heading {i}\n"));
        }
        repo.file("src/pages/large.md", &"a".repeat(300_000));
        repo.file("src/pages/index.astro", "<p>Ready</p>");
        repo.file("public/skipped.md", "# Asset");
    }
    head.file(
        "src/pages/large.md",
        &format!("{}\n[link](./missing.md)", "b".repeat(300_000)),
    );
    head.file("src/pages/88.mdx", "[other](./missing.md)");
    head.file_bytes("src/pages/index.astro", &[0xff]);

    let path = head.path().join("timings.json");
    let diff = |limit: &str, profile: bool| {
        let mut cli = AstroDiagnosticsCli::new()
            .arg("diff")
            .arg("--base")
            .arg(base.path())
            .arg("--head")
            .arg(head.path())
            .arg("--json")
            .arg("-");
        cli.command
            .env("RAYON_NUM_THREADS", "4")
            .env("ASTRO_DIAGNOSTICS_MAX_READERS", limit);
        if profile {
            cli = cli.arg("--profile-json").arg(&path);
        }
        cli.run()
    };
    let reference = diff("4", false);
    assert_exit(&reference, 1);
    assert_eq!(diff("1", false).stdout, reference.stdout);
    for (limit, readers) in [("1", 1), ("2", 2), ("9", 4), ("invalid", 4)] {
        let measured = diff(limit, true);
        assert_eq!(measured.status, reference.status);
        assert_eq!(measured.stdout, reference.stdout);
        let data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(data["threads"], 4);
        let root = child(&data["root"], "diff");
        let base_open = child(child(root, "prepare"), "base_open");
        let initial = child(child(base_open, "facts"), "sources");
        let refresh = child(child(root, "head_refresh"), "sources");
        for batch in [initial, refresh] {
            assert_eq!(batch["counts"]["readers"], readers);
            assert_eq!(batch["counts"]["read"], 135);
            let files = batch["files"].as_array().unwrap();
            assert_eq!(files.len(), 135);
            assert!(files
                .windows(2)
                .all(|pair| pair[0]["path"].as_str() < pair[1]["path"].as_str()));
            assert_eq!(
                batch["work_ns"],
                files
                    .iter()
                    .map(|file| file["wall_ns"].as_u64().unwrap())
                    .sum::<u64>()
            );
        }
        assert_eq!(initial["counts"]["parsed"], 135);
        assert_eq!(refresh["counts"]["parsed"], 2);
        assert_eq!(refresh["counts"]["reused"], 132);
        assert_eq!(refresh["counts"]["unreadable"], 1);
    }
}
