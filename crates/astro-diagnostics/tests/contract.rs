mod support;

use std::path::Path;

use astro_diagnostics::{DiagnosticChangeKind, Severity};

use support::{diff_fixture, fixture};

#[test]
fn contract_check_is_one_shot_batch_analysis_over_an_astro_workspace() {
    let report = fixture("monorepo-two-apps").all_rules().check();

    assert_eq!(report.schema_version, astro_diagnostics::SchemaVersion(1));
    assert_eq!(
        report.workspace.apps.len(),
        2,
        "one invocation should produce one report with per-app sections, not one report per app",
    );
    assert_eq!(report.workspace.file_count, 4);
    assert_eq!(
        report
            .workspace
            .apps
            .iter()
            .map(|app| app.name.as_str())
            .collect::<Vec<_>>(),
        vec!["docs", "web"],
    );
    assert!(
        report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.rule.as_str() == "frontmatter-missing-title"),
        "one invocation must actually run the rule set over the workspace, \
         but produced no frontmatter-missing-title diagnostic: {:#?}",
        report.diagnostics,
    );
}

#[test]
fn contract_filtered_workspace_counts_only_apps_with_matching_files() {
    let selected = fixture("monorepo-two-apps")
        .include("apps/web/**")
        .exclude("**/install.md")
        .check();
    assert_eq!(selected.workspace.file_count, 1);
    assert_eq!(selected.workspace.apps.len(), 1);
    assert_eq!(selected.workspace.apps[0].name, "web");
    assert_eq!(selected.workspace.apps[0].file_count, 1);
    assert!(selected.diagnostics.is_empty());

    let empty = fixture("monorepo-two-apps")
        .include("apps/docs/**")
        .exclude("apps/docs/**")
        .check();
    assert_eq!(empty.workspace.file_count, 0);
    assert!(empty.workspace.apps.is_empty());
    assert!(empty.diagnostics.is_empty());
}

#[test]
fn contract_public_api_keeps_json_schema_v1_stable_and_plain_to_parse() {
    let parsed = fixture("facts-app")
        .only_rule("frontmatter-missing-title")
        .check_json();

    assert_eq!(parsed["schema_version"], 1);
    assert!(parsed["workspace"]["root"].is_string());
    assert_eq!(parsed["workspace"]["file_count"], 4);
    assert_eq!(parsed["diagnostics"].as_array().unwrap().len(), 1);

    let diagnostic = &parsed["diagnostics"][0];
    assert_eq!(diagnostic["rule"], "frontmatter-missing-title");
    assert_eq!(diagnostic["severity"], "warning");
    assert_eq!(
        diagnostic["path"],
        "src/content/docs/broken-frontmatter.mdx",
    );
    assert!(
        diagnostic["fingerprint"]
            .as_str()
            .unwrap()
            .starts_with("frontmatter-missing-title::src/content/docs/broken-frontmatter.mdx::"),
        "fingerprints are the downstream identity contract",
    );
}

#[test]
fn contract_diff_classifies_regressions_without_requiring_git_access() {
    let report = diff_fixture("single-app", "facts-app").all_rules().diff();

    assert_eq!(report.schema_version, astro_diagnostics::SchemaVersion(1));
    assert_eq!(
        report
            .changes
            .iter()
            .map(|change| change.kind)
            .collect::<Vec<_>>(),
        vec![
            DiagnosticChangeKind::New,
            DiagnosticChangeKind::New,
            DiagnosticChangeKind::New,
            DiagnosticChangeKind::Improved,
        ],
        "diff reports the regression surface from two directories; cloning/fetching is a CI concern",
    );

    let json = diff_fixture("single-app", "facts-app")
        .all_rules()
        .diff_json();
    assert_eq!(json["changes"][0]["kind"], "new");
    assert_eq!(json["changes"][1]["kind"], "new");
    assert_eq!(json["changes"][2]["kind"], "new");
    assert_eq!(json["changes"][3]["kind"], "improved");
}

#[test]
fn contract_diff_failure_surface_is_new_or_worsened_diagnostics_only() {
    let report = diff_fixture("single-app", "facts-app").all_rules().diff();

    let threshold = Severity::Error;
    let should_fail = report.changes.iter().any(|change| {
        matches!(
            change.kind,
            DiagnosticChangeKind::New | DiagnosticChangeKind::Worsened
        ) && change.diagnostic.severity.is_at_least(threshold)
    });

    assert!(
        !should_fail,
        "an improved error must stay visible in the report but must not fail a PR",
    );
}

#[test]
fn contract_rule_selection_and_path_filters_define_the_narrow_cli_surface() {
    let only_pages = fixture("facts-app")
        .only_rule("frontmatter-missing-title")
        .include("src/pages/**")
        .check();

    assert!(
        only_pages.diagnostics.is_empty(),
        "include/exclude filter source files before rules run",
    );

    let content_without_reference_page = fixture("facts-app")
        .only_rule("frontmatter-missing-title")
        .include("src/content/**")
        .exclude("**/getting-started.mdx")
        .check();

    assert_eq!(content_without_reference_page.diagnostics.len(), 1);
    assert_eq!(
        content_without_reference_page.diagnostics[0]
            .path
            .as_ref()
            .unwrap(),
        Path::new("src/content/docs/broken-frontmatter.mdx"),
    );
}

#[test]
fn contract_unknown_rules_are_invocation_errors_not_silent_noops() {
    let error = fixture("single-app").only_rule("not-a-rule").check_err();

    assert!(
        error.to_string().contains("Unknown rule id `not-a-rule`"),
        "typos in --rule must fail loudly",
    );
}

#[test]
fn contract_reports_are_rendered_artifacts_not_a_compiler_or_lsp_surface() {
    let report = fixture("img-dimensions-app")
        .only_rule("image-missing-dimensions")
        .check();

    let html = astro_diagnostics::render_html(&report);
    assert!(html.starts_with("<!doctype html>"));
    assert!(html.contains("Astro Diagnostics Check Report"));
    assert!(html.contains("image-missing-dimensions"));
    assert!(
        !html.contains("autofix") && !html.contains("language server"),
        "the public artifact is a human-readable report, not an auto-fix or LSP protocol",
    );
}

#[test]
fn individual_rule_selection_reproduces_the_default_report() {
    let rules = [
        "broken-absolute-link",
        "broken-built-link",
        "broken-link-fragment",
        "broken-relative-link",
        "client-load-overuse",
        "duplicate-frontmatter-title",
        "frontmatter-missing-title",
        "heading-level-skipped",
        "image-missing-alt-text",
        "image-missing-dimensions",
        "island-without-client-directive",
        "oversized-frontmatter",
        "parse-warning",
        "too-many-hydrated-islands",
        "unused-component-prop",
        "unused-local-import",
    ];
    for app in ["facts-app", "multiline-import-app", "too-many-islands-app"] {
        let all = fixture(app).all_rules().check_json();
        for rule in rules {
            let selected = fixture(app).only_rule(rule).check_json();
            let expected = all["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|diagnostic| diagnostic["rule"] == rule)
                .collect::<Vec<_>>();
            assert_eq!(selected["workspace"], all["workspace"]);
            assert_eq!(
                selected["diagnostics"],
                serde_json::json!(expected),
                "{app} / {rule}"
            );
        }
    }
}
