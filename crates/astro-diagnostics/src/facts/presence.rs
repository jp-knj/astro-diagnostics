//! The finite decision rules mirrored in proofs/Presence.lean.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownReason {
    Dynamic,
    Unresolved,
    Ambiguous,
    Cycle,
    MutatedOrEscaped,
    Syntax,
    Unreadable,
    Limit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Absent,
    Present,
    Unknown(UnknownReason),
}

impl Presence {
    pub(crate) fn known(present: bool) -> Self {
        if present {
            Self::Present
        } else {
            Self::Absent
        }
    }

    /// Union of possible property sources, including spreads or other callers.
    pub(crate) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Present, _) | (_, Self::Present) => Self::Present,
            (Self::Unknown(r), _) | (_, Self::Unknown(r)) => Self::Unknown(r),
            _ => Self::Absent,
        }
    }
    pub(crate) fn report_missing(self, complete: bool) -> bool {
        complete && self == Self::Absent
    }
    pub(crate) fn report_unused(self, callers: usize, resolved: bool) -> bool {
        self.report_missing(callers > 0 && resolved)
    }
}

pub(crate) fn unique_target(count: usize) -> bool {
    count == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt::Write;

    fn label(p: Presence) -> &'static str {
        match p {
            Presence::Absent => "absent",
            Presence::Present => "present",
            Presence::Unknown(_) => "unknown",
        }
    }

    fn decisions(left: UnknownReason, right: UnknownReason) -> String {
        let states = |reason| {
            [
                Presence::Absent,
                Presence::Present,
                Presence::Unknown(reason),
            ]
        };
        let mut table = String::new();
        for a in states(left) {
            for b in states(right) {
                writeln!(
                    table,
                    "merge {} {} {}",
                    label(a),
                    label(b),
                    label(a.merge(b))
                )
                .unwrap();
            }
            for ok in [false, true] {
                writeln!(table, "missing {} {ok} {}", label(a), a.report_missing(ok)).unwrap();
                for n in [0, 1] {
                    writeln!(
                        table,
                        "unused {} {n} {ok} {}",
                        label(a),
                        a.report_unused(n, ok)
                    )
                    .unwrap();
                }
            }
        }
        for n in [0, 1, 2] {
            writeln!(table, "unique {n} {}", unique_target(n)).unwrap();
        }
        table
    }

    #[test]
    fn matches_lean_decisions() {
        // The Lean model erases the reason, including when the two
        // operands are unknown for different reasons.
        let reasons = [
            UnknownReason::Dynamic,
            UnknownReason::Unresolved,
            UnknownReason::Ambiguous,
            UnknownReason::Cycle,
            UnknownReason::MutatedOrEscaped,
            UnknownReason::Syntax,
            UnknownReason::Unreadable,
            UnknownReason::Limit,
        ];
        for left in reasons {
            for right in reasons {
                assert_eq!(decisions(left, right), include_str!("decisions.txt"));
            }
        }
    }
}
