use astro_diagnostics::{
    analyze_workspace, check, diff, diff_reports,
    facts::{Presence, StaticValue, UnknownReason},
    render_diff_json, render_json, CheckOptions, CheckReport, CheckRequest, DiffRequest,
    RuleFilter, WorkspaceSession, WorkspaceUpdate,
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct App(PathBuf);

impl App {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "astro-session-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("src")).unwrap();
        let app = Self(root);
        app.write("astro.config.mjs", "export default {};");
        app.write(
            "src/data.ts",
            "export const attrs = {width: 30, alt: 'Hello'};",
        );
        app.write(
            "src/ui.ts",
            "export { attrs } from './data'; export { default as Card } from './Card.astro';",
        );
        app.write(
            "src/Card.astro",
            "---\ninterface Props { title?: string }\n---\n<slot/>",
        );
        app.write("src/page.astro", "---\nimport {Card,attrs} from './ui';\n---\n<Card/><img {...attrs}/><h1>{attrs.alt}</h1>");
        app.write("src/other.astro", "<aside/>");
        app
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }

    fn check(&self) -> CheckReport {
        check(&CheckRequest {
            root: self.0.clone(),
            options: CheckOptions::default(),
        })
        .unwrap()
    }

    fn verify_rules(&self, session: &WorkspaceSession, options: &CheckOptions) -> Vec<String> {
        let fresh = check(&CheckRequest {
            root: self.0.clone(),
            options: options.clone(),
        })
        .unwrap();
        let current = session.check(options).unwrap();
        assert_eq!(render_json(&current), render_json(&fresh));
        current
            .diagnostics
            .into_iter()
            .map(|d| d.rule.as_str().to_owned())
            .collect()
    }

    fn verify(&self, session: &WorkspaceSession) {
        let fresh = analyze_workspace(&self.0).unwrap();
        let current = session.analysis();
        assert!(current.files().eq(fresh.files()), "file facts differ");
        for file in fresh.files() {
            for el in &file.elements {
                let expected = fresh.resolve(&file.path, el.name_span);
                assert_eq!(current.resolve(&file.path, el.name_span), expected);
                if let Ok(res) = expected {
                    assert!(current
                        .callers(&res.definition)
                        .eq(fresh.callers(&res.definition)));
                    assert!(current
                        .references_to(&res.definition)
                        .eq(fresh.references_to(&res.definition)));
                }
            }
        }
        assert_eq!(
            render_json(&session.check(&CheckOptions::default()).unwrap()),
            render_json(&self.check())
        );
    }
}

impl Drop for App {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn follows_reexports_and_clears_stale_values_and_indexes() {
    let app = App::new();
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.verify(&session);
    let old_card = session
        .analysis()
        .resolve(
            Path::new("src/page.astro"),
            session
                .analysis()
                .file(Path::new("src/page.astro"))
                .unwrap()
                .elements[0]
                .name_span,
        )
        .unwrap()
        .definition
        .clone();
    app.write(
        "src/data.ts",
        "export const attrs = {height: 7, alt: compute()};",
    );
    let change = session.update(["src/data.ts", "src/data.ts"]).unwrap();
    assert_eq!(change.parsed, [Path::new("src/data.ts")]);
    assert_eq!(
        change.evaluated,
        ["src/data.ts", "src/page.astro", "src/ui.ts"].map(PathBuf::from)
    );
    let page = session
        .analysis()
        .file(Path::new("src/page.astro"))
        .unwrap();
    assert_eq!(page.elements[1].presence("width"), Presence::Absent);
    assert_eq!(page.astro.as_ref().unwrap().headings[0].text, None);
    assert_eq!(page.astro.as_ref().unwrap().images, [1]);
    app.verify(&session);
    app.write("src/ui.ts", "export * from './ui';");
    session.update(["src/ui.ts"]).unwrap();
    assert_eq!(session.analysis().callers(&old_card).count(), 0);
    assert_eq!(session.analysis().references_to(&old_card).count(), 0);
    app.verify(&session);
    app.write("src/ui.ts", "export {default as Card} from './Card.astro';");
    session.refresh().unwrap();
    app.verify(&session);
    assert_eq!(session.refresh().unwrap(), WorkspaceUpdate::default());
}

#[test]
fn template_edits_preserve_importers_until_the_component_becomes_invalid() {
    let app = App::new();
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.write("src/Card.astro", "<h1>Updated</h1>");
    let changed = session.update(["src/Card.astro"]).unwrap();
    assert_eq!(changed.evaluated, [Path::new("src/Card.astro")]);
    app.verify(&session);
    app.write(
        "src/Card.astro",
        "---\nconst invalid = ;\n---\n<h1>Fail</h1>",
    );
    let changed = session.update(["src/Card.astro"]).unwrap();
    assert_eq!(
        changed.evaluated,
        ["src/Card.astro", "src/page.astro", "src/ui.ts"].map(PathBuf::from)
    );
    app.verify(&session);
    app.write("src/Card.astro", "<slot/>");
    session.update(["src/Card.astro"]).unwrap();
    app.verify(&session);
}

#[test]
fn relinks_namespace_members_used_only_in_expressions() {
    let app = App::new();
    app.write(
        "src/page.astro",
        "---\nimport * as UI from './ui';\n---\n<img {...UI.attrs} />",
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.write("src/data.ts", "export const attrs = {width: 12};");
    session.update(["src/data.ts"]).unwrap();
    app.verify(&session);
    let page = session
        .analysis()
        .file(Path::new("src/page.astro"))
        .unwrap();
    assert_eq!(
        page.elements[0].value("width"),
        Some(&StaticValue::Number(12.0))
    );
}

#[test]
fn a_consumer_mutating_an_import_invalidates_siblings_in_both_directions() {
    let app = App::new();
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.write(
        "src/other.astro",
        "---\nimport {attrs} from './data';\nattrs.height = 10;\n---\n",
    );
    session.update(["src/other.astro"]).unwrap();
    app.verify(&session);
    let page = session
        .analysis()
        .file(Path::new("src/page.astro"))
        .unwrap();
    assert_eq!(
        page.elements[1].presence("height"),
        Presence::Unknown(UnknownReason::MutatedOrEscaped)
    );
    app.write("src/other.astro", "<aside/>");
    session.update(["src/other.astro"]).unwrap();
    app.verify(&session);
    let page = session
        .analysis()
        .file(Path::new("src/page.astro"))
        .unwrap();
    assert_eq!(
        page.elements[1].value("width"),
        Some(&StaticValue::Number(30.0))
    );
}

#[test]
fn detects_config_changes_new_targets_deletions_and_invalid_utf8() {
    let app = App::new();
    app.write("src/ui.ts", "export {attrs} from '@data';");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"paths":{"@data":["./src/data.ts"]}}}"#,
    );
    let changed = session.update_profiled(["tsconfig.json"]).unwrap();
    assert!(changed.value.parsed.is_empty());
    assert_eq!(phase(&changed.profile.root, "sources").counts["read"], 0);
    assert_eq!(changed.profile.root.counts["skipped_sources"], 5);
    app.verify(&session);
    app.write("src/data.js", "export const attrs = {}");
    let added = session.update(["src/data.js"]).unwrap();
    assert!(added.rebuilt);
    assert_eq!(added.parsed, [Path::new("src/data.js")]);
    app.verify(&session);
    fs::remove_file(app.0.join("src/data.ts")).unwrap();
    let deleted = session.update_profiled(["src/data.ts"]).unwrap();
    assert!(deleted.value.parsed.is_empty());
    assert!(deleted.value.rebuilt);
    assert_eq!(phase(&deleted.profile.root, "sources").counts["read"], 0);
    app.verify(&session);
    fs::write(app.0.join("src/page.astro"), [0xff]).unwrap();
    session.refresh().unwrap();
    app.verify(&session);
    app.write("src/page.astro", "");
    session.refresh().unwrap();
    app.verify(&session);
}

#[test]
fn follows_mdx_imports_across_added_files_and_retargeted_reexports() {
    let base = App::new();
    let head = App::new();
    for app in [&base, &head] {
        app.write("src/barrel.ts", "export {default} from './Card.astro';");
    }
    let mut session = WorkspaceSession::open(&head.0).unwrap();
    let unused = |session: &WorkspaceSession| {
        session
            .check(&CheckOptions::default())
            .unwrap()
            .diagnostics
            .iter()
            .any(|d| d.rule.as_str() == "unused-component-prop")
    };
    assert!(unused(&session));
    head.write(
        "src/view.mdx",
        "import Item from './barrel';\n\n<Item title='OK' />",
    );
    let update = session.update(["src/view.mdx"]).unwrap();
    assert_eq!(update.parsed, [Path::new("src/view.mdx")]);
    assert!(!unused(&session));
    app_verify_diff(&base, &head, &session);
    head.write("src/barrel.ts", "export {default} from './other.astro';");
    let update = session.update(["src/barrel.ts"]).unwrap();
    assert_eq!(update.evaluated, [Path::new("src/barrel.ts")]);
    assert!(unused(&session));
    app_verify_diff(&base, &head, &session);
    head.write(
        "src/view.mdx",
        "import Item from './Card.astro';\n\n<Item title='OK' />",
    );
    session.update(["src/view.mdx"]).unwrap();
    assert!(!unused(&session));
    head.write("src/view.mdx", "# No imports");
    session.update(["src/view.mdx"]).unwrap();
    assert!(unused(&session));
    app_verify_diff(&base, &head, &session);
}

