//! Surfaces parser recovery warnings as user-facing diagnostics. The fact
//! extractors collect [`ParseWarning`]s (unclosed tags, malformed
//! frontmatter) so other rules can run on the recovered tree; this rule is
//! what makes that recovery visible instead of silently swallowed.

use std::num::NonZeroU32;

use crate::{
    analysis::{AnalysisContext, Rule, RuleKind},
    astro::ParseWarning,
    fingerprint::{DiagnosticFingerprint, SpanHash},
    Diagnostic, RuleId, Severity,
};

pub(crate) struct ParseRecoveryWarningRule;

pub(crate) static PARSE_RECOVERY_WARNING_RULE: ParseRecoveryWarningRule = ParseRecoveryWarningRule;

impl Rule for ParseRecoveryWarningRule {
    fn kind(&self) -> RuleKind {
        RuleKind::ParseRecoveryWarning
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            for warning in &entry.facts.parse_warnings {
                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    severity: Severity::Warning,
                    path: Some(entry.file.relative_path.clone()),
                    line: warning_line(warning),
                    message: warning.to_string(),
                    help: Some(
                        "Fix the malformed syntax; astro-diagnostics analyzes the recovered result, so \
                         other diagnostics in this file may be incomplete."
                            .into(),
                    ),
                    fingerprint: DiagnosticFingerprint::new(
                        RuleId::new(self.id()),
                        entry.file.relative_path.clone(),
                        SpanHash::from_blake3(stable_key(warning).as_bytes()),
                    ),
                });
            }
        }

        diagnostics
    }
}

fn warning_line(warning: &ParseWarning) -> Option<NonZeroU32> {
    match warning {
        ParseWarning::InvalidFrontmatterEntry { line, .. } => NonZeroU32::new(*line),
        _ => None,
    }
}

/// Fingerprint input that stays stable when unrelated lines shift: the
/// warning's kind plus its content, never its position.
fn stable_key(warning: &ParseWarning) -> String {
    match warning {
        ParseWarning::UnterminatedFrontmatter => "unterminated-frontmatter".to_owned(),
        ParseWarning::UnterminatedAstroFrontmatter => "unterminated-astro-frontmatter".to_owned(),
        ParseWarning::InvalidFrontmatterEntry { content, .. } => {
            format!("invalid-frontmatter-entry:{content}")
        }
        ParseWarning::UnclosedElement { name } => format!("unclosed-element:{name}"),
        ParseWarning::UnclosedRawTextElement { name } => {
            format!("unclosed-raw-text-element:{name}")
        }
        ParseWarning::StrayCloseTag { name } => format!("stray-close-tag:{name}"),
        // Deliberately excludes the OS/decoder error text: it varies across
        // platforms and would churn the fingerprint.
        ParseWarning::UnreadableSource { .. } => "unreadable-source".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_key_ignores_line_numbers() {
        let a = ParseWarning::InvalidFrontmatterEntry {
            line: 3,
            content: "bad: [".into(),
        };
        let b = ParseWarning::InvalidFrontmatterEntry {
            line: 40,
            content: "bad: [".into(),
        };
        assert_eq!(stable_key(&a), stable_key(&b));
    }

    #[test]
    fn stable_key_for_unreadable_source_ignores_error_text() {
        let a = ParseWarning::UnreadableSource {
            message: "invalid utf-8 sequence of 1 bytes from index 0".into(),
        };
        let b = ParseWarning::UnreadableSource {
            message: "permission denied".into(),
        };
        assert_eq!(stable_key(&a), stable_key(&b));
    }

    #[test]
    fn stable_key_distinguishes_warning_kinds_and_names() {
        let unclosed_div = ParseWarning::UnclosedElement { name: "div".into() };
        let unclosed_section = ParseWarning::UnclosedElement {
            name: "section".into(),
        };
        let stray_div = ParseWarning::StrayCloseTag { name: "div".into() };
        assert_ne!(stable_key(&unclosed_div), stable_key(&unclosed_section));
        assert_ne!(stable_key(&unclosed_div), stable_key(&stray_div));
    }
}
