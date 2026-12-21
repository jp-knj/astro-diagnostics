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

use crate::Diagnostic;
use rayon::prelude::*;

pub(crate) fn run(context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
    // Workers share immutable facts and collect results in registry order.
    let mut diagnostics: Vec<_> = context
        .rules
        .par_iter()
        .flat_map_iter(|rule| {
            let mut findings = Vec::new();
            (rule.check)(context, rule.id, &mut findings);
            findings
        })
        .collect();

    // Suppression is a display-level filter: it must not affect what facts the
    // rules see (whole-program soundness), only what leaves the report.
    diagnostics.retain(|diagnostic| !context.is_suppressed(diagnostic));

    diagnostics.sort_by(compare_diagnostics);
    diagnostics
}

fn compare_diagnostics(left: &Diagnostic, right: &Diagnostic) -> std::cmp::Ordering {
    left.path
        .cmp(&right.path)
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.rule.as_str().cmp(right.rule.as_str()))
        .then_with(|| left.message.cmp(&right.message))
}