#[test]
fn rechecks_excluded_anchor_targets_and_mdx_import_uses_across_filters() {
    let app = App::new();
    app.write("src/guide.md", "# Details");
    let view = "import Card from './Card.astro';\n\n[link](./guide.md#details)";
    app.write("src/view.mdx", view);
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let mut options = CheckOptions {
        include: vec!["src/view.mdx".into()],
        rules: RuleFilter::Only(vec![
            "unused-local-import".into(),
            "broken-link-fragment".into(),
        ]),
        ..CheckOptions::default()
    };
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-local-import"]
    );
    app.write("src/guide.md", "# Summary");
    session.update(["src/guide.md"]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-local-import", "broken-link-fragment"]
    );
    app.write("src/view.mdx", &format!("{view}\n\n<Card />"));
    session.update(["src/view.mdx"]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["broken-link-fragment"]
    );
    options.exclude.push("src/view.mdx".into());
    assert!(app.verify_rules(&session, &options).is_empty());
    options.exclude.clear();
    app.write("src/guide.md", "<div id='details'></div>");
    session.refresh().unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());
    app.verify(&session);
}

#[test]
fn mdx_named_links_follow_reexports_and_namespace_member_edits() {
    let app = App::new();
    let page = "src/view.mdx";
    let barrel = "src/barrel.ts";
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["unused-component-prop".into()]),
        ..CheckOptions::default()
    };
    let card = "export { default as Widget } from './Card.astro';";
    let other = "export { default as Widget } from './other.astro';";
    app.write(barrel, card);
    app.write(
        page,
        "import { Widget as Item } from './barrel';\n\n<Item title='OK' />",
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());
    app.write(barrel, other);
    session.update([barrel]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop"]
    );

    app.write(
        barrel,
        &format!("{card}\nexport {{ default as Other }} from './other.astro';"),
    );
    session.update([barrel]).unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());
    for member in ["Other", "Widget", "Other"] {
        app.write(
            page,
            &format!("import * as UI from './barrel';\n\n<UI.{member} title='OK' />"),
        );
        session.update([page]).unwrap();
        let rules = app.verify_rules(&session, &options);
        assert_eq!(rules.is_empty(), member == "Widget", "{member}: {rules:?}");
    }
}

#[test]
fn mdx_expression_edits_refresh_component_props_and_namespace_links() {
    let app = App::new();
    let page = "src/view.mdx";
    let write = |body: &str| {
        app.write(page, &format!("import * as UI from './ui';\n\n{body}"));
    };
    write("{items.map(x => <UI.Card title={x} />)}");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["unused-component-prop".into()]),
        ..CheckOptions::default()
    };
    assert!(app.verify_rules(&session, &options).is_empty());
    for (body, unused) in [
        ("{items.map(UI => <UI.Card title='shadowed' />)}", true),
        ("{ok && <UI.Card {...props} />}", false),
        ("{ok && <UI.Card />}", true),
        ("<Wrapper slot={<UI.Card title='ok' />} />", false),
        ("{ok && <UI.Other title='other' />}", true),
    ] {
        write(body);
        session.update([page]).unwrap();
        let rules = app.verify_rules(&session, &options);
        assert_eq!(rules.len(), usize::from(unused), "{body}: {rules:?}");
    }
}

#[test]
fn mdx_expression_edits_recompute_references_without_changing_imports() {
    let app = App::new();
    let page = "src/view.mdx";
    let write = |body: &str| {
        app.write(page, &format!("import Item from './Card.astro';\n\n{body}"));
    };
    write("<Item />");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["unused-local-import".into()]),
        ..CheckOptions::default()
    };
    assert!(app.verify_rules(&session, &options).is_empty());
    for (body, used) in [
        ("{xs.map(Item => <Item />)}", false),
        ("{xs.map(x => <Item value={x} />)}", true),
        (
            "export function render(Item) {\n  return <Item />;\n}",
            false,
        ),
        ("export const render = () => <Item />;", true),
        ("<div title='Item'/>", false),
        ("<div title={`value: ${Item}`}/>", true),
    ] {
        write(body);
        session.update([page]).unwrap();
        assert_eq!(
            app.verify_rules(&session, &options).is_empty(),
            used,
            "{body}"
        );
    }
}

#[test]
fn mdx_usage_includes_gaps_before_and_between_imports() {
    let app = App::new();
    let file = "src/uses.mdx";
    app.write(
        file,
        concat!(
            "<Before />\n",
            "import Before from './Card.astro';\n",
            "<Between />\n",
            "import Between from './Card.astro';\n",
            "import Missing from './Missing';\n",
            "import './Missing.css';\n",
            "<MissingSuffix />",
        ),
    );
    let session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        include: vec![file.into()],
        rules: RuleFilter::Only(vec!["unused-local-import".into()]),
        ..CheckOptions::default()
    };
    let report = session.check(&options).unwrap();
    assert_eq!(report.diagnostics.len(), 1);
    assert!(report.diagnostics[0].message.contains("Missing"));
}

#[test]
fn cached_identifier_uses_follow_tsconfig_alias_changes() {
    let app = App::new();
    app.write(
        "src/view.mdx",
        "import Card from './Card.astro';\nimport Badge from 'ui';\n\n<Card />",
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        include: vec!["src/view.mdx".into()],
        rules: RuleFilter::Only(vec!["unused-local-import".into()]),
        ..CheckOptions::default()
    };
    assert!(app.verify_rules(&session, &options).is_empty());
    app.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"paths":{"ui":["./src/Card.astro"]}}}"#,
    );
    assert!(session.update(["tsconfig.json"]).unwrap().parsed.is_empty());
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-local-import"]
    );
    app.write("tsconfig.json", "{}");
    session.refresh().unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());
}

#[cfg(unix)]
#[test]
fn discovery_handles_deep_directory_chains() {
    let app = App::new();
    let dir = Path::new("src").join("d/".repeat(225));
    fs::create_dir_all(app.0.join(&dir)).unwrap();
    let path = dir.join("page.mdx");
    fs::write(app.0.join(&path), "# Heading").unwrap();
    let workspace = astro_diagnostics::__test_support::load_workspace(&app.0).unwrap();
    assert!(workspace.apps[0]
        .files
        .iter()
        .any(|f| f.relative_path == path));
}

#[test]
fn parallel_discovery_keeps_nested_owners_and_sorted_paths() {
    use astro_diagnostics::__test_support::load_workspace;
    let app = App::new();
    for dir in [
        "src/z",
        "src/a",
        "src/nested/src",
        "src/dist",
        "src/node_modules",
        "public",
        "second/src",
    ] {
        fs::create_dir_all(app.0.join(dir)).unwrap();
    }
    for file in [
        "src/a/page.md",
        "src/a.mdx",
        "src/z/page.md",
        "src/nested/astro.config.ts",
        "src/nested/skip.md",
        "src/nested/src/page.mdx",
        "second/astro.config.js",
        "second/src/index.astro",
        "public/a.mdx",
        "src/dist/ignored.md",
        "src/node_modules/astro.config.ts",
    ] {
        app.write(file, "");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink("../page.astro", app.0.join("src/a/link.astro")).unwrap();
        symlink(
            "../../astro.config.mjs",
            app.0.join("src/z/astro.config.mjs"),
        )
        .unwrap();
        symlink("nested", app.0.join("src/linked")).unwrap();
    }
    let discover = |count| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(count)
            .build()
            .unwrap()
            .install(|| load_workspace(&app.0).unwrap())
    };
    let workspace = discover(4);
    assert_eq!(workspace, discover(1));
    let roots: Vec<_> = workspace
        .apps
        .iter()
        .map(|app| app.relative_root.as_path())
        .collect();
    assert_eq!(
        roots,
        [Path::new("."), Path::new("second"), Path::new("src/nested")]
    );
    let files = |i: usize| {
        workspace.apps[i]
            .files
            .iter()
            .map(|f| f.relative_path.as_path())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        files(0),
        [
            "public/a.mdx",
            "src/Card.astro",
            "src/a/page.md",
            "src/a.mdx",
            "src/data.ts",
            "src/other.astro",
            "src/page.astro",
            "src/ui.ts",
            "src/z/page.md"
        ]
        .map(Path::new)
    );
    assert_eq!(files(1), [Path::new("second/src/index.astro")]);
    assert_eq!(files(2), [Path::new("src/nested/src/page.mdx")]);
}

