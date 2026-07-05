use std::{collections::BTreeMap, num::NonZeroU32, path::Path};

use crate::{
    analysis::{AnalysisContext, Rule, RuleKind},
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

        for entry in context.content_markdown_files() {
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

            diagnostics.push(entry.diagnostic(
                self.id(),
                Severity::Warning,
                NonZeroU32::new(1),
                Span::empty(0),
                "Missing `title` in frontmatter.",
                "Add `title: \"…\"` to the page frontmatter.",
            ));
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

        for entry in context.content_markdown_files() {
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
                diagnostics.push(entry.diagnostic(
                    self.id(),
                    Severity::Warning,
                    NonZeroU32::new(1),
                    Span::empty(0),
                    format!("Title \"{title}\" is duplicated across {count} pages."),
                    "Give each page a unique `title` for SEO and navigation.",
                ));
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

        for entry in context.content_markdown_files() {
            let count = entry.facts.frontmatter_non_empty_lines;
            if count <= max_lines {
                continue;
            }

            diagnostics.push(entry.diagnostic(
                self.id(),
                Severity::Warning,
                NonZeroU32::new(1),
                Span::empty(0),
                format!("Frontmatter has {count} non-empty lines (threshold: {max_lines})."),
                "Move long prose or repeated structured data out of frontmatter when possible.",
            ));
        }

        diagnostics
    }
}
