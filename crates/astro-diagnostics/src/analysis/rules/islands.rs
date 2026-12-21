use std::{collections::BTreeSet, num::NonZeroU32};

use crate::{analysis::AnalysisContext, astro::ClientDirective, span::Span, Diagnostic, Severity};

pub(crate) fn island_without_client_directive(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context.analyzed_files() {
        let imported_islands = entry
            .facts
            .imports
            .iter()
            .filter(|import| {
                context.imported_component_is_interactive(&entry.file.relative_path, &import.source)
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

            diagnostics.push(entry.diagnostic(
                rule_id,
                Severity::Error,
                island.line,
                island.span,
                format!(
                    "Imported island `{}` is used without a `client:*` directive.",
                    island.component_name
                ),
                "Add a `client:*` directive such as `client:load` or `client:visible`.",
            ));
        }
    }
}

pub(crate) fn too_many_hydrated_islands(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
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

        diagnostics.push(entry.diagnostic(
            rule_id,
            severity,
            NonZeroU32::new(1),
            Span::empty(0),
            format!(
                "Page hydrates {hydrated} islands (threshold: {threshold}). Each \
                 `client:*` component ships its own JS bundle and runs on page load."
            ),
            "Reduce hydration by consolidating islands, switching \
             non-critical ones to `client:idle` / `client:visible`, \
             or extracting static parts to SSR-only Astro components.",
        ));
    }
}

pub(crate) fn client_load_overuse(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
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

        diagnostics.push(entry.diagnostic(
            rule_id,
            severity,
            NonZeroU32::new(1),
            Span::empty(0),
            format!(
                "Page uses `client:load` on {count} components (threshold: {threshold}). \
                 `client:load` hydrates immediately on page load and blocks the main thread."
            ),
            "Switch non-critical components to `client:idle` (defers until \
             the browser is idle) or `client:visible` (defers until the \
             component scrolls into view).",
        ));
    }
}
