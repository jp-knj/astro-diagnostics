use astro_diagnostics::{
    analyze_workspace, check, diff, diff_reports,
    facts::{Presence, StaticValue, UnknownReason},
    render_diff_json, render_json, CheckOptions, CheckReport, CheckRequest, DiffRequest,
    WorkspaceSession, WorkspaceUpdate,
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
    let changed = session.update(["tsconfig.json"]).unwrap();
    assert!(changed.parsed.is_empty());
    app.verify(&session);
    app.write("src/data.js", "export const attrs = {}");
    let added = session.update(["src/data.js"]).unwrap();
    assert!(added.rebuilt);
    assert_eq!(added.parsed, [Path::new("src/data.js")]);
    app.verify(&session);
    fs::remove_file(app.0.join("src/data.ts")).unwrap();
    assert!(session.update(["src/data.ts"]).unwrap().parsed.is_empty());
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
