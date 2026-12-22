//! Rule execution over typed workspace facts.
//!
//! [`files`] selects source files once for [`context`]. The [`registry`]
//! supplies the rules to run, with [`routes`], [`resolve`] and [`paths`]
//! handling route enumeration, import resolution and path utilities.

mod context;
mod files;
mod incremental;
mod modules;
mod paths;
mod registry;
pub(crate) mod resolve;
mod routes;
mod rules;

pub(crate) use context::{build_context, AnalysisContext, RuleContext};
pub(crate) use files::AnalyzedFile;
pub(crate) use incremental::DiagnosticCache;
pub(crate) use modules::ComponentIndex;
pub(crate) use paths::{contains_identifier_token, has_file_derived_route};
pub(crate) use registry::describe_rule;

use crate::{
    profile::{elapsed, Recorder, RuleTiming},
    Diagnostic,
};
use rayon::prelude::*;
use std::time::Instant;

pub(crate) fn run(
    context: &AnalysisContext<'_>,
    mut cache: Option<&mut DiagnosticCache>,
    r: &mut Recorder<'_>,
) -> Vec<Diagnostic> {
    let mut diagnostics: Vec<_> = r.phase("rules", |r| {
        let scopes = cache.as_mut().and_then(|cache| cache.prepare(context));
        let mut results = cache
            .as_mut()
            .map(|c| std::mem::take(&mut c.findings))
            .unwrap_or_default();
        results.resize_with(context.rules.len(), Vec::new);
        let check = |rule: &registry::Rule,
                     findings: &mut Vec<Diagnostic>,
                     timing: Option<&mut RuleTiming>| {
            let start = timing.as_ref().map(|_| Instant::now());
            let group = scopes.as_ref().and_then(|s| s.group(rule.dependency));
            let pages = group.map_or(context.files.pages.as_slice(), |g| &g.pages);
            let reused = group.is_some() && pages.is_empty();
            if !reused {
                if let Some(group) = group {
                    group.remove_stale(context, findings);
                } else {
                    findings.clear();
                }
                (rule.check)(
                    &RuleContext {
                        inner: context,
                        pages,
                    },
                    rule.id,
                    findings,
                );
            }
            if let (Some(t), Some(start)) = (timing, start) {
                t.wall_ns = elapsed(start);
                t.findings = findings.len();
                t.reused = reused;
                t.scoped_pages =
                    (rule.dependency != registry::Dependency::External).then_some(pages.len());
            }
        };
        let jobs = context.rules.par_iter().zip(&mut results);
        if let Some(phase) = &mut r.0 {
            phase.rules = context
                .rules
                .iter()
                .map(|rule| RuleTiming {
                    id: rule.id,
                    wall_ns: 0,
                    findings: 0,
                    scoped_pages: None,
                    reused: false,
                })
                .collect();
            jobs.zip(&mut phase.rules)
                .for_each(|((rule, results), t)| check(rule, results, Some(t)));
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
        } else {
            jobs.for_each(|(rule, results)| check(rule, results, None));
        }
        if let Some(cache) = cache {
            cache.findings = results;
            cache.findings.iter().flatten().cloned().collect()
        } else {
            results.into_iter().flatten().collect()
        }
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
