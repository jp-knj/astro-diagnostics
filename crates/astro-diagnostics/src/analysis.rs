//! Rule execution over typed workspace facts.
//!
//! Responsibilities are split by submodule: [`registry`] owns the rule set,
//! [`context`] owns file selection and diagnostic assembly, [`routes`] owns
//! route enumeration, [`resolve`] owns import/link resolution, and [`paths`]
//! owns shared path utilities. This file only orchestrates a run.

mod context;
mod paths;
mod registry;
mod resolve;
mod routes;
mod rules;

pub(crate) use context::{build_context, AnalysisContext, AnalyzedFile};
pub(crate) use paths::{contains_identifier_token, has_file_derived_route};
pub(crate) use registry::{describe_rule, Rule, RuleKind};

use crate::{Diagnostic, Error};

pub(crate) fn run(context: &AnalysisContext<'_>) -> Result<Vec<Diagnostic>, Error> {
    let rules = registry::selected_rules(context.rule_filter)?;
    let mut diagnostics = Vec::new();

    for rule in rules {
        diagnostics.extend(rule.run(context));
    }

    // Suppression is a display-level filter: it must not affect what facts the
    // rules see (whole-program soundness), only what leaves the report.
    diagnostics.retain(|diagnostic| !context.is_suppressed(diagnostic));

    diagnostics.sort_by(compare_diagnostics);
    Ok(diagnostics)
}

fn compare_diagnostics(left: &Diagnostic, right: &Diagnostic) -> std::cmp::Ordering {
    left.path
        .cmp(&right.path)
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.rule.as_str().cmp(right.rule.as_str()))
        .then_with(|| left.message.cmp(&right.message))
}