#[test]
fn mdx_import_positions_follow_reordering_and_removal() {
    let app = App::new();
    let page = "src/view.mdx";
    let external = "import Library from 'library';";
    let missing = "import Missing from './missing';";
    let local = "import Widget from './Card.astro';";
    let duplicate = "import Extra from './Card.astro';";
    let markup = "<Widget title='OK' />";
    app.write(
        page,
        &format!("{external}\n{local}\n{missing}\n{duplicate}\n\n{markup}"),
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec![
            "unused-local-import".into(),
            "unused-component-prop".into(),
        ]),
        ..CheckOptions::default()
    };
    let check = |session: &WorkspaceSession, expected: &[&str]| {
        assert_eq!(app.verify_rules(session, &options), expected);
    };
    check(&session, &["unused-local-import", "unused-local-import"]);
    for imports in [
        format!("{missing}\n{external}\n{local}"),
        format!("{local}\n{missing}\n{external}"),
    ] {
        app.write(page, &format!("{imports}\n\n{markup}"));
        session.update([page]).unwrap();
        check(&session, &["unused-local-import"]);
        let report = session.check(&options).unwrap();
        assert!(report.diagnostics[0].message.contains("Missing"));
    }
    app.write(page, "# No imports");
    session.update([page]).unwrap();
    check(&session, &["unused-component-prop"]);
    app.write(page, &format!("{local}\n\n{markup}"));
    session.update([page]).unwrap();
    check(&session, &[]);
}

#[test]
fn parallel_assembly_preserves_values_and_directory_scoped_imports() {
    let app = App::new();
    for group in ["one", "two"] {
        fs::create_dir(app.0.join("src").join(group)).unwrap();
        app.write(
            &format!("src/{group}/data.ts"),
            &format!("export const label = '{group}'; export const props = {{alt: label}};"),
        );
        for i in 0..64 {
            app.write(
                &format!("src/{group}/{i}.astro"),
                "---\nimport {label,props} from './data';\n---\n<h1>{label}</h1><img {...props}/>",
            );
        }
    }
    let run = |threads| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap()
            .install(|| {
                let ws = analyze_workspace(&app.0).unwrap();
                for group in ["one", "two"] {
                    let file = ws.file(Path::new(&format!("src/{group}/0.astro"))).unwrap();
                    assert_eq!(
                        file.astro.as_ref().unwrap().headings[0].text.as_deref(),
                        Some(group)
                    );
                }
                (
                    ws.files().cloned().collect::<Vec<_>>(),
                    render_json(&app.check()),
                )
            })
    };
    assert_eq!(run(1), run(4));
}

#[test]
fn identical_relative_mdx_imports_resolve_from_their_own_directories() {
    let app = App::new();
    fs::create_dir(app.0.join("src/sub")).unwrap();
    app.write(
        "src/sub/Card.astro",
        "---\ninterface Props { title?: string }\n---\n<slot/>",
    );
    app.write(
        "src/view.mdx",
        "import Card from './Card.astro';\n\n<Card title='OK' />",
    );
    app.write(
        "src/sub/view.mdx",
        "import Card from './Card.astro';\n\n<Card />",
    );
    let session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["unused-component-prop".into()]),
        ..CheckOptions::default()
    };
    let report = session.check(&options).unwrap();
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].path.as_deref(),
        Some(Path::new("src/sub/Card.astro"))
    );
}

#[test]
fn mdx_aliases_follow_config_edits_and_stay_scoped_to_each_app() {
    let app = App::new();
    let card = r#"{"compilerOptions":{"paths":{"ui":["./src/Card.astro"]}}}"#;
    let other = r#"{"compilerOptions":{"paths":{"ui":["./src/other.astro"]}}}"#;
    let caller = "import Item from 'ui';\n\n<Item title='hello' />";
    app.write("tsconfig.json", card);
    app.write("src/one.mdx", caller);
    app.write("src/two.mdx", caller);
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["unused-component-prop".into()]),
        ..CheckOptions::default()
    };
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());

    app.write("tsconfig.json", other);
    assert!(session.refresh().unwrap().parsed.is_empty());
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop"]
    );

    fs::create_dir_all(app.0.join("nested/src")).unwrap();
    app.write("nested/astro.config.mjs", "export default {};");
    app.write("nested/tsconfig.json", card);
    app.write(
        "nested/src/Card.astro",
        "---\ninterface Props { title?: string }\n---\n<slot/>",
    );
    app.write("nested/src/page.mdx", caller);
    assert!(session.refresh().unwrap().rebuilt);
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop"]
    );
    app.write("nested/src/page.mdx", "import Item from 'ui';\n\n<Item />");
    session.update(["nested/src/page.mdx"]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop", "unused-component-prop"]
    );
}

#[test]
fn nested_apps_check_absolute_links_only_against_their_own_complete_routes() {
    let app = App::new();
    fs::create_dir_all(app.0.join("src/pages")).unwrap();
    fs::create_dir_all(app.0.join("nested/src/pages")).unwrap();
    app.write("src/pages/index.md", "[root](/missing)");
    app.write(
        "nested/astro.config.mjs",
        "export default {base: '/nested'};",
    );
    app.write("nested/src/pages/index.md", "[nested](/missing)");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["broken-absolute-link".into()]),
        ..CheckOptions::default()
    };
    assert_eq!(
        app.verify_rules(&session, &options),
        ["broken-absolute-link"]
    );
    app.write("nested/astro.config.mjs", "export default {};");
    session.refresh().unwrap();
    assert_eq!(app.verify_rules(&session, &options).len(), 2);
    fs::create_dir_all(app.0.join("nested/src/content")).unwrap();
    app.write("nested/src/content/note.md", "# Note");
    session.refresh().unwrap();
    let report = session.check(&options).unwrap();
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].path.as_deref(),
        Some(Path::new("src/pages/index.md"))
    );
}

#[test]
fn component_index_tracks_excluded_callers_and_interactive_exports() {
    let app = App::new();
    let button = "export default function Button() { return <button>OK</button>; }";
    app.write("src/Button.tsx", button);
    let caller =
        "import Card from './Card.astro';\nimport Button from './Button';\n\n<Card />\n<Button />";
    app.write("src/view.mdx", caller);
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let mut options = CheckOptions {
        include: vec!["src/Card.astro".into()],
        rules: RuleFilter::Only(vec![
            "unused-component-prop".into(),
            "island-without-client-directive".into(),
        ]),
        ..CheckOptions::default()
    };
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop"]
    );
    app.write(
        "src/view.mdx",
        &caller.replace("<Card />", "<Card title='Used' />"),
    );
    session.update(["src/view.mdx"]).unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());
    options.include.clear();
    app.write(
        "src/Button.tsx",
        &button.replace("<button>", "<button onClick={() => show()}>"),
    );
    session.update(["src/Button.tsx"]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["island-without-client-directive"]
    );
    app.write("src/view.mdx", &format!("\n{caller}"));
    session.update(["src/view.mdx"]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop", "island-without-client-directive"]
    );
    app.write("src/Button.tsx", button);
    session.update(["src/Button.tsx"]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop"]
    );
}

#[test]
fn rechecks_astro_calls_and_values_passed_through_an_imported_spread() {
    let app = App::new();
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["unused-component-prop".into()]),
        ..CheckOptions::default()
    };
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop"]
    );
    let page = "---\nimport {Card,attrs} from './ui';\n---\n<Card {...attrs}/>";
    app.write(
        "src/page.astro",
        &page.replace("{...attrs}", "title='Used'"),
    );
    session.update(["src/page.astro"]).unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());
    app.write("src/page.astro", page);
    session.update(["src/page.astro"]).unwrap();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["unused-component-prop"]
    );
    app.write("src/data.ts", "export const attrs = {title: 'Used'};");
    session.update(["src/data.ts"]).unwrap();
    assert!(app.verify_rules(&session, &options).is_empty());
}

#[test]
fn diff_resolves_relative_imports_against_each_checkout() {
    let base = App::new();
    let head = App::new();
    let name = base.0.file_name().unwrap().to_str().unwrap();
    for app in [&base, &head] {
        app.write(
            "src/ui.ts",
            &format!("export {{attrs}} from '../../{name}/src/data';"),
        );
    }
    assert_ne!(
        base.check().diagnostics.len(),
        head.check().diagnostics.len()
    );
    app_verify_diff(&base, &head, &WorkspaceSession::open(&head.0).unwrap());
}

