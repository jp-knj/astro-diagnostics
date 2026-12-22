use std::num::NonZeroU32;

use crate::{analysis::RuleContext, span::Span, Diagnostic, Severity};

pub(crate) fn heading_level_skipped(
    context: &RuleContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context.analyzed_files() {
        let Some((prev, curr, line)) = first_level_skip(entry.facts.headings()) else {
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

fn first_level_skip(
    mut headings: impl Iterator<Item = (u8, Option<NonZeroU32>)>,
) -> Option<(u8, u8, Option<NonZeroU32>)> {
    let (mut previous, _) = headings.next()?;
    for (level, line) in headings {
        if level > previous + 1 {
            return Some((previous, level, line));
        }
        previous = level;
    }
    None
}
