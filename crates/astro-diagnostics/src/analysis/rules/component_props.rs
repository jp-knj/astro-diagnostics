//! `unused-component-prop`: a whole-program prop-flow rule inspired by
//! svelte-shaker's L0. It reports `.astro` component props that are declared but
//! never passed by any call site in the workspace (dead props — removal
//! candidates). Detection only; nothing is rewritten.
//!
//! Sound-first: a finding is emitted only when the component's prop set is
//! enumerable, all of its call sites are enumerable, and none of them could be
//! hiding the prop. Any uncertainty bails the whole component.

use crate::{analysis::AnalysisContext, repo::WorkspaceFileKind, span::Span, Diagnostic, Severity};

pub(crate) fn unused_component_prop(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context.analyzed_files() {
        if entry.file.kind != WorkspaceFileKind::Astro {
            continue;
        }
        let decls = &entry.facts.prop_declarations;
        if decls.bail || decls.props.is_empty() {
            continue;
        }
        let Some(usage) = context
            .components()
            .passed_props(entry.app_root, &entry.file.relative_path)
        else {
            continue;
        };
        let file = context.facts.analysis.file(&entry.file.relative_path);
        for prop in &decls.props {
            if !usage.unused(&prop.name) {
                continue;
            }
            diagnostics.push(entry.diagnostic(
                rule_id,
                Severity::Warning,
                file.and_then(|f| f.line(prop.span.start)),
                Span::empty(0),
                format!(
                    "Prop `{}` is declared but never passed by any of its {} call site(s) (dead prop).",
                    prop.name, usage.call_sites
                ),
                "Remove the unused prop from the component, or pass it where intended.",
            ));
        }
    }
}