#[test]
fn mdx_mixed_headings_and_image_spreads_survive_edits() {
    let base = App::new();
    let head = App::new();
    let path = "src/guide.mdx";
    let original = "## Build\r\n<h3>Flags</h3>\r\n#### Output\r\n<img {...props} />";
    for app in [&base, &head] {
        app.write(path, original);
        app.write("src/view.md", "[flags](./guide.mdx#flags)");
    }
    let options = CheckOptions {
        include: vec![path.into(), "src/view.md".into()],
        ..CheckOptions::default()
    };
    let mut session = WorkspaceSession::open(&head.0).unwrap();
    assert_eq!(head.verify_rules(&session, &options), Vec::<String>::new());

    head.write(path, "## Build\r\n<h4>Other</h4>\r\n#### Output\r\n<img />");
    session.update([path]).unwrap();
    assert_eq!(
        head.verify_rules(&session, &options),
        [
            "heading-level-skipped",
            "image-missing-alt-text",
            "image-missing-dimensions",
            "broken-link-fragment"
        ]
    );
    let report = session.check(&options).unwrap();
    assert_eq!(report.diagnostics[0].line.unwrap().get(), 2);
    assert_eq!(report.diagnostics[1].line.unwrap().get(), 4);
    app_verify_diff(&base, &head, &session);

    head.write(path, "## Build\n<h3><Title /></h3>\n#### Output");
    session.refresh().unwrap();
    assert_eq!(head.verify_rules(&session, &options), Vec::<String>::new());
    app_verify_diff(&base, &head, &session);
}

#[test]
fn mdx_updates_recheck_incoming_links_and_diff_matches_separate_reports() {
    let base = App::new();
    let head = App::new();
    for app in [&base, &head] {
        app.write(
            "src/page.mdx",
            "import Card from './Card.astro';\n<Card/>\n[link](./guide.md#ok)",
        );
        app.write("src/guide.md", "# OK");
    }
    let mut session = WorkspaceSession::open(&head.0).unwrap();
    head.write("src/guide.md", "# No");
    let update = session.update(["src/guide.md"]).unwrap();
    assert_eq!(update.parsed, [Path::new("src/guide.md")]);
    assert!(update.evaluated.is_empty());
    app_verify_diff(&base, &head, &session);
    head.write(
        "src/page.mdx",
        "import Card from './Card.astro';\n<Card title='Title' />",
    );
    head.write(
        "src/data.ts",
        "export const attrs = {width: 31, alt: 'Hello'};",
    );
    session.refresh().unwrap();
    app_verify_diff(&base, &head, &session);
}

fn app_verify_diff(base: &App, head: &App, session: &WorkspaceSession) {
    head.verify(session);
    let expected = diff_reports(&base.check(), &head.check());
    let actual = diff(&DiffRequest {
        base: base.0.clone(),
        head: head.0.clone(),
        options: CheckOptions::default(),
    })
    .unwrap();
    assert_eq!(render_diff_json(&actual), render_diff_json(&expected));
}

fn phase<'a>(
    parent: &'a astro_diagnostics::profile::Phase,
    name: &str,
) -> &'a astro_diagnostics::profile::Phase {
    parent
        .children
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("missing {name} in {}", parent.name))
}

fn validate_timings(p: &astro_diagnostics::profile::Phase) {
    let child_ns = p.children.iter().map(|c| c.wall_ns).sum::<u64>();
    if p.name == "prepare" {
        assert_eq!(p.work_ns, Some(child_ns));
        assert!(p.children.iter().all(|c| c.wall_ns <= p.wall_ns));
    } else {
        assert!(child_ns <= p.wall_ns);
    }
    for child in &p.children {
        validate_timings(child);
    }
    if p.name == "sources" {
        assert_eq!(p.work_ns, Some(p.files.iter().map(|f| f.wall_ns).sum()));
        assert_eq!(p.files.len(), p.counts["read"]);
        assert_eq!(
            p.files.len(),
            p.counts["parsed"] + p.counts["reused"] + p.counts["unreadable"]
        );
        for f in &p.files {
            assert!(!Path::new(&f.path).is_absolute());
            assert_eq!(
                f.wall_ns,
                f.read_ns
                    + f.compare_ns
                    + f.validate_ns
                    + f.parse_ns
                    + f.semantic_ns
                    + f.mask_ns
                    + f.template_ns
                    + f.extract_ns
            );
            assert!(f.wall_ns <= p.wall_ns);
            if f.status == "reused" {
                assert_eq!(f.wall_ns, f.read_ns + f.compare_ns);
            }
        }
    } else if p.name == "rules" {
        assert_eq!(p.work_ns, Some(p.rules.iter().map(|r| r.wall_ns).sum()));
        assert!(p.rules.iter().all(|r| r.wall_ns <= p.wall_ns));
    }
}

