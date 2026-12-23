//! Rule execution over typed workspace facts.
//!
//! [`context`] selects pages and rules for a check. Each rule in the
//! [`registry`] declares its dependency. In a session, [`incremental`]
//! uses that dependency to choose the pages to recheck and [`findings`]
//! keeps the results for all other pages.

mod context;
mod files;
mod findings;
mod incremental;
mod modules;
mod paths;
mod registry;
pub(crate) mod resolve;
mod routes;
mod rules;

pub(crate) use context::{build_context, AnalysisContext, RuleContext};
pub(crate) use files::AnalyzedFile;
pub use findings::SharedDiagnostic;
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

fn run_rules(
    context: &AnalysisContext<'_>,
    mut cache: Option<&mut DiagnosticCache>,
    r: &mut Recorder<'_>,
) -> (Option<incremental::Scopes>, Vec<Vec<Diagnostic>>) {
    r.phase("rules", |r| {
        let scopes = cache
            .as_mut()
            .and_then(|cache| cache.recheck_scopes(context));
        let mut results = vec![Vec::new(); context.plan.rules.len()];
        let check = |rule: &registry::Rule,
                     findings: &mut Vec<Diagnostic>,
                     timing: Option<&mut RuleTiming>| {
            let start = timing.as_ref().map(|_| Instant::now());
            let scope = scopes.as_ref().and_then(|s| s.pages_for(rule.dependency));
            let pages = scope.unwrap_or(&context.plan.files.pages);
            let reused = matches!(scope, Some([]));
            if !reused {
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
                    (rule.dependency != registry::Dependency::BuildOutput).then_some(pages.len());
            }
        };
        // A warm check with no affected source pages only needs the current
        // build output. Avoid waking a worker pool for skipped invocations.
        let skip_page_rules = scopes.as_ref().is_some_and(|scopes| {
            context.plan.rules.iter().all(|rule| {
                rule.dependency == registry::Dependency::BuildOutput
                    || matches!(scopes.pages_for(rule.dependency), Some([]))
            })
        });
        if let Some(phase) = &mut r.0 {
            phase.rules = context
                .plan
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
        }
        if skip_page_rules {
            for (i, (rule, findings)) in context.plan.rules.iter().zip(&mut results).enumerate() {
                check(
                    rule,
                    findings,
                    r.0.as_mut().map(|phase| &mut phase.rules[i]),
                );
            }
        } else {
            let jobs = context.plan.rules.par_iter().zip(&mut results);
            if let Some(phase) = &mut r.0 {
                jobs.zip(&mut phase.rules)
                    .for_each(|((rule, findings), t)| check(rule, findings, Some(t)));
            } else {
                jobs.for_each(|(rule, findings)| check(rule, findings, None));
            }
        }
        if let Some(phase) = &mut r.0 {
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
        }
        if let (Some(cache), Some(scope)) = (cache, &scopes) {
            cache.findings.retain(context, scope, r);
        }
        (scopes, results)
    })
}

pub(crate) fn run_session<T>(
    context: &AnalysisContext<'_>,
    cache: &mut DiagnosticCache,
    r: &mut Recorder<'_>,
    project: fn(&SharedDiagnostic) -> T,
) -> Vec<T> {
    let (scopes, results) = run_rules(context, Some(cache), r);
    cache
        .findings
        .update(context, scopes.as_ref(), results, r, project)
}

pub(crate) fn run(context: &AnalysisContext<'_>, r: &mut Recorder<'_>) -> Vec<Diagnostic> {
    let (_, results) = run_rules(context, None, r);
    let mut diagnostics: Vec<_> = results.into_iter().flatten().collect();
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
