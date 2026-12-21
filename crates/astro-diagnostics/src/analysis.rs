//! Rule execution over typed workspace facts.
//!
//! [`files`] selects source files once for [`context`]. The [`registry`]
//! supplies the rules to run, with [`routes`], [`resolve`] and [`paths`]
//! handling route enumeration, import resolution and path utilities.

mod context;
mod files;
mod modules;
mod paths;
mod registry;
pub(crate) mod resolve;
mod routes;
mod rules;

pub(crate) use context::{build_context, AnalysisContext};
pub(crate) use files::AnalyzedFile;
pub(crate) use modules::ComponentIndex;
pub(crate) use paths::{contains_identifier_token, has_file_derived_route};
pub(crate) use registry::describe_rule;

use crate::{
    profile::{elapsed, Recorder, RuleTiming},
    Diagnostic,
};
use rayon::prelude::*;
use std::time::Instant;

pub(crate) fn run(context: &AnalysisContext<'_>, r: &mut Recorder<'_>) -> Vec<Diagnostic> {
    // Keep the same parallel rule execution and collection order in both modes.
    let check = |rule: &&registry::Rule| {
        let mut findings = Vec::new();
        (rule.check)(context, rule.id, &mut findings);
        findings
    };
    let mut diagnostics: Vec<_> = r.phase("rules", |r| {
        let Some(phase) = &mut r.0 else {
            return context.rules.par_iter().flat_map_iter(check).collect();
        };
        phase.rules = context
            .rules
            .iter()
            .map(|rule| RuleTiming {
                id: rule.id,
                wall_ns: 0,
                findings: 0,
            })
            .collect();
        let results = context
            .rules
            .par_iter()
            .zip(&mut phase.rules)
            .flat_map_iter(|(rule, t)| {
                let start = Instant::now();
                let findings = check(rule);
                t.wall_ns = elapsed(start);
                t.findings = findings.len();
                findings
            })
            .collect();
        phase.work_ns = Some(phase.rules.iter().map(|t| t.wall_ns).sum());
        if let Some(caches) = &context.caches {
            phase
                .caches
                .insert("components", caches.components.snapshot());
            phase.caches.insert("anchors", caches.anchors.snapshot());
            phase
                .caches
                .insert("unused_imports", caches.imports.snapshot());
        }
        results
    });

    // Suppression is a display-level filter: it must not affect what facts the
    // rules see (whole-program soundness), only what leaves the report.
    r.phase("suppress", |r| {
        let before = diagnostics.len();
        diagnostics.retain(|diagnostic| !context.is_suppressed(diagnostic));
        r.count("suppressed", before - diagnostics.len());
    });
    r.phase("sort", |_| diagnostics.sort_by(compare_diagnostics));
    diagnostics
}

fn compare_diagnostics(left: &Diagnostic, right: &Diagnostic) -> std::cmp::Ordering {
    left.path
        .cmp(&right.path)
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.rule.as_str().cmp(right.rule.as_str()))
        .then_with(|| left.message.cmp(&right.message))
}