fn verify_profiled_diff(
    base: &App,
    head: &App,
    threads: usize,
) -> astro_diagnostics::profile::Phase {
    let expected = diff_reports(&base.check(), &head.check());
    let request = DiffRequest {
        base: base.0.clone(),
        head: head.0.clone(),
        options: CheckOptions::default(),
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .unwrap();
    let measured = pool.install(|| astro_diagnostics::profile::diff(&request).unwrap());
    assert_eq!(
        render_diff_json(&measured.value),
        render_diff_json(&expected)
    );
    assert_eq!(measured.profile.threads, threads);
    validate_timings(&measured.profile.root);
    measured.profile.root
}

#[test]
fn diff_profiles_both_checkouts_and_reuses_unchanged_bindings() {
    let base = App::new();
    let head = App::new();
    for app in [&base, &head] {
        app.write(
            "tsconfig.json",
            r#"{"compilerOptions":{"paths":{"ui":["./src/Card.astro"]}}}"#,
        );
        app.write(
            "src/view.mdx",
            "import Card from 'ui';\n\n<Card title='Hi' />",
        );
        app.write("src/guide.md", "# Hello");
    }
    head.write("src/guide.md", "# New\n[link](./missing.md)");
    for threads in [1, 4] {
        let root = verify_profiled_diff(&base, &head, threads);
        let prepare = phase(&root, "prepare");
        assert_eq!(
            prepare.children.iter().map(|p| p.name).collect::<Vec<_>>(),
            ["base_open", "head_discovery"]
        );
        let refresh = phase(&root, "head_refresh");
        assert_eq!(refresh.counts["reparsed"], 1);
        assert_eq!(refresh.counts["evaluated"], 0);
        let sources = phase(refresh, "sources");
        assert_eq!(sources.counts["reused"], 6);
        assert!(sources
            .files
            .windows(2)
            .all(|pair| pair[0].path < pair[1].path));
        let analysis = phase(phase(&root, "head_check"), "analysis");
        assert_eq!(phase(analysis, "rules").caches["components"].builds, 0);
    }
}

#[test]
fn diff_checks_alias_targets_in_each_app_before_reusing_links() {
    let base = App::new();
    let head = App::new();
    let card = r#"{"compilerOptions":{"paths":{"ui":["./src/Card.astro"]}}}"#;
    for app in [&base, &head] {
        fs::create_dir_all(app.0.join("nested/src")).unwrap();
        app.write("nested/astro.config.ts", "export default {};");
        app.write(
            "nested/src/Card.astro",
            "---\ninterface Props { title?: string }\n---\n<slot/>",
        );
        app.write("nested/src/other.astro", "<aside/>");
        app.write(
            "nested/src/page.astro",
            "---\nimport Card from './Card.astro';\n---\n<Card/>",
        );
        for prefix in ["", "nested/"] {
            app.write(&format!("{prefix}tsconfig.json"), card);
            app.write(
                &format!("{prefix}src/one.mdx"),
                "import Card from 'ui';\n\n<Card title='Hello' />",
            );
        }
    }
    head.write(
        "nested/tsconfig.json",
        r#"{"compilerOptions":{"paths":{"ui":["./src/other.astro"]}}}"#,
    );
    assert_ne!(
        base.check().diagnostics.len(),
        head.check().diagnostics.len()
    );
    let root = verify_profiled_diff(&base, &head, 4);
    let refresh = phase(&root, "head_refresh");
    assert_eq!(refresh.counts["reparsed"], 0);
    assert!(refresh.counts["evaluated"] > 0);
}

#[test]
fn diff_preserves_base_errors_when_head_discovery_fails() {
    let base = App::new();
    let request = DiffRequest {
        base: base.0.clone(),
        head: base.0.join("missing"),
        options: CheckOptions {
            include: vec!["[".into()],
            ..CheckOptions::default()
        },
    };
    assert!(matches!(
        diff(&request),
        Err(astro_diagnostics::Error::Analysis(_))
    ));
    let missing = DiffRequest {
        base: base.0.join("missing-base"),
        options: CheckOptions::default(),
        ..request
    };
    assert!(matches!(astro_diagnostics::profile::diff(&missing),
        Err(astro_diagnostics::Error::Io {path, ..}) if path == missing.base));
}

#[test]
fn profiles_preserve_rule_order_suppression_and_excluded_targets() {
    let app = App::new();
    app.write("src/hidden.md", "# Heading");
    app.write(
        "src/view.mdx",
        "<!-- astro-diagnostics-ignore-file broken-link-fragment -->\n\n[bad](./hidden.md#missing)",
    );
    fs::write(app.0.join("src/invalid.md"), [0xff]).unwrap();
    let request = CheckRequest {
        root: app.0.clone(),
        options: CheckOptions {
            include: vec!["src/view.mdx".into()],
            rules: RuleFilter::Only(vec![
                "broken-link-fragment".into(),
                "unused-local-import".into(),
                "broken-link-fragment".into(),
            ]),
            ..CheckOptions::default()
        },
    };
    for threads in [1, 4] {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .unwrap();
        let measured = pool.install(|| astro_diagnostics::profile::check(&request).unwrap());
        assert_eq!(
            render_json(&measured.value),
            render_json(&check(&request).unwrap())
        );
        assert_eq!(measured.profile.threads, threads);
        let root = &measured.profile.root;
        validate_timings(root);
        let sources = phase(phase(root, "facts"), "sources");
        assert_eq!(sources.counts["unreadable"], 1);
        let analysis = phase(root, "analysis");
        let rules = phase(analysis, "rules");
        assert_eq!(
            rules
                .rules
                .iter()
                .map(|r| (r.id, r.findings))
                .collect::<Vec<_>>(),
            [
                ("broken-link-fragment", 1),
                ("unused-local-import", 0),
                ("broken-link-fragment", 1)
            ]
        );
        assert_eq!(rules.caches["anchors"].builds, 1);
        assert_eq!(rules.caches["anchors"].reuses, 1);
        assert_eq!(phase(analysis, "suppress").counts["suppressed"], 2);
        assert_eq!(analysis.counts["diagnostics"], 0);
    }
}

#[test]
fn concurrent_profiles_attribute_shared_builds_once_without_mixing_rules() {
    let app = App::new();
    app.write(
        "src/view.mdx",
        "import Card from './Card.astro';\n\n<Card />\n\n# Hello\n\n[ok](#hello)",
    );
    let opened = WorkspaceSession::open_profiled(&app.0).unwrap();
    validate_timings(&opened.profile.root);
    let session = opened.value;
    let options = CheckOptions::default();
    let filtered = CheckOptions {
        rules: RuleFilter::Only(vec!["broken-link-fragment".into()]),
        ..CheckOptions::default()
    };
    let (first, second) = std::thread::scope(|scope| {
        let a = scope.spawn(|| session.check_profiled(&options).unwrap());
        let b = scope.spawn(|| session.check_profiled(&filtered).unwrap());
        (a.join().unwrap(), b.join().unwrap())
    });
    validate_timings(&first.profile.root);
    validate_timings(&second.profile.root);
    let a = phase(phase(&first.profile.root, "analysis"), "rules");
    let b = phase(phase(&second.profile.root, "analysis"), "rules");
    assert_eq!(b.rules.len(), 1);
    assert!(a.rules.len() > 1);
    assert_eq!(a.caches["anchors"].builds + b.caches["anchors"].builds, 1);
    assert_eq!(a.caches["anchors"].reuses + b.caches["anchors"].reuses, 1);
    assert_eq!(a.caches["components"].builds, 1);
    assert_eq!(b.caches["components"].builds, 0);
    // Astro and MDX each have one file with local imports. Both are lazy.
    assert_eq!(a.caches["unused_imports"].builds, 2);
    let again = session.check_profiled(&options).unwrap();
    let warm = phase(phase(&again.profile.root, "analysis"), "rules");
    assert!(warm.caches.values().all(|c| c.builds == 0));
    // Either selection can finish last. Now the full selection is guaranteed warm.
    let cached = session.check_profiled(&options).unwrap();
    let reused = phase(phase(&cached.profile.root, "analysis"), "rules");
    assert_eq!(reused.rules.iter().filter(|r| r.reused).count(), 15);
    assert!(reused
        .caches
        .values()
        .all(|c| c.builds == 0 && c.reuses == 0));
    assert_eq!(render_json(&cached.value), render_json(&again.value));
    assert_eq!(render_json(&first.value), render_json(&again.value));
    assert_eq!(render_json(&first.value), render_json(&app.check()));
}

#[test]
fn matches_lean_source_decisions_after_rediscovery() {
    fn put(app: &App, path: &str, input: &str) {
        match input {
            "new" => {}
            "bad" => fs::write(app.0.join(path), [0xff]).unwrap(),
            "empty" => app.write(path, ""),
            "a" => app.write(path, "# Title\n\n### A"),
            "b" => app.write(path, "# Title\n\n##  B"),
            _ => panic!("unexpected Lean input {input}"),
        }
    }

    let mut cases = 0;
    for line in include_str!("../src/facts/incremental.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("source "))
    {
        let [previous, notified, input, decision]: [&str; 4] = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        for path in ["src/extra.mdx", "src/extra.astro"] {
            let app = App::new();
            put(&app, path, previous);
            let mut session = WorkspaceSession::open(&app.0).unwrap();
            app.verify(&session);
            put(&app, path, input);
            // A configuration event forces discovery, even for existing files.
            let mut paths = vec!["astro.config.mjs"];
            if notified.parse::<bool>().unwrap() {
                paths.push(path);
            }
            let result = session.update_profiled(paths).unwrap();
            let sources = phase(&result.profile.root, "sources");
            let actual = match sources.files.as_slice() {
                [] => "skip",
                [f] if f.path == path && f.status == "reused" => "reuse",
                [f] if f.path == path && matches!(f.status, "parsed" | "unreadable") => "parse",
                files => panic!("unexpected source reads: {files:?}"),
            };
            assert_eq!(actual, decision, "{path} {line}");
            app.verify(&session);
            cases += 1;
        }
    }
    assert_eq!(cases, 52);
}

#[test]
fn matches_lean_fragment_scopes_after_retargeting() {
    const OWNER: &str = "src/index.md";
    const TARGETS: [&str; 2] = ["src/a.md", "src/b.md"];
    fn links(mask: usize) -> String {
        ["[a](./a.md#hello)\n", "[b](./b.md#hello)\n"]
            .into_iter()
            .enumerate()
            .filter_map(|(i, link)| (mask & (1 << i) != 0).then_some(link))
            .collect()
    }

    let options = CheckOptions {
        include: vec![OWNER.into()],
        rules: RuleFilter::Only(vec!["broken-link-fragment".into()]),
        ..CheckOptions::default()
    };
    let mut cases = 0;
    for line in include_str!("../src/facts/incremental.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("fragment "))
    {
        let mut fields = line.split_whitespace();
        let app = App::new();
        app.write(OWNER, &links(fields.next().unwrap().parse().unwrap()));
        for target in TARGETS {
            app.write(target, "# Hello");
        }
        let mut session = WorkspaceSession::open(&app.0).unwrap();
        app.verify_rules(&session, &options);
        app.write(OWNER, &links(fields.next().unwrap().parse().unwrap()));
        session.update([OWNER]).unwrap();
        app.verify_rules(&session, &options);

        let mut missing = 0;
        for (mask, rerun) in fields.enumerate() {
            missing ^= mask;
            let mut changed = Vec::new();
            for (i, target) in TARGETS.into_iter().enumerate() {
                if mask & (1 << i) != 0 {
                    changed.push(target);
                    app.write(
                        target,
                        if missing & (1 << i) == 0 {
                            "# Hello"
                        } else {
                            "# Other"
                        },
                    );
                }
            }
            session.update(changed).unwrap();
            let result = session.check_profiled(&options).unwrap();
            let rule = &phase(phase(&result.profile.root, "analysis"), "rules").rules[0];
            assert_eq!(
                rule.reused,
                !rerun.parse::<bool>().unwrap(),
                "{line} {mask}"
            );
            app.verify_rules(&session, &options);
            cases += 1;
        }
    }
    assert_eq!(cases, 64);
}

#[test]
fn matches_lean_title_scopes_across_pending_edits() {
    const A: &str = "src/content/docs/a.md";
    const B: &str = "src/content/docs/b.mdx";
    const EXCLUDED: &str = "src/content/docs/excluded.md";
    fn edit(app: &App, session: &mut WorkspaceSession, state: usize) {
        let titles = ["# No title", "---\ntitle: X\n---", "---\ntitle: Y\n---"];
        app.write(A, titles[state % 3]);
        app.write(B, titles[state / 3]);
        session.update([A, B]).unwrap();
    }

    let app = App::new();
    for dir in ["docs", "other"] {
        fs::create_dir_all(app.0.join("src/content").join(dir)).unwrap();
    }
    for path in [A, B, EXCLUDED, "src/content/docs/_partial.md"] {
        app.write(path, "---\ntitle: X\n---");
    }
    for (path, title) in [
        ("docs/c.md", "X"),
        ("docs/d.mdx", "X"),
        ("docs/e.md", "Y"),
        ("docs/f.md", "Z"),
        ("other/g.md", "X"),
        ("other/h.md", "X"),
    ] {
        app.write(
            &format!("src/content/{path}"),
            &format!("---\ntitle: {title}\n---"),
        );
    }
    let options = CheckOptions {
        exclude: vec![EXCLUDED.into()],
        rules: RuleFilter::Only(vec!["duplicate-frontmatter-title".into()]),
        ..CheckOptions::default()
    };
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let mut cases = 0;
    for line in include_str!("../src/facts/incremental.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("title "))
    {
        let [old, new, scope, findings]: [usize; 4] = line
            .split_whitespace()
            .map(|field| field.parse().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        edit(&app, &mut session, old);
        session.check(&options).unwrap();
        // Neither transient Z nor a change in an excluded file should
        // schedule the unchanged sibling f.md or the X group.
        app.write(A, "---\ntitle: Z\n---");
        app.write(
            EXCLUDED,
            if cases % 2 == 0 {
                "# None"
            } else {
                "---\ntitle: X\n---"
            },
        );
        session.update([A, EXCLUDED]).unwrap();
        edit(&app, &mut session, new);
        let result = session.check_profiled(&options).unwrap();
        let rule = &phase(phase(&result.profile.root, "analysis"), "rules").rules[0];
        assert_eq!(rule.scoped_pages, Some(scope), "{line}");
        assert_eq!(rule.reused, scope == 0, "{line}");
        assert_eq!(rule.findings, findings, "{line}");
        let fresh = check(&CheckRequest {
            root: app.0.clone(),
            options: options.clone(),
        })
        .unwrap();
        assert_eq!(render_json(&result.value), render_json(&fresh), "{line}");
        cases += 1;
    }
    assert_eq!(cases, 81);
}

#[test]
fn profiled_edits_measure_reuse_reevaluation_and_rediscovery() {
    let app = App::new();
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let same = session.refresh_profiled().unwrap();
    validate_timings(&same.profile.root);
    assert_eq!(phase(&same.profile.root, "sources").counts["reused"], 5);
    assert_eq!(same.value, WorkspaceUpdate::default());
    app.write("src/data.ts", "export const attrs = { width: 42 };");
    let updated = session
        .update_profiled(["./src/data.ts", "src/data.ts"])
        .unwrap();
    validate_timings(&updated.profile.root);
    assert_eq!(phase(&updated.profile.root, "sources").counts["read"], 1);
    assert!(!updated
        .profile
        .root
        .children
        .iter()
        .any(|p| p.name == "discovery"));
    assert_eq!(updated.profile.root.counts["reparsed"], 1);
    assert_eq!(
        updated.profile.root.counts["evaluated"],
        updated.value.evaluated.len()
    );
    assert!(updated
        .value
        .evaluated
        .contains(&PathBuf::from("src/page.astro")));
    app.verify(&session);

    app.write("src/added.mdx", "# New");
    let added = session.update_profiled(["src/added.mdx"]).unwrap();
    assert_eq!(added.profile.root.counts["rebuilt"], 1);
    assert!(added.value.evaluated.is_empty());
    assert_eq!(added.profile.root.counts["skipped_sources"], 5);
    let sources = phase(&added.profile.root, "sources");
    assert_eq!(sources.counts["read"], 1);
    assert_eq!(sources.counts["reused"], 0);
    assert_eq!(sources.files[0].path, "src/added.mdx");
    assert!(added.value.rebuilt);
    fs::write(app.0.join("src/added.mdx"), [0xff]).unwrap();
    let invalid = session.update_profiled(["src/added.mdx"]).unwrap();
    assert_eq!(
        phase(&invalid.profile.root, "sources").counts["unreadable"],
        1
    );
    app.write("src/added.mdx", "");
    let fixed = session.update_profiled(["src/added.mdx"]).unwrap();
    assert_eq!(phase(&fixed.profile.root, "sources").counts["parsed"], 1);
    app.verify(&session);
}

#[test]
fn rediscovery_remaps_both_sides_of_a_mixed_batch_and_skips_assets() {
    let app = App::new();
    fs::create_dir(app.0.join("public")).unwrap();
    app.write("src/guide.md", "[missing](./absent.md)");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.verify(&session);
    app.write("src/page.astro", "<img />");
    app.write("src/data.ts", "export const attrs = {};");
    app.write("public/banner.svg", "<svg/>");
    fs::rename(app.0.join("src/other.astro"), app.0.join("src/A.astro")).unwrap();
    let batch = session
        .update_profiled([
            "src/page.astro",
            "src/other.astro",
            "src/A.astro",
            "public/banner.svg",
            "./src/data.ts",
            "src/guide.md",
            "src/page.astro",
        ])
        .unwrap();
    validate_timings(&batch.profile.root);
    assert!(batch.value.rebuilt);
    assert_eq!(
        batch.value.parsed,
        ["src/A.astro", "src/data.ts", "src/page.astro"].map(PathBuf::from)
    );
    let sources = phase(&batch.profile.root, "sources");
    assert_eq!(sources.counts["read"], 4);
    assert_eq!(sources.counts["reused"], 1);
    assert_eq!(batch.profile.root.counts["skipped_sources"], 2);
    app.verify(&session);

    app.write("public/banner.svg", "<svg></svg>");
    let asset = session.update_profiled(["public/banner.svg"]).unwrap();
    assert_eq!(phase(&asset.profile.root, "sources").counts["read"], 0);
    assert_eq!(asset.value, WorkspaceUpdate::default());
    app.verify(&session);
}

#[test]
fn rediscovery_reads_reclassified_and_unreadable_sources() {
    let app = App::new();
    fs::create_dir_all(app.0.join("src/nested/src")).unwrap();
    let page = "src/nested/src/index.md";
    app.write(page, "# Same contents");
    app.write("src/empty.md", "");
    fs::write(app.0.join("src/bad.mdx"), [0xff]).unwrap();
    fs::write(app.0.join("src/bad.ts"), [0xff]).unwrap();
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let config = "src/nested/astro.config.mjs";
    app.write(config, "export default {};");
    let new_root = session.update_profiled([config]).unwrap();
    let sources = phase(&new_root.profile.root, "sources");
    assert!(new_root.value.rebuilt);
    assert_eq!(sources.counts["read"], 3);
    assert_eq!(sources.counts["unreadable"], 2);
    assert_eq!(sources.files[2].path, page);
    assert_eq!(new_root.profile.root.counts["skipped_sources"], 6);
    app.verify(&session);

    app.write("src/bad.mdx", "");
    app.write("src/bad.ts", "");
    let retry = session.update_profiled(["tsconfig.json"]).unwrap();
    assert_eq!(phase(&retry.profile.root, "sources").counts["read"], 2);
    assert_eq!(
        retry.value.parsed,
        ["src/bad.mdx", "src/bad.ts"].map(PathBuf::from)
    );
    app.verify(&session);
}

#[test]
fn directory_events_and_refresh_still_compare_all_sources() {
    let app = App::new();
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.write("src/other.astro", "<img />");
    let directory = session.update_profiled(["src"]).unwrap();
    assert_eq!(phase(&directory.profile.root, "sources").counts["read"], 5);
    assert_eq!(directory.value.parsed, [Path::new("src/other.astro")]);
    app.verify(&session);

    app.write("src/other.astro", "<div />");
    let refresh = session.refresh_profiled().unwrap();
    assert_eq!(phase(&refresh.profile.root, "sources").counts["read"], 5);
    assert_eq!(refresh.value.parsed, [Path::new("src/other.astro")]);
    app.verify(&session);
}

#[test]
fn page_renumbering_preserves_imports_and_invalidates_mdx_callers() {
    let app = App::new();
    let barrel = "src/barrel.ts";
    let card = "export {default} from './Card.astro';";
    let other = "export {default} from './other.astro';";
    app.write(barrel, card);
    app.write(
        "src/view.mdx",
        "import Item from './barrel';\n\n<Item title='Hello' />",
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["unused-component-prop".into()]),
        ..CheckOptions::default()
    };
    let unused = |s: &WorkspaceSession| app.verify_rules(s, &options);
    assert!(unused(&session).is_empty());
    // Populate reverse dependencies before moving the existing MDX page.
    app.write(barrel, other);
    session.update([barrel]).unwrap();
    assert_eq!(unused(&session), ["unused-component-prop"]);
    app.write("src/aaa.md", "# New");
    let added = session.update(["src/aaa.md"]).unwrap();
    assert!(added.rebuilt && added.evaluated.is_empty());
    assert_eq!(unused(&session), ["unused-component-prop"]);

    app.write(barrel, card);
    session.update([barrel]).unwrap();
    assert!(unused(&session).is_empty());
    // Shift the MDX ID back and retarget the re-export in the same batch.
    fs::remove_file(app.0.join("src/aaa.md")).unwrap();
    app.write(barrel, other);
    let mixed = session.update([barrel, "src/aaa.md"]).unwrap();
    assert_eq!(mixed.evaluated, [Path::new(barrel)]);
    assert_eq!(unused(&session), ["unused-component-prop"]);
    app.verify(&session);

    fs::remove_file(app.0.join("src/view.mdx")).unwrap();
    let removed = session.refresh().unwrap();
    assert!(removed.rebuilt && removed.evaluated.is_empty());
    app.verify(&session);
}

#[test]
fn page_addition_with_new_aliases_relinks_native_imports() {
    let app = App::new();
    app.write("src/ui.ts", "export {attrs} from '@data';");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    app.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"paths":{"@data":["./src/data.ts"]}}}"#,
    );
    app.write("src/new.md", "# New");
    let update = session
        .update_profiled(["src/new.md", "tsconfig.json"])
        .unwrap();
    assert!(update.value.rebuilt);
    assert_eq!(update.value.evaluated.len(), 5);
    assert_eq!(phase(&update.profile.root, "sources").counts["read"], 1);
    app.verify(&session);
}

#[test]
fn batched_edits_update_siblings_and_replace_incoming_fragment_edges() {
    let app = App::new();
    fs::create_dir_all(app.0.join("src/content/docs")).unwrap();
    fs::create_dir_all(app.0.join("src/content/blog")).unwrap();
    let a = "src/content/docs/a.md";
    let b = "src/content/docs/b.mdx";
    let from = "src/content/blog/from.md";
    let other = "src/content/blog/other.mdx";
    app.write(a, "---\ntitle: A\n---\n# Hello");
    app.write(b, "---\ntitle: B\n---\n# Hello");
    app.write(from, "---\ntitle: C\n---\n[go](../docs/a#hello)");
    app.write(other, "---\ntitle: C\n---\n[bad](#oops)");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec![
            "heading-level-skipped".into(),
            "duplicate-frontmatter-title".into(),
            "broken-link-fragment".into(),
            "broken-link-fragment".into(),
        ]),
        ..CheckOptions::default()
    };
    let verify = |session: &WorkspaceSession, counts: [usize; 4], scopes: [usize; 4]| {
        let result = session.check_profiled(&options).unwrap();
        let rules = &phase(phase(&result.profile.root, "analysis"), "rules").rules;
        assert_eq!(rules.iter().map(|r| r.findings).collect::<Vec<_>>(), counts);
        assert_eq!(
            rules
                .iter()
                .map(|r| r.scoped_pages.unwrap())
                .collect::<Vec<_>>(),
            scopes
        );
        assert!(rules
            .iter()
            .all(|r| r.reused == (r.scoped_pages == Some(0))));
        let fresh = check(&CheckRequest {
            root: app.0.clone(),
            options: options.clone(),
        })
        .unwrap();
        assert_eq!(render_json(&result.value), render_json(&fresh));
    };
    verify(&session, [0, 2, 1, 1], [7; 4]);
    verify(&session, [0, 2, 1, 1], [0; 4]);
    app.write(a, "---\ntitle: B\n---\n# Goodbye");
    session.update([a]).unwrap();
    verify(&session, [0, 4, 2, 2], [1, 2, 2, 2]);
    app.write(from, "---\ntitle: C\n---\n[go](../docs/b#hello)");
    session.update([from]).unwrap();
    app.write(b, "---\ntitle: D\n---\n# Hello");
    session.update([b]).unwrap();
    session.update([b]).unwrap();
    verify(&session, [0, 2, 1, 1], [2, 2, 2, 2]);
    app.write(a, "---\ntitle: A\n---\n# Hello");
    session.update([a]).unwrap();
    verify(&session, [0, 2, 1, 1], [1, 1, 1, 1]);
    app.write(b, "---\ntitle: D\n---\n# Gone");
    session.refresh().unwrap();
    verify(&session, [0, 2, 2, 2], [1, 0, 2, 2]);
}

