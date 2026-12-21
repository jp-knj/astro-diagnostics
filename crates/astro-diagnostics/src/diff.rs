//! Diagnostic diffing between two reports.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

use crate::{
    CheckReport, Diagnostic, DiagnosticChange, DiagnosticChangeKind, DiagnosticFingerprint,
    DiffReport,
};

pub(crate) fn compare(base: &CheckReport, head: &CheckReport) -> DiffReport {
    let base_by_fingerprint = fingerprint_index(&base.diagnostics);
    let head_by_fingerprint = fingerprint_index(&head.diagnostics);
    let occurrences = base_by_fingerprint
        .keys()
        .chain(head_by_fingerprint.keys())
        .copied()
        .collect::<BTreeSet<_>>();

    let mut changes = Vec::with_capacity(occurrences.len());

    for occurrence in occurrences {
        match (
            base_by_fingerprint.get(&occurrence),
            head_by_fingerprint.get(&occurrence),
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

fn fingerprint_index(
    diagnostics: &[Diagnostic],
) -> BTreeMap<(&DiagnosticFingerprint, usize), &Diagnostic> {
    // Identical source spans can recur in one file. Pair the most severe
    // occurrences first, preserving source order for ties. The ordinal is
    // local to this comparison and never changes the saved fingerprint.
    let mut ordered: Vec<_> = diagnostics.iter().collect();
    ordered.sort_by_key(|diagnostic| Reverse(diagnostic.severity));
    let mut counts = BTreeMap::new();
    let mut index = BTreeMap::new();
    for diagnostic in ordered {
        let ordinal = counts.entry(&diagnostic.fingerprint).or_insert(0);
        index.insert((&diagnostic.fingerprint, *ordinal), diagnostic);
        *ordinal += 1;
    }
    index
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

    #[test]
    fn repeated_spans_keep_each_added_and_removed_occurrence() {
        let first = diagnostic("repeated", Severity::Warning);
        let mut second = first.clone();
        second.line = NonZeroU32::new(7);
        let single = report(vec![first.clone()]);
        let double = report(vec![first, second]);

        let added = compare(&single, &double);
        assert_eq!(added.changes.len(), 2);
        assert_eq!(added.changes[0].kind, DiagnosticChangeKind::New);
        assert_eq!(added.changes[0].diagnostic.line, NonZeroU32::new(7));
        assert_eq!(added.changes[1].kind, DiagnosticChangeKind::Unchanged);

        let removed = compare(&double, &single);
        assert_eq!(removed.changes.len(), 2);
        assert_eq!(removed.changes[0].kind, DiagnosticChangeKind::Unchanged);
        assert_eq!(removed.changes[1].kind, DiagnosticChangeKind::Improved);
        assert_eq!(removed.changes[1].diagnostic.line, NonZeroU32::new(7));
    }

    #[test]
    fn repeated_spans_match_by_severity_even_when_reordered() {
        let warning = diagnostic("repeated", Severity::Warning);
        let error = diagnostic("repeated", Severity::Error);
        let base = report(vec![warning.clone(), error.clone()]);
        let reordered = report(vec![error.clone(), warning]);
        let unchanged = compare(&base, &reordered);
        assert_eq!(unchanged.changes.len(), 2);
        assert!(unchanged
            .changes
            .iter()
            .all(|change| change.kind == DiagnosticChangeKind::Unchanged));

        let worse = compare(&base, &report(vec![error.clone(), error]));
        assert_eq!(worse.changes.len(), 2);
        assert_eq!(worse.changes[0].kind, DiagnosticChangeKind::Worsened);
        assert_eq!(worse.changes[1].kind, DiagnosticChangeKind::Unchanged);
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
