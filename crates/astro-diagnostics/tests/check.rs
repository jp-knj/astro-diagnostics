use std::path::{Path, PathBuf};

use astro_diagnostics::{CheckOptions, CheckRequest, RuleFilter, RuleId, Severity};

#[test]
fn check_ignores_links_islands_and_images_inside_fenced_code_blocks() {
    let report = astro_diagnostics::check(&CheckRequest {
        root: fixture_root("code-fence-app"),
        options: options(RuleFilter::All),
    })
    .expect("workspace should check");

    // The only occurrence of ExampleIsland after the import is in a code
    // fence. It neither creates an island nor consumes the binding.
    assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
    let diagnostic = &report.diagnostics[0];
    assert_eq!(diagnostic.rule.as_str(), "unused-local-import");
    assert_eq!(diagnostic.line.unwrap().get(), 5);
    assert!(diagnostic.message.contains("ExampleIsland"));
}

#[test]
fn check_detects_islands_imported_via_multiline_imports() {
    let report = astro_diagnostics::check(&CheckRequest {
        root: fixture_root("multiline-import-app"),
        options: options(RuleFilter::Only(vec![RuleId::new(
            "island-without-client-directive",
        )])),
    })
    .expect("workspace should check");

    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].rule.as_str(),
        "island-without-client-directive"
    );
}

#[test]
fn image_missing_dimensions_flags_each_axis_independently() {
    let report = astro_diagnostics::check(&CheckRequest {
        root: fixture_root("img-dimensions-app"),
        options: options(RuleFilter::Only(vec![RuleId::new(
            "image-missing-dimensions",
        )])),
    })
    .expect("workspace should check");

    let mut diagnostics: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.rule.as_str() == "image-missing-dimensions")
        .collect();
    diagnostics.sort_by_key(|d| d.path.clone());

    assert_eq!(
        diagnostics.len(),
        3,
        "expected 3 diagnostics (missing-both, missing-height, missing-width); \
         good.astro must stay silent. got: {diagnostics:?}",
    );

    for d in &diagnostics {
        let path = d.path.as_ref().unwrap();
        assert!(
            !path.ends_with("good.astro"),
            "good.astro must not emit a diagnostic, got: {d:?}",
        );
        assert_eq!(d.severity, Severity::Warning);
    }

    let both = diagnostics
        .iter()
        .find(|d| d.path.as_ref().unwrap().ends_with("missing-both.astro"))
        .expect("missing-both diagnostic");
    assert!(both.message.contains("width and height"));

    let width_only = diagnostics
        .iter()
        .find(|d| d.path.as_ref().unwrap().ends_with("missing-width.astro"))
        .expect("missing-width diagnostic");
    assert!(width_only.message.contains("missing width"));
    assert!(
        !width_only.message.contains("width and height"),
        "missing-width.astro should not claim height is missing"
    );

    let height_only = diagnostics
        .iter()
        .find(|d| d.path.as_ref().unwrap().ends_with("missing-height.astro"))
        .expect("missing-height diagnostic");
    assert!(height_only.message.contains("missing height"));
}

#[test]
fn client_load_overuse_counts_only_client_load_and_respects_thresholds() {
    let report = astro_diagnostics::check(&CheckRequest {
        root: fixture_root("client-load-overuse-app"),
        options: options(RuleFilter::Only(vec![RuleId::new("client-load-overuse")])),
    })
    .expect("workspace should check");

    let mut diagnostics: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.rule.as_str() == "client-load-overuse")
        .collect();
    diagnostics.sort_by_key(|d| d.path.clone());

    assert_eq!(
        diagnostics.len(),
        2,
        "expected exactly 2 diagnostics (warn + error); mixed.astro (1 client:load) \
         and light.astro (3 client:load) should both stay silent. got: {diagnostics:?}",
    );

    let error = diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
        .expect("expected an error-severity diagnostic");
    assert!(
        error
            .path
            .as_ref()
            .is_some_and(|p| p.ends_with("error.astro")),
        "error diagnostic should belong to error.astro, got: {:?}",
        error.path
    );

    let warn = diagnostics
        .iter()
        .find(|d| d.severity == Severity::Warning)
        .expect("expected a warning-severity diagnostic");
    assert!(
        warn.path
            .as_ref()
            .is_some_and(|p| p.ends_with("warn.astro")),
        "warning diagnostic should belong to warn.astro, got: {:?}",
        warn.path
    );
}

#[test]
fn too_many_hydrated_islands_fires_at_warn_and_error_thresholds() {
    let report = astro_diagnostics::check(&CheckRequest {
        root: fixture_root("too-many-islands-app"),
        options: options(RuleFilter::Only(vec![RuleId::new(
            "too-many-hydrated-islands",
        )])),
    })
    .expect("workspace should check");

    let mut diagnostics: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.rule.as_str() == "too-many-hydrated-islands")
        .collect();
    diagnostics.sort_by_key(|d| d.path.clone());

    assert_eq!(
        diagnostics.len(),
        2,
        "expected exactly 2 diagnostics (warn + error), got: {diagnostics:?}",
    );

    let error = diagnostics
        .iter()
        .find(|d| d.severity == Severity::Error)
        .expect("expected an error-severity diagnostic");
    assert!(
        error
            .path
            .as_ref()
            .is_some_and(|p| p.ends_with("error.astro")),
        "error diagnostic should belong to error.astro, got: {:?}",
        error.path
    );

    let warn = diagnostics
        .iter()
        .find(|d| d.severity == Severity::Warning)
        .expect("expected a warning-severity diagnostic");
    assert!(
        warn.path
            .as_ref()
            .is_some_and(|p| p.ends_with("warn.astro")),
        "warning diagnostic should belong to warn.astro, got: {:?}",
        warn.path
    );
}

#[test]
fn broken_link_fragment_reports_missing_anchors_only() {
    let report = astro_diagnostics::check(&CheckRequest {
        root: fixture_root("anchors-app"),
        options: options(RuleFilter::Only(vec![RuleId::new("broken-link-fragment")])),
    })
    .expect("workspace should check");

    let messages: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect();

    // Resolved anchors (duplicate counters, {#custom-id}, inline-code heading,
    // explicit HTML id), a case-only mismatch, and a recovered-parse target
    // must all stay silent; only the two truly missing fragments fire.
    assert_eq!(
        report.diagnostics.len(),
        2,
        "expected exactly the two broken fragments, got: {messages:?}",
    );
    assert!(messages.iter().any(|m| m.contains("#missing-section")));
    assert!(messages.iter().any(|m| m.contains("#nowhere")));
    for diagnostic in &report.diagnostics {
        assert_eq!(diagnostic.rule.as_str(), "broken-link-fragment");
        assert_eq!(diagnostic.severity, Severity::Warning);
        assert!(
            diagnostic
                .path
                .as_ref()
                .is_some_and(|p| p.ends_with("index.md")),
            "diagnostics should belong to index.md, got: {:?}",
            diagnostic.path
        );
    }
}

fn fixture_root(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn options(rules: RuleFilter) -> CheckOptions {
    CheckOptions {
        rules,
        include: Vec::new(),
        exclude: Vec::new(),
        fail_on: Severity::Error,
        thresholds: astro_diagnostics::Thresholds::default(),
        overrides: Vec::new(),
    }
}