#[test]
fn options_reindex_and_external_inputs_do_not_reuse_stale_findings() {
    let app = App::new();
    fs::create_dir_all(app.0.join("src/pages")).unwrap();
    app.write(
        "src/pages/index.md",
        "[missing](/missing)\n\n[local](./other.md)",
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let mut options = CheckOptions {
        rules: RuleFilter::Only(vec![
            "broken-relative-link".into(),
            "broken-absolute-link".into(),
            "broken-built-link".into(),
        ]),
        ..CheckOptions::default()
    };
    assert_eq!(
        app.verify_rules(&session, &options),
        ["broken-absolute-link", "broken-relative-link"]
    );
    app.write("astro.config.mjs", "export default { integrations: [] };");
    assert_eq!(
        app.verify_rules(&session, &options),
        ["broken-relative-link"]
    );
    fs::create_dir(app.0.join("dist")).unwrap();
    app.write("dist/index.html", "<a href='/dead'>missing</a>");
    assert_eq!(
        app.verify_rules(&session, &options),
        ["broken-built-link", "broken-relative-link"]
    );
    app.write("dist/index.html", "<p>fresh</p>");
    assert_eq!(
        app.verify_rules(&session, &options),
        ["broken-relative-link"]
    );
    options.exclude.push("src/pages/**".into());
    assert!(app.verify_rules(&session, &options).is_empty());
    options.exclude.clear();
    assert_eq!(
        app.verify_rules(&session, &options),
        ["broken-relative-link"]
    );
    app.write("src/pages/other.md", "# New target");
    assert!(session.refresh().unwrap().rebuilt);
    assert!(!app
        .verify_rules(&session, &options)
        .iter()
        .any(|id| id == "broken-relative-link"));
}

#[test]
fn changed_threshold_and_reevaluated_importer_refresh_cached_results() {
    let app = App::new();
    app.write("src/other.astro", "<Island client:load />");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let mut options = CheckOptions {
        rules: RuleFilter::Only(vec![
            "image-missing-alt-text".into(),
            "too-many-hydrated-islands".into(),
        ]),
        ..CheckOptions::default()
    };
    assert!(app.verify_rules(&session, &options).is_empty());
    options.thresholds.hydrated_islands_warning = 0;
    assert_eq!(
        app.verify_rules(&session, &options),
        ["too-many-hydrated-islands"]
    );
    app.write("src/data.ts", "export const attrs = { width: 42 };");
    session.update(["src/data.ts"]).unwrap();
    let result = session.check_profiled(&options).unwrap();
    let rules = &phase(phase(&result.profile.root, "analysis"), "rules").rules;
    assert!(rules.iter().all(|r| r.scoped_pages == Some(1)));
    assert_eq!(
        app.verify_rules(&session, &options),
        ["too-many-hydrated-islands", "image-missing-alt-text"]
    );
    app.verify(&session);
}

#[test]
fn inventory_ids_keep_assets_and_markdown_out_of_the_module_graph() {
    let app = App::new();
    fs::create_dir(app.0.join("public")).unwrap();
    app.write("public/client.js", "export const title = 'asset';");
    app.write("src/guide.md", "# Page");
    app.write(
        "src/data.ts",
        "export { title } from '../public/client.js';",
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    for path in ["public/client.js", "src/guide.md"] {
        assert!(session.analysis().file(Path::new(path)).is_none());
        assert_eq!(
            session
                .analysis()
                .resolve(Path::new(path), astro_diagnostics::Span::empty(0)),
            Err(UnknownReason::Unresolved)
        );
    }
    app.verify(&session);
    app.write("src/AAA.astro", "<img src='/example.png'>");
    assert!(session.refresh().unwrap().rebuilt);
    app.verify(&session);
    app.write("src/guide.md", "# Edit\n\n### Skipped");
    session.update(["src/guide.md"]).unwrap();
    app.verify(&session);
}

#[test]
fn cached_sibling_findings_follow_inline_suppression_without_a_title_change() {
    let app = App::new();
    fs::create_dir(app.0.join("src/content")).unwrap();
    let page = "src/content/a.md";
    let title = "---\ntitle: Same\n---\n";
    app.write(page, title);
    app.write("src/content/b.md", title);
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["duplicate-frontmatter-title".into()]),
        ..CheckOptions::default()
    };
    assert_eq!(app.verify_rules(&session, &options).len(), 2);
    for (suffix, count) in [
        (
            "<!-- astro-diagnostics-ignore-file duplicate-frontmatter-title -->",
            1,
        ),
        ("", 2),
    ] {
        app.write(page, &format!("{title}{suffix}"));
        session.update([page]).unwrap();
        let checked = session.check_profiled(&options).unwrap();
        let rule = &phase(phase(&checked.profile.root, "analysis"), "rules").rules[0];
        assert!(rule.reused);
        assert_eq!(rule.findings, 2);
        assert_eq!(checked.value.diagnostics.len(), count);
        assert_eq!(app.verify_rules(&session, &options).len(), count);
    }
}

