//! Keep session findings in report order, including hidden findings. A change
//! to an ignore comment can reveal a finding without rerunning its rule.

use std::sync::{Arc, OnceLock};

use serde::{Serialize, Serializer};
use serde_json::value::{to_raw_value, RawValue};

use super::{compare_diagnostics, incremental::Scopes, AnalysisContext};
use crate::{facts::FileId, profile::Recorder, Diagnostic};

/// Immutable diagnostic shared by a session and any outstanding reports.
/// Clones share the same content even after the source is edited again.
#[derive(Clone, Debug)]
pub struct SharedDiagnostic(Arc<SharedData>);

#[derive(Debug)]
struct SharedData {
    diagnostic: Diagnostic,
    json: OnceLock<Box<RawValue>>,
}

impl SharedDiagnostic {
    fn new(diagnostic: Diagnostic) -> Self {
        Self(Arc::new(SharedData {
            diagnostic,
            json: OnceLock::new(),
        }))
    }

    /// Encode once for repeated compact JSON responses. This serializes all
    /// diagnostic fields, including positions and severity.
    pub fn compact_json(&self) -> Result<&RawValue, serde_json::Error> {
        let json = &self.0.json;
        if let Some(value) = json.get() {
            return Ok(value);
        }
        let value = to_raw_value(&self.0.diagnostic)?;
        Ok(json.get_or_init(|| value))
    }
}

impl std::ops::Deref for SharedDiagnostic {
    type Target = Diagnostic;
    fn deref(&self) -> &Diagnostic {
        &self.0.diagnostic
    }
}

impl std::borrow::Borrow<Diagnostic> for SharedDiagnostic {
    fn borrow(&self) -> &Diagnostic {
        self
    }
}

impl Serialize for SharedDiagnostic {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.diagnostic.serialize(serializer)
    }
}

struct Finding {
    /// Position in the rule selection, which can contain repeated IDs.
    slot: usize,
    file: Option<FileId>,
    suppressed: bool,
    diagnostic: SharedDiagnostic,
}

#[derive(Default)]
pub(super) struct Findings(Vec<Finding>);

impl Findings {
    /// Drop only results owned by an invocation that just ran again.
    /// Every page-scoped rule reports on its source, even for cross-file checks.
    pub(super) fn retain(
        &mut self,
        cx: &AnalysisContext<'_>,
        scopes: &Scopes,
        r: &mut Recorder<'_>,
    ) {
        self.0.retain(|finding| {
            let rule = cx.plan.rules[finding.slot];
            let Some(pages) = scopes.pages_for(rule.dependency) else {
                return false;
            };
            let keep = finding
                .file
                .is_some_and(|id| pages.binary_search(&id).is_err());
            if keep {
                if let Some(phase) = &mut r.0 {
                    phase.rules[finding.slot].findings += 1;
                }
            }
            keep
        });
        r.count("retained", self.0.len());
    }

    pub(super) fn update<T>(
        &mut self,
        cx: &AnalysisContext<'_>,
        scopes: Option<&Scopes>,
        results: Vec<Vec<Diagnostic>>,
        r: &mut Recorder<'_>,
        project: fn(&SharedDiagnostic) -> T,
    ) -> Vec<T> {
        let fresh = r.phase("suppress", |r| {
            let mut checked = 0;
            if let Some(scopes) = scopes.filter(|s| !s.local.is_empty()) {
                for finding in &mut self.0 {
                    if finding
                        .file
                        .is_some_and(|id| scopes.local.binary_search(&id).is_ok())
                    {
                        finding.suppressed = cx.is_suppressed(&finding.diagnostic);
                        checked += 1;
                    }
                }
            }
            let mut fresh = Vec::new();
            for (slot, diagnostics) in results.into_iter().enumerate() {
                for diagnostic in diagnostics {
                    fresh.push(Finding {
                        slot,
                        file: diagnostic
                            .path
                            .as_deref()
                            .and_then(|path| cx.facts.id(path)),
                        suppressed: cx.is_suppressed(&diagnostic),
                        diagnostic: SharedDiagnostic::new(diagnostic),
                    });
                }
            }
            r.count("checked", checked + fresh.len());
            if r.0.is_some() {
                r.count(
                    "suppressed",
                    self.0.iter().chain(&fresh).filter(|f| f.suppressed).count(),
                );
            }
            fresh
        });
        r.phase("sort", |r| {
            r.count("incoming", fresh.len());
            self.merge(fresh);
        });
        r.phase("collect", |_| {
            self.0
                .iter()
                .filter(|f| !f.suppressed)
                .map(|f| project(&f.diagnostic))
                .collect()
        })
    }

    fn merge(&mut self, mut fresh: Vec<Finding>) {
        if fresh.is_empty() {
            return;
        }
        let compare = |a: &Finding, b: &Finding| {
            compare_diagnostics(&a.diagnostic, &b.diagnostic).then_with(|| a.slot.cmp(&b.slot))
        };
        fresh.sort_by(compare);
        if self.0.is_empty() {
            self.0 = fresh;
            return;
        }
        // Most edits produce only a few new findings. Binary search skips
        // entire runs of unchanged paths without comparing their strings.
        let mut kept = std::mem::take(&mut self.0).into_iter();
        self.0.reserve(kept.len() + fresh.len());
        for item in fresh {
            let count = kept
                .as_slice()
                .partition_point(|old| compare(old, &item).is_le());
            self.0.extend(kept.by_ref().take(count));
            self.0.push(item);
        }
        self.0.extend(kept);
    }
}
