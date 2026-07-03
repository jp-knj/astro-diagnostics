use std::{collections::BTreeSet, num::NonZeroU32};

use crate::{
    analysis::{AnalysisContext, Rule, RuleKind},
    astro::ClientDirective,
    fingerprint,
    span::Span,
    Diagnostic, Severity,
};

pub(crate) struct IslandWithoutClientDirectiveRule;
pub(crate) struct TooManyHydratedIslandsRule;
pub(crate) struct ClientLoadOveruseRule;

pub(crate) static ISLAND_WITHOUT_CLIENT_DIRECTIVE_RULE: IslandWithoutClientDirectiveRule =
    IslandWithoutClientDirectiveRule;
pub(crate) static TOO_MANY_HYDRATED_ISLANDS_RULE: TooManyHydratedIslandsRule =
    TooManyHydratedIslandsRule;
pub(crate) static CLIENT_LOAD_OVERUSE_RULE: ClientLoadOveruseRule = ClientLoadOveruseRule;

impl Rule for IslandWithoutClientDirectiveRule {
    fn kind(&self) -> RuleKind {
        RuleKind::IslandWithoutClientDirective
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            let imported_islands = entry
                .facts
                .imports
                .iter()
                .filter(|import| {
                    context.imported_component_is_interactive(
                        &entry.file.relative_path,
                        &import.source,
                    )
                })
                .flat_map(|import| import.local_names.iter().map(Box::as_ref))
                .collect::<BTreeSet<_>>();

            if imported_islands.is_empty() {
                continue;
            }

            for island in &entry.facts.islands {
                if island.client_directive.is_some() {
                    continue;
                }

                if !imported_islands.contains(island.component_name.as_ref()) {
                    continue;
                }

                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    severity: Severity::Error,
                    path: Some(entry.file.relative_path.clone()),
                    line: island.line,
                    message: format!(
                        "Imported island `{}` is used without a `client:*` directive.",
                        island.component_name
                    ),
                    help: Some(
                        "Add a `client:*` directive such as `client:load` or `client:visible`."
                            .into(),
                    ),
                    fingerprint: fingerprint::compute(
                        self.id(),
                        &entry.file.relative_path,
                        entry.source,
                        island.span,
                    ),
                });
            }
        }

        diagnostics
    }
}

impl Rule for TooManyHydratedIslandsRule {
    fn kind(&self) -> RuleKind {
        RuleKind::TooManyHydratedIslands
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let warn_above = context.thresholds().hydrated_islands_warning;
        let error_above = context.thresholds().hydrated_islands_error;

        for entry in context.analyzed_files() {
            let hydrated = entry
                .facts
                .islands
                .iter()
                .filter(|island| island.client_directive.is_some())
                .count();

            let (severity, threshold) = if hydrated > error_above {
                (Severity::Error, error_above)
            } else if hydrated > warn_above {
                (Severity::Warning, warn_above)
            } else {
                continue;
            };

            diagnostics.push(Diagnostic {
                rule: self.id().into(),
                severity,
                path: Some(entry.file.relative_path.clone()),
                line: NonZeroU32::new(1),
                message: format!(
                    "Page hydrates {hydrated} islands (threshold: {threshold}). Each \
                     `client:*` component ships its own JS bundle and runs on page load."
                ),
                help: Some(
                    "Reduce hydration by consolidating islands, switching \
                     non-critical ones to `client:idle` / `client:visible`, \
                     or extracting static parts to SSR-only Astro components."
                        .into(),
                ),
                fingerprint: fingerprint::compute(
                    self.id(),
                    &entry.file.relative_path,
                    entry.source,
                    Span::empty(0),
                ),
            });
        }

        diagnostics
    }
}

impl Rule for ClientLoadOveruseRule {
    fn kind(&self) -> RuleKind {
        RuleKind::ClientLoadOveruse
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        let warn_above = context.thresholds().client_load_warning;
        let error_above = context.thresholds().client_load_error;

        for entry in context.analyzed_files() {
            let count = entry
                .facts
                .islands
                .iter()
                .filter(|island| {
                    island
                        .client_directive
                        .as_ref()
                        .is_some_and(ClientDirective::is_load)
                })
                .count();

            let (severity, threshold) = if count > error_above {
                (Severity::Error, error_above)
            } else if count > warn_above {
                (Severity::Warning, warn_above)
            } else {
                continue;
            };

            diagnostics.push(Diagnostic {
                rule: self.id().into(),
                severity,
                path: Some(entry.file.relative_path.clone()),
                line: NonZeroU32::new(1),
                message: format!(
                    "Page uses `client:load` on {count} components (threshold: {threshold}). \
                     `client:load` hydrates immediately on page load and blocks the main thread."
                ),
                help: Some(
                    "Switch non-critical components to `client:idle` (defers until \
                     the browser is idle) or `client:visible` (defers until the \
                     component scrolls into view)."
                        .into(),
                ),
                fingerprint: fingerprint::compute(
                    self.id(),
                    &entry.file.relative_path,
                    entry.source,
                    Span::empty(0),
                ),
            });
        }

        diagnostics
    }
}