#[test]
fn shared_reports_keep_old_snapshots_and_only_merge_affected_entries() {
    let app = App::new();
    let text = "# Start\n\n### Skipped";
    for path in ["src/a.md", "src/b.mdx", "src/c.md"] {
        app.write(path, text);
    }
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["heading-level-skipped".into(); 2]),
        include: vec!["src/*.md*".into()],
        ..CheckOptions::default()
    };
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let first = session.check_shared(&options).unwrap();
    assert_eq!(first.diagnostics.len(), 6);
    let original = render_json(&first);
    let retained = first.diagnostics[0].compact_json().unwrap();
    let moved = &first.diagnostics[2];
    assert_eq!(moved.line.unwrap().get(), 3);
    let old_json = moved.compact_json().unwrap().get().to_owned();

    app.write("src/b.mdx", &format!("\n\n{text}"));
    session.update(["src/b.mdx"]).unwrap();
    let next = session.check_shared_profiled(&options).unwrap();
    let analysis = phase(&next.profile.root, "analysis");
    let context = phase(analysis, "context");
    assert_eq!(context.counts["plan_reused"], 1);
    assert_eq!(context.counts["selected_pages"], 3);
    assert_eq!(phase(analysis, "rules").counts["retained"], 4);
    assert_eq!(phase(analysis, "suppress").counts["checked"], 2);
    assert_eq!(phase(analysis, "sort").counts["incoming"], 2);
    let report = next.value;
    let fresh = check(&CheckRequest {
        root: app.0.clone(),
        options: options.clone(),
    })
    .unwrap();
    assert_eq!(render_json(&report), render_json(&fresh));
    assert_eq!(
        serde_json::to_vec(&report).unwrap(),
        serde_json::to_vec(&fresh).unwrap()
    );
    assert!(std::ptr::eq(
        retained,
        report.diagnostics[0].compact_json().unwrap()
    ));
    assert_eq!(report.diagnostics[2].fingerprint, moved.fingerprint);
    assert_eq!(report.diagnostics[2].line.unwrap().get(), 5);
    assert_ne!(
        report.diagnostics[2].compact_json().unwrap().get(),
        old_json
    );
    for (cached, owned) in report.diagnostics.iter().zip(&fresh.diagnostics) {
        assert_eq!(
            cached.compact_json().unwrap().get(),
            serde_json::to_string(owned).unwrap()
        );
    }
    app.write("src/b.mdx", "# Fixed");
    session.refresh().unwrap();
    assert_eq!(app.verify_rules(&session, &options).len(), 4);
    drop(session);
    assert_eq!(render_json(&first), original);
    assert_eq!(moved.compact_json().unwrap().get(), old_json);
}

