//! Diagnostic diffing between two reports.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    CheckReport, Diagnostic, DiagnosticChange, DiagnosticChangeKind, DiagnosticFingerprint,
    DiffReport,
};

pub(crate) fn compare(base: &CheckReport, head: &CheckReport) -> DiffReport {
    let base_by_fingerprint = fingerprint_index(&base.diagnostics);
    let head_by_fingerprint = fingerprint_index(&head.diagnostics);
    let fingerprints = base_by_fingerprint
        .keys()
        .chain(head_by_fingerprint.keys())
        .copied()
        .collect::<BTreeSet<_>>();

    let mut changes = Vec::with_capacity(fingerprints.len());

    for fingerprint in fingerprints {
        match (
            base_by_fingerprint.get(fingerprint),
            head_by_fingerprint.get(fingerprint),
        ) {
            (None, Some(diagnostic)) => changes.push(DiagnosticChange {
                kind: DiagnosticChangeKind::New,
                diagnostic: (*diagnostic).clone(),
            }),
            (Some(diagnostic), None) => changes.push(DiagnosticChange {
                kind: DiagnosticChangeKind::Improved,
                diagnostic: (*diagnostic).clone(),
            }),
            (Some(base_diagnostic), Some(head_diagnostic)) => {
                let kind = match head_diagnostic.severity.cmp(&base_diagnostic.severity) {
                    std::cmp::Ordering::Greater => DiagnosticChangeKind::Worsened,
                    std::cmp::Ordering::Less => DiagnosticChangeKind::Improved,
                    std::cmp::Ordering::Equal => DiagnosticChangeKind::Unchanged,
                };
                let diagnostic = *head_diagnostic;

                changes.push(DiagnosticChange {
                    kind,
                    diagnostic: diagnostic.clone(),
                });
            }
            (None, None) => unreachable!("fingerprint set only contains known diagnostics"),
        }
    }

    changes.sort_by(compare_changes);
    DiffReport::new(base.workspace.clone(), head.workspace.clone(), changes)
}

fn fingerprint_index(diagnostics: &[Diagnostic]) -> BTreeMap<&DiagnosticFingerprint, &Diagnostic> {
    diagnostics
        .iter()
        .map(|diagnostic| (&diagnostic.fingerprint, diagnostic))
        .collect()
}

fn compare_changes(left: &DiagnosticChange, right: &DiagnosticChange) -> std::cmp::Ordering {
    change_kind_rank(left.kind)
        .cmp(&change_kind_rank(right.kind))
        .then_with(|| left.diagnostic.path.cmp(&right.diagnostic.path))
        .then_with(|| left.diagnostic.line.cmp(&right.diagnostic.line))
        .then_with(|| {
            left.diagnostic
                .rule
                .as_str()
                .cmp(right.diagnostic.rule.as_str())
        })
        .then_with(|| left.diagnostic.message.cmp(&right.diagnostic.message))
}

fn change_kind_rank(kind: DiagnosticChangeKind) -> u8 {
    match kind {
        DiagnosticChangeKind::New => 0,
        DiagnosticChangeKind::Worsened => 1,
        DiagnosticChangeKind::Unchanged => 2,
        DiagnosticChangeKind::Improved => 3,
    }
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU32, path::PathBuf};

    use super::*;
    use crate::{
        fingerprint::SpanHash, CheckReport, DiagnosticFingerprint, RuleId, Severity,
        WorkspaceSummary,
    };

    #[test]
    fn compare_classifies_diagnostic_changes() {
        let base = report(vec![
            diagnostic("kept", Severity::Warning),
            diagnostic("worse", Severity::Warning),
            diagnostic("better", Severity::Error),
            diagnostic("gone", Severity::Error),
        ]);
        let head = report(vec![
            diagnostic("kept", Severity::Warning),
            diagnostic("worse", Severity::Error),
            diagnostic("better", Severity::Warning),
            diagnostic("new", Severity::Error),
        ]);

        let report = compare(&base, &head);
        let observed = report
            .changes
            .iter()
            .map(|change| (change.kind, change.diagnostic.fingerprint.path.clone()))
            .collect::<Vec<_>>();

        assert_eq!(
            observed,
            vec![
                (DiagnosticChangeKind::New, PathBuf::from("src/new.mdx")),
                (
                    DiagnosticChangeKind::Worsened,
                    PathBuf::from("src/worse.mdx")
                ),
                (
                    DiagnosticChangeKind::Unchanged,
                    PathBuf::from("src/kept.mdx")
                ),
                (
                    DiagnosticChangeKind::Improved,
                    PathBuf::from("src/better.mdx")
                ),
                (
                    DiagnosticChangeKind::Improved,
                    PathBuf::from("src/gone.mdx")
                ),
            ]
        );
    }

    fn report(diagnostics: Vec<Diagnostic>) -> CheckReport {
        CheckReport::new(
            WorkspaceSummary {
                root: PathBuf::from("/tmp/workspace"),
                apps: Vec::new(),
                file_count: 0,
            },
            diagnostics,
        )
    }

    fn diagnostic(marker: &str, severity: Severity) -> Diagnostic {
        Diagnostic {
            rule: RuleId::new("test-rule"),
            severity,
            path: Some(PathBuf::from(format!("src/{marker}.mdx"))),
            line: NonZeroU32::new(1),
            message: format!("diagnostic {marker}"),
            help: None,
            fingerprint: DiagnosticFingerprint::new(
                RuleId::new("test-rule"),
                PathBuf::from(format!("src/{marker}.mdx")),
                SpanHash::new([0u8; 8]),
            ),
        }
    }
}
