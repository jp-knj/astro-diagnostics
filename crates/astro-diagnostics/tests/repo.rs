use std::path::{Path, PathBuf};

use astro_diagnostics::__test_support::{load_workspace, App, WorkspaceFileKind};

#[test]
fn load_workspace_discovers_a_single_app() {
    let fixture_root = fixture_root("single-app");
    let workspace = load_workspace(&fixture_root).expect("workspace should load");

    assert_eq!(workspace.root, fixture_root.canonicalize().unwrap());
    assert_eq!(workspace.apps.len(), 1);
    assert_eq!(workspace.file_count(), 3);

    let app = &workspace.apps[0];
    assert_eq!(app.relative_root, PathBuf::from("."));
    assert_eq!(app.file_count(), 3);

    let relative_paths = app
        .files
        .iter()
        .map(|file| unix_path(&file.relative_path))
        .collect::<Vec<_>>();

    assert_eq!(
        relative_paths,
        vec![
            "src/content/docs/getting-started.mdx",
            "src/pages/index.astro",
            "src/pages/reference.md",
        ]
    );

    let kinds = app.files.iter().map(|file| file.kind).collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![
            WorkspaceFileKind::Mdx,
            WorkspaceFileKind::Astro,
            WorkspaceFileKind::Markdown,
        ]
    );
}

#[test]
fn load_workspace_discovers_two_apps_in_a_monorepo() {
    let fixture_root = fixture_root("monorepo-two-apps");
    let workspace = load_workspace(&fixture_root).expect("workspace should load");

    assert_eq!(workspace.root, fixture_root.canonicalize().unwrap());
    assert_eq!(workspace.apps.len(), 2);
    assert_eq!(workspace.file_count(), 4);

    let app_roots = workspace
        .apps
        .iter()
        .map(|app| unix_path(&app.relative_root))
        .collect::<Vec<_>>();
    assert_eq!(app_roots, vec!["apps/docs", "apps/web"]);

    let file_counts = workspace
        .apps
        .iter()
        .map(App::file_count)
        .collect::<Vec<_>>();
    assert_eq!(file_counts, vec![2, 2]);

    let all_files = workspace
        .apps
        .iter()
        .flat_map(|app| app.files.iter())
        .map(|file| unix_path(&file.relative_path))
        .collect::<Vec<_>>();

    assert_eq!(
        all_files,
        vec![
            "apps/docs/src/content/guides/setup.mdx",
            "apps/docs/src/pages/index.astro",
            "apps/web/src/pages/index.astro",
            "apps/web/src/pages/install.md",
        ]
    );
}

fn fixture_root(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn unix_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