#[test]
fn absolute_links_follow_each_apps_config_and_dirty_sources_independently() {
    let app = App::new();
    for prefix in ["", "nested/"] {
        fs::create_dir_all(app.0.join(format!("{prefix}src/pages"))).unwrap();
        app.write(&format!("{prefix}astro.config.mjs"), "export default {};");
        app.write(&format!("{prefix}src/pages/index.md"), "[link](/missing)");
        app.write(&format!("{prefix}src/pages/ok.astro"), "<main />");
    }
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let options = CheckOptions {
        rules: RuleFilter::Only(vec!["broken-absolute-link".into()]),
        ..CheckOptions::default()
    };
    let verify = |session: &WorkspaceSession, reused: usize, pages: usize, findings: usize| {
        let result = session.check_profiled(&options).unwrap();
        let analysis = phase(&result.profile.root, "analysis");
        assert_eq!(phase(analysis, "context").counts["plan_reused"], reused);
        let rule = &phase(analysis, "rules").rules[0];
        assert_eq!(rule.scoped_pages, Some(pages));
        assert_eq!(rule.reused, pages == 0);
        assert_eq!(rule.findings, findings);
        let fresh = check(&CheckRequest {
            root: app.0.clone(),
            options: options.clone(),
        })
        .unwrap();
        assert_eq!(render_json(&result.value), render_json(&fresh));
    };
    assert_eq!(app.verify_rules(&session, &options).len(), 2);
    verify(&session, 1, 0, 2);
    app.write(
        "nested/astro.config.mjs",
        "export default { integrations: [] };",
    );
    verify(&session, 1, 1, 1);
    app.write("nested/src/pages/index.md", "[changed](/still-missing)");
    session.update(["nested/src/pages/index.md"]).unwrap();
    verify(&session, 1, 0, 1);
    app.write("src/pages/index.md", "[fixed](/ok)");
    app.write("nested/astro.config.mjs", "export default {};");
    session.update(["src/pages/index.md"]).unwrap();
    verify(&session, 1, 2, 1);
    app.write("nested/src/pages/still-missing.astro", "<main />");
    assert!(session.refresh().unwrap().rebuilt);
    let selected = app.check().workspace.file_count;
    verify(&session, 0, selected, 0);
    verify(&session, 1, 0, 0);
}

#[test]
fn a_diff_reuses_ids_but_reads_the_head_route_config_and_app_roots() {
    let base = App::new();
    let head = App::new();
    for app in [&base, &head] {
        fs::create_dir_all(app.0.join("src/pages")).unwrap();
        app.write("src/pages/page.md", "[link](/missing)");
    }
    base.write("astro.config.mjs", "export default { i18n: {} };");
    let profile = verify_profiled_diff(&base, &head, 4);
    let analysis = phase(phase(&profile, "head_check"), "analysis");
    assert_eq!(phase(analysis, "context").counts["plan_reused"], 1);
    let routes = phase(analysis, "rules")
        .rules
        .iter()
        .find(|r| r.id == "broken-absolute-link")
        .unwrap();
    assert_eq!(routes.scoped_pages, Some(1));
    assert_eq!(routes.findings, 1);
}

#[test]
fn shared_escape_counts_survive_multiple_writers_and_batched_moves() {
    let app = App::new();
    let a = "src/other.astro";
    let b = "src/second.astro";
    let writer = "---\nimport {attrs} from './data';\nattrs.height = 10;\n---\n";
    app.write(a, writer);
    app.write(b, "<aside/>");
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let verify = |session: &WorkspaceSession, expected| {
        app.verify(session);
        let page = session
            .analysis()
            .file(Path::new("src/page.astro"))
            .unwrap();
        assert_eq!(page.elements[1].presence("height"), expected);
    };
    let escaped = Presence::Unknown(UnknownReason::MutatedOrEscaped);
    verify(&session, escaped);
    app.write(b, writer);
    let change = session.update_profiled([b]).unwrap();
    assert_eq!(change.value.evaluated, [Path::new(b)]);
    let recompute = phase(&change.profile.root, "recompute");
    assert_eq!(phase(recompute, "escapes").counts["modules"], 1);
    verify(&session, escaped);

    app.write(a, "<aside/>");
    assert_eq!(session.update([a]).unwrap().evaluated, [Path::new(a)]);
    verify(&session, escaped);
    app.write(a, writer);
    app.write(b, "<aside/>");
    assert_eq!(session.update([a, b]).unwrap().evaluated.len(), 2);
    verify(&session, escaped);

    app.write(a, "<aside/>");
    let change = session.update([a]).unwrap();
    assert!(change.evaluated.contains(&PathBuf::from("src/page.astro")));
    verify(&session, Presence::Absent);
}

#[test]
fn retargeting_a_reexport_moves_an_unchanged_writers_escape() {
    let app = App::new();
    let alias = "src/alias.ts";
    let writer = "src/write.ts";
    let mutate = "import {attrs} from './alias'; attrs.height = 10;";
    app.write("src/alternate.ts", "export const attrs = {width: 55};");
    app.write(alias, "export {attrs} from './data';");
    app.write(writer, mutate);
    app.write(
        "src/alt.astro",
        "---\nimport {attrs} from './alternate';\n---\n<img {...attrs}/>",
    );
    let mut session = WorkspaceSession::open(&app.0).unwrap();
    let verify = |session: &WorkspaceSession, original, alternate| {
        app.verify(session);
        let ws = session.analysis();
        assert_eq!(
            ws.file(Path::new("src/page.astro")).unwrap().elements[1].presence("height"),
            original
        );
        assert_eq!(
            ws.file(Path::new("src/alt.astro")).unwrap().elements[0].presence("height"),
            alternate
        );
    };
    let escaped = Presence::Unknown(UnknownReason::MutatedOrEscaped);
    verify(&session, escaped, Presence::Absent);
    app.write(alias, "export {attrs} from './alternate';");
    let change = session.update([alias]).unwrap();
    assert_eq!(change.parsed, [Path::new(alias)]);
    assert!(change.evaluated.contains(&PathBuf::from(writer)));
    verify(&session, Presence::Absent, escaped);

    // The writer is both edited and relinked, so its old edge must be removed once.
    app.write(alias, "export {attrs} from './data';");
    app.write(writer, &format!("\n{mutate}"));
    session.update([writer, alias]).unwrap();
    verify(&session, escaped, Presence::Absent);
    app.write(
        "src/data.ts",
        "\nexport const attrs = {width: 30, alt: 'Hello'};",
    );
    session.update(["src/data.ts"]).unwrap();
    verify(&session, escaped, Presence::Absent);

    fs::remove_file(app.0.join(writer)).unwrap();
    assert!(session.refresh().unwrap().rebuilt);
    verify(&session, Presence::Absent, Presence::Absent);
}
