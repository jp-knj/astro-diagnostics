//! `unused-component-prop`: a whole-program prop-flow rule inspired by
//! svelte-shaker's L0. It reports `.astro` component props that are declared but
//! never passed by any call site in the workspace (dead props — removal
//! candidates). Detection only; nothing is rewritten.
//!
//! Sound-first: a finding is emitted only when the component's prop set is
//! enumerable, all of its call sites are enumerable, and none of them could be
//! hiding the prop. Any uncertainty bails the whole component.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use crate::{
    analysis::{AnalysisContext, Rule, RuleKind},
    astro::tree,
    fingerprint,
    repo::WorkspaceFileKind,
    span::Span,
    Diagnostic, Severity,
};

pub(crate) struct UnusedComponentPropRule;

pub(crate) static UNUSED_COMPONENT_PROP_RULE: UnusedComponentPropRule = UnusedComponentPropRule;

/// What every call site passed to one component file, aggregated across the app.
#[derive(Default)]
struct PassedProps {
    names: BTreeSet<Box<str>>,
    call_sites: usize,
    /// A spread (`{...x}`) at any call site hides which props flow in.
    bail: bool,
}

impl Rule for UnusedComponentPropRule {
    fn kind(&self) -> RuleKind {
        RuleKind::UnusedComponentProp
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let Collected {
            passed,
            unresolved_basenames,
        } = collect_passed_props(context);

        let mut diagnostics = Vec::new();
        // Reporting honors --include/--exclude; collection above did not.
        for entry in context.analyzed_files() {
            if entry.file.kind != WorkspaceFileKind::Astro {
                continue;
            }
            let decls = &entry.facts.prop_declarations;
            if decls.bail || decls.props.is_empty() {
                continue;
            }
            // Sound-first: if a same-named component is imported through an
            // unresolvable specifier (an alias/bare import we don't follow in
            // v1), call sites may be hidden — skip to avoid false positives.
            if file_stem(&entry.file.relative_path)
                .is_some_and(|stem| unresolved_basenames.contains(stem))
            {
                continue;
            }
            let Some(usage) = passed.get(&entry.file.relative_path) else {
                continue; // no enumerable call site → no evidence, skip
            };
            if usage.bail || usage.call_sites == 0 {
                continue;
            }

            for prop in &decls.props {
                if usage.names.contains(&prop.name) {
                    continue;
                }
                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    severity: Severity::Warning,
                    path: Some(entry.file.relative_path.clone()),
                    line: prop.line,
                    message: format!(
                        "Prop `{}` is declared but never passed by any of its {} call site(s) (dead prop).",
                        prop.name, usage.call_sites
                    ),
                    help: Some(
                        "Remove the unused prop from the component, or pass it where intended."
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
        }

        diagnostics
    }
}

struct Collected {
    passed: BTreeMap<PathBuf, PassedProps>,
    /// Basenames of project-local component imports we couldn't resolve (alias /
    /// bare specifiers). Used to bail same-named components whose call sites may
    /// be hidden.
    unresolved_basenames: BTreeSet<String>,
}

/// One pass over the whole workspace: for each component file, what props were
/// passed to it and from how many call sites.
fn collect_passed_props(context: &AnalysisContext<'_>) -> Collected {
    let mut passed: BTreeMap<PathBuf, PassedProps> = BTreeMap::new();
    let mut unresolved_basenames: BTreeSet<String> = BTreeSet::new();

    for entry in context.all_files() {
        // Map each imported local name to the component file it resolves to.
        let mut local_to_file: BTreeMap<&str, PathBuf> = BTreeMap::new();
        for import in &entry.facts.imports {
            match context.resolve_local_component(&entry.file.relative_path, &import.source) {
                Some(target) => {
                    for name in &import.local_names {
                        local_to_file.insert(name.as_ref(), target.clone());
                    }
                }
                None if context.is_local_import(&import.source) => {
                    if let Some(stem) = specifier_stem(&import.source) {
                        unresolved_basenames.insert(stem.to_owned());
                    }
                }
                None => {}
            }
        }
        if !local_to_file.is_empty() {
            walk_usages(&entry.facts.tree, &local_to_file, &mut passed);
        }
    }

    Collected {
        passed,
        unresolved_basenames,
    }
}

fn file_stem(path: &std::path::Path) -> Option<&str> {
    path.file_stem().and_then(|s| s.to_str())
}

/// The final path segment of an import specifier, without extension
/// (`~/components/Card.astro` → `Card`).
fn specifier_stem(source: &str) -> Option<&str> {
    let last = source.rsplit('/').next()?;
    let stem = last.split('.').next().unwrap_or(last);
    (!stem.is_empty()).then_some(stem)
}

fn walk_usages(
    nodes: &[tree::Node],
    local_to_file: &BTreeMap<&str, PathBuf>,
    passed: &mut BTreeMap<PathBuf, PassedProps>,
) {
    for node in nodes {
        let tree::Node::Element(element) = node else {
            continue;
        };

        if matches!(element.kind, tree::TagKind::ComponentCandidate) {
            if let Some(target) = local_to_file.get(element.name.as_ref()) {
                let usage = passed.entry(target.clone()).or_default();
                usage.call_sites += 1;
                for attr in &element.attributes {
                    match attr {
                        tree::AttributeOrSpread::Attribute(attribute) => {
                            usage.names.insert(attribute.name.clone());
                        }
                        tree::AttributeOrSpread::Shorthand(slot) => {
                            // `<Comp {title} />` passes prop `title`.
                            usage.names.insert(slot.raw.trim().into());
                        }
                        tree::AttributeOrSpread::Spread(_) => {
                            usage.bail = true;
                        }
                    }
                }
            }
        }

        walk_usages(&element.children, local_to_file, passed);
    }
}
