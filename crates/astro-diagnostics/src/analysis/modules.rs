//! Collect evidence by resolved declaration, including excluded callers.
use super::AnalysisContext;
use crate::{
    astro::tree::{AttributeOrSpread, Node},
    facts::{Presence, Resolution, UnknownReason, WorkspaceAnalysis},
    Span,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct ComponentIndex {
    passed: BTreeMap<PathBuf, PassedProps>,
    unknown: BTreeMap<PathBuf, BTreeSet<String>>,
    interactive: BTreeMap<PathBuf, BTreeSet<Span>>,
}

#[derive(Default)]
pub(super) struct PassedProps {
    names: BTreeSet<String>,
    pub call_sites: usize,
    uncertain: Option<UnknownReason>,
}
impl PassedProps {
    pub(super) fn unused(&self, name: &str) -> bool {
        Presence::known(self.names.contains(name))
            .merge(self.uncertain.map_or(Presence::Absent, Presence::Unknown))
            .report_unused(self.call_sites, true)
    }
}

impl ComponentIndex {
    pub(super) fn build(context: &AnalysisContext<'_>) -> Self {
        let mut index = Self::default();
        if !context.rules.iter().any(|r| {
            matches!(
                r.id,
                "unused-component-prop" | "island-without-client-directive"
            )
        }) {
            return index;
        }
        let ws = &context.facts.analysis;
        for app in &context.workspace.apps {
            for file in &app.files {
                let path = &file.relative_path;
                let Some(f) = ws.file(path) else { continue };
                let complete = f.server_complete();
                for import in &f.module.imports {
                    if !context.is_local_import(path, &import.source) {
                        continue;
                    }
                    for b in import
                        .bindings
                        .iter()
                        .filter(|b| !b.type_only && b.exported != "*")
                    {
                        match ws.resolve(path, b.span) {
                            Ok(target) if b.escapes || !complete => {
                                let reason = if complete {
                                    UnknownReason::Dynamic
                                } else {
                                    UnknownReason::Syntax
                                };
                                let usage = index
                                    .passed
                                    .entry(target.definition.path.clone())
                                    .or_default();
                                usage.uncertain = Some(reason);
                            }
                            Ok(_) => {}
                            Err(_) => index.unresolved(
                                &app.relative_root,
                                &import.source,
                                &b.name,
                                &b.exported,
                            ),
                        }
                    }
                }
                for el in &f.elements {
                    if let Ok(target) = ws.resolve(path, el.name_span) {
                        if !complete {
                            index
                                .passed
                                .entry(target.definition.path.clone())
                                .or_default()
                                .uncertain = Some(UnknownReason::Syntax);
                            continue;
                        }
                        index.record(
                            ws,
                            path,
                            target,
                            el.opening,
                            el.properties().keys().cloned(),
                            el.uncertainty,
                        );
                    }
                }
            }
        }
        for entry in context.all_files().filter(|e| !e.facts.tree.is_empty()) {
            let path = &entry.file.relative_path;
            let mut targets = BTreeMap::new();
            for import in &entry.facts.imports {
                if !context.is_local_import(path, &import.source) {
                    continue;
                }
                for local in &import.local_names {
                    if let Some(target) = ws.mdx_import(path, &import.source) {
                        targets.insert(local.as_ref(), target);
                    } else {
                        index.unresolved(entry.app_root, &import.source, local, "default");
                    }
                }
            }
            index.record_mdx(ws, path, &entry.facts.tree, &targets);
        }
        index
    }

    fn unresolved(&mut self, app: &Path, source: &str, local: &str, exported: &str) {
        let names = self.unknown.entry(app.into()).or_default();
        if let Some(stem) = Path::new(source).file_stem().and_then(|s| s.to_str()) {
            names.insert(stem.into());
        }
        names.insert(local.to_owned());
        names.insert(exported.to_owned());
    }

    fn record(
        &mut self,
        ws: &WorkspaceAnalysis,
        from: &Path,
        target: &Resolution,
        span: Span,
        names: impl Iterator<Item = String>,
        uncertain: Option<UnknownReason>,
    ) {
        let definition = &target.definition;
        let Some(file) = ws.file(&definition.path) else {
            return;
        };
        if file.astro.is_some() && definition.span == Span::empty(0) {
            let usage = self.passed.entry(definition.path.clone()).or_default();
            usage.call_sites += 1;
            usage.names.extend(names);
            usage.uncertain = usage.uncertain.or(uncertain);
        } else if file
            .component
            .interactions
            .iter()
            .any(|i| i.declaration == definition.span)
        {
            self.interactive
                .entry(from.into())
                .or_default()
                .insert(span);
        }
    }
    fn record_mdx(
        &mut self,
        ws: &WorkspaceAnalysis,
        from: &Path,
        nodes: &[Node],
        targets: &BTreeMap<&str, &Resolution>,
    ) {
        for node in nodes {
            let Node::Element(el) = node else { continue };
            if let Some(target) = targets.get(el.name.as_ref()) {
                let mut names = vec![];
                let mut uncertain = None;
                for attr in &el.attributes {
                    match attr {
                        AttributeOrSpread::Attribute(a) => names.push(a.name.to_string()),
                        AttributeOrSpread::Shorthand(s) => names.push(s.raw.trim().into()),
                        AttributeOrSpread::Spread(_) => uncertain = Some(UnknownReason::Dynamic),
                    }
                }
                self.record(
                    ws,
                    from,
                    target,
                    el.open_tag_span,
                    names.into_iter(),
                    uncertain,
                );
            }
            self.record_mdx(ws, from, &el.children, targets);
        }
    }
    pub(super) fn passed_props(&self, app: &Path, path: &Path) -> Option<&PassedProps> {
        let stem = path.file_stem()?.to_str()?;
        if self
            .unknown
            .get(app)
            .is_some_and(|names| names.contains(stem))
        {
            return None;
        }
        self.passed.get(path)
    }
    pub(super) fn interactive(&self, path: &Path, span: Span) -> bool {
        self.interactive
            .get(path)
            .is_some_and(|sites| sites.contains(&span))
    }
}
