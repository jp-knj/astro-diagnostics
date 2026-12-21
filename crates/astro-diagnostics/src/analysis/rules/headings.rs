use std::num::NonZeroU32;

use crate::{analysis::AnalysisContext, astro::HeadingFact, span::Span, Diagnostic, Severity};

pub(crate) fn heading_level_skipped(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context.analyzed_files() {
        let Some((prev, curr, line)) = first_level_skip(&entry.facts.headings) else {
            continue;
        };

        diagnostics.push(entry.diagnostic(
            rule_id,
            Severity::Warning,
            line,
            Span::empty(0),
            format!("Heading level skips from h{prev} to h{curr}."),
            "Use consecutive heading levels so screen readers can follow the hierarchy.",
        ));
    }
}

fn first_level_skip(headings: &[HeadingFact]) -> Option<(u8, u8, Option<NonZeroU32>)> {
    headings.windows(2).find_map(|pair| {
        (pair[1].level > pair[0].level + 1).then_some((pair[0].level, pair[1].level, pair[1].line))
    })
}
