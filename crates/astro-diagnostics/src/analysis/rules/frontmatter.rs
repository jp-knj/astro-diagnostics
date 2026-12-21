use std::{collections::BTreeMap, num::NonZeroU32, path::Path};

use crate::{analysis::AnalysisContext, span::Span, Diagnostic, Severity};

pub(crate) fn frontmatter_missing_title(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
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
            rule_id,
            Severity::Warning,
            NonZeroU32::new(1),
            Span::empty(0),
            "Missing `title` in frontmatter.",
            "Add `title: \"…\"` to the page frontmatter.",
        ));
    }
}

pub(crate) fn duplicate_frontmatter_title(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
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

    for ((_dir, title), entries) in by_dir_title {
        if entries.len() < 2 {
            continue;
        }
        let count = entries.len();
        for entry in entries {
            diagnostics.push(entry.diagnostic(
                rule_id,
                Severity::Warning,
                NonZeroU32::new(1),
                Span::empty(0),
                format!("Title \"{title}\" is duplicated across {count} pages."),
                "Give each page a unique `title` for SEO and navigation.",
            ));
        }
    }
}

pub(crate) fn oversized_frontmatter(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let max_lines = context.thresholds().frontmatter_max_lines;

    for entry in context.content_markdown_files() {
        let count = entry.facts.frontmatter_non_empty_lines;
        if count <= max_lines {
            continue;
        }

        diagnostics.push(entry.diagnostic(
            rule_id,
            Severity::Warning,
            NonZeroU32::new(1),
            Span::empty(0),
            format!("Frontmatter has {count} non-empty lines (threshold: {max_lines})."),
            "Move long prose or repeated structured data out of frontmatter when possible.",
        ));
    }
}
