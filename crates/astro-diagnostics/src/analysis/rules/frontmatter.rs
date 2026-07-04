use std::{collections::BTreeMap, num::NonZeroU32, path::Path};

use crate::{
    analysis::{is_content_markdown_file, AnalysisContext, Rule, RuleKind},
    fingerprint,
    span::Span,
    Diagnostic, Severity,
};

pub(crate) struct FrontmatterMissingTitleRule;
pub(crate) struct OversizedFrontmatterRule;
pub(crate) struct DuplicateFrontmatterTitleRule;

pub(crate) static FRONTMATTER_MISSING_TITLE_RULE: FrontmatterMissingTitleRule =
    FrontmatterMissingTitleRule;
pub(crate) static OVERSIZED_FRONTMATTER_RULE: OversizedFrontmatterRule = OversizedFrontmatterRule;
pub(crate) static DUPLICATE_FRONTMATTER_TITLE_RULE: DuplicateFrontmatterTitleRule =
    DuplicateFrontmatterTitleRule;

impl Rule for FrontmatterMissingTitleRule {
    fn kind(&self) -> RuleKind {
        RuleKind::FrontmatterMissingTitle
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            if !is_content_markdown_file(entry.file) {
                continue;
            }
            // Nothing was extracted from an unreadable file, so a missing
            // title proves nothing.
            if entry.facts.is_unreadable() {
                continue;
            }

            let has_title = entry
                .facts
                .frontmatter
                .get("title")
                .is_some_and(|value| !value.trim().is_empty());

            if has_title {
                continue;
            }

            diagnostics.push(Diagnostic {
                rule: self.id().into(),
                severity: Severity::Warning,
                path: Some(entry.file.relative_path.clone()),
                line: NonZeroU32::new(1),
                message: "Missing `title` in frontmatter.".into(),
                help: Some("Add `title: \"…\"` to the page frontmatter.".into()),
                fingerprint: fingerprint::compute(
                    self.id(),
                    &entry.file.relative_path,
                    entry.source,
                    Span::empty(0),
                ),
            });
        }

        diagnostics
    }
}

impl Rule for DuplicateFrontmatterTitleRule {
    fn kind(&self) -> RuleKind {
        RuleKind::DuplicateFrontmatterTitle
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        // Group by (parent directory, title) rather than title alone. Sibling
        // pages sharing a title are a genuine navigation/SEO collision, whereas
        // identical titles across different sections — and especially across
        // i18n locale trees (`docs/en/…` vs `docs/de/…`) — are expected and
        // must not be flagged.
        let mut by_dir_title: BTreeMap<(&Path, &str), Vec<_>> = BTreeMap::new();

        for entry in context.analyzed_files() {
            if !is_content_markdown_file(entry.file) {
                continue;
            }
            let Some(title) = entry.facts.frontmatter.get("title") else {
                continue;
            };
            let trimmed = title.trim();
            if trimmed.is_empty() {
                continue;
            }
            let dir = entry
                .file
                .relative_path
                .parent()
                .unwrap_or_else(|| Path::new(""));
            by_dir_title.entry((dir, trimmed)).or_default().push(entry);
        }

        let mut diagnostics = Vec::new();
        for ((_dir, title), entries) in by_dir_title {
            if entries.len() < 2 {
                continue;
            }
            let count = entries.len();
            for entry in entries {
                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    severity: Severity::Warning,
                    path: Some(entry.file.relative_path.clone()),
                    line: NonZeroU32::new(1),
                    message: format!("Title \"{title}\" is duplicated across {count} pages."),
                    help: Some("Give each page a unique `title` for SEO and navigation.".into()),
                    fingerprint: fingerprint::compute(
                        self.id(),
                        &entry.file.relative_path,
                        entry.source,
                        Span::empty(0),
                    ),
                });
            }
        }

        diagnostics
    }
}

impl Rule for OversizedFrontmatterRule {
    fn kind(&self) -> RuleKind {
        RuleKind::OversizedFrontmatter
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let max_lines = context.thresholds().frontmatter_max_lines;

        for entry in context.analyzed_files() {
            if !is_content_markdown_file(entry.file) {
                continue;
            }

            let count = entry.facts.frontmatter_non_empty_lines;
            if count <= max_lines {
                continue;
            }

            diagnostics.push(Diagnostic {
                rule: self.id().into(),
                severity: Severity::Warning,
                path: Some(entry.file.relative_path.clone()),
                line: NonZeroU32::new(1),
                message: format!(
                    "Frontmatter has {count} non-empty lines (threshold: {max_lines})."
                ),
                help: Some(
                    "Move long prose or repeated structured data out of frontmatter when possible."
                        .into(),
                ),
                fingerprint: fingerprint::compute(
                    self.id(),
                    &entry.file.relative_path,
                    entry.source,
                    Span::empty(0),
                ),
            });
        }

        diagnostics
    }
}
