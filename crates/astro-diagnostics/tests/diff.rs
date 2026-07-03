use std::path::{Path, PathBuf};

use astro_diagnostics::{CheckOptions, DiagnosticChangeKind, DiffRequest, RuleFilter, Severity};

/// blake3 of empty string, first 16 hex chars — shared by all absent-thing diagnostics.
const EMPTY_SPAN_HASH: &str = "af1349b9f5f9a1a6";

#[test]
fn diff_compares_workspace_reports() {
    let report = astro_diagnostics::diff(&DiffRequest {
        base: fixture_root("single-app"),
        head: fixture_root("facts-app"),
        options: options(),
    })
    .expect("diff should succeed");

    let observed = report
        .changes
        .iter()
        .map(|change| (change.kind, change.diagnostic.fingerprint.to_string()))
        .collect::<Vec<_>>();

    assert_eq!(
        observed,
        vec![
            (
                DiagnosticChangeKind::New,
                // blake3 of the warning's stable key (kind + content, no position).
                "parse-warning::src/content/docs/broken-frontmatter.mdx::a478bc5975437733"
                    .to_owned(),
            ),
            (
                DiagnosticChangeKind::New,
                format!(
                    "frontmatter-missing-title::src/content/docs/broken-frontmatter.mdx::{EMPTY_SPAN_HASH}"
                ),
            ),
            (
                DiagnosticChangeKind::New,
                format!(
                    "heading-level-skipped::src/content/docs/getting-started.mdx::{EMPTY_SPAN_HASH}"
                ),
            ),
            (
                DiagnosticChangeKind::Improved,
                format!(
                    "frontmatter-missing-title::src/content/docs/getting-started.mdx::{EMPTY_SPAN_HASH}"
                ),
            ),
        ]
    );
}

fn fixture_root(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

fn options() -> CheckOptions {
    CheckOptions {
        rules: RuleFilter::All,
        include: Vec::new(),
        exclude: Vec::new(),
        fail_on: Severity::Error,
        thresholds: astro_diagnostics::Thresholds::default(),
        overrides: Vec::new(),
    }
}
