use std::num::NonZeroU32;

use crate::{
    analysis::{AnalysisContext, Rule, RuleKind},
    astro::HeadingFact,
    span::Span,
    Diagnostic, Severity,
};

pub(crate) struct HeadingLevelSkippedRule;

pub(crate) static HEADING_LEVEL_SKIPPED_RULE: HeadingLevelSkippedRule = HeadingLevelSkippedRule;

impl Rule for HeadingLevelSkippedRule {
    fn kind(&self) -> RuleKind {
        RuleKind::HeadingLevelSkipped
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            let Some((prev, curr, line)) = first_level_skip(&entry.facts.headings) else {
                continue;
            };

            diagnostics.push(entry.diagnostic(
                self.id(),
                Severity::Warning,
                line,
                Span::empty(0),
                format!("Heading level skips from h{prev} to h{curr}."),
                "Use consecutive heading levels so screen readers can follow the hierarchy.",
            ));
        }

        diagnostics
    }
}

fn first_level_skip(headings: &[HeadingFact]) -> Option<(u8, u8, Option<NonZeroU32>)> {
    headings.windows(2).find_map(|pair| {
        (pair[1].level > pair[0].level + 1).then_some((pair[0].level, pair[1].level, pair[1].line))
    })
}
