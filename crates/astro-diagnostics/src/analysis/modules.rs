//! Collect evidence by resolved declaration, including excluded callers.
use crate::{
    astro::FactsStore,
    facts::{FileId, Presence, Resolution, UnknownReason, WorkspaceAnalysis},
    repo::{Workspace, WorkspaceFileKind},
    Span,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ComponentIndex {
    passed: BTreeMap<FileId, PassedProps>,
    unknown: BTreeMap<PathBuf, BTreeSet<String>>,
    interactive: BTreeMap<FileId, BTreeSet<Span>>,
}

#[derive(Debug, Default, PartialEq, Eq)]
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
    // All inputs are independent of reporting filters and rule selection.
    // Sessions also use this for just the edited files to compare their
    // contributions before and after an edit.
    pub(crate) fn collect(
        facts: &FactsStore,
        workspace: &Workspace,
        ids: impl Iterator<Item = FileId>,
    ) -> Self {
        let mut index = Self::default();
        let ws = &facts.analysis;
        for id in ids {
            let (a, i) = facts.records[id.0].position;
            let app_root = &workspace.apps[a].relative_root;
            let file = &workspace.apps[a].files[i];
            let path = &file.relative_path;
            if file.kind == WorkspaceFileKind::Mdx {
                let Some(page) = facts.markdown(id).filter(|p| !p.imports.is_empty()) else {
                    continue;
                };
                let mut targets = BTreeMap::new();
                for import in &page.imports {
                    let Some(target) = ws.mdx_import(id, &import.source) else {
                        continue;
                    };
                    for local in &import.local_names {
                        if let Ok(target) = target {
                            targets.insert(local.as_ref(), target);
                        } else {
                            index.unresolved(app_root, &import.source, local, "default");
                        }
                    }
                }
                for call in &page.mdx_calls {
                    if let Some(target) = targets.get(call.name.as_ref()) {
                        index.record(
                            ws,
                            id,
                            target,
                            call.opening,
                            call.props.iter().map(ToString::to_string),
                            call.spread.then_some(UnknownReason::Dynamic),
                        );
                    }
                }
                continue;
            }
            let Some(f) = ws.files.get(id.0) else {
                continue;
            };
            let complete = f.server_complete();
            for import in &f.module.imports {
                if !ws.is_local_import(path, &import.source) {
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
                                .entry(
                                    ws.index
                                        .id(&target.definition.path)
                                        .expect("resolved target"),
                                )
                                .or_default();
                            usage.uncertain = Some(reason);
                        }
                        Ok(_) => {}
                        Err(_) => index.unresolved(app_root, &import.source, &b.name, &b.exported),
                    }
                }
            }
            for el in &f.elements {
                if let Ok(target) = ws.resolve(path, el.name_span) {
                    if !complete {
                        index
                            .passed
                            .entry(
                                ws.index
                                    .id(&target.definition.path)
                                    .expect("resolved target"),
                            )
                            .or_default()
                            .uncertain = Some(UnknownReason::Syntax);
                        continue;
                    }
                    index.record(
                        ws,
                        id,
                        target,
                        el.opening,
                        el.properties().keys().cloned(),
                        el.uncertainty,
                    );
                }
            }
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
        from: FileId,
        target: &Resolution,
        span: Span,
        names: impl Iterator<Item = String>,
        uncertain: Option<UnknownReason>,
    ) {
        let definition = &target.definition;
        let Some(id) = ws.index.id(&definition.path) else {
            return;
        };
        let file = &ws.files[id.0];
        if file.astro.is_some() && definition.span == Span::empty(0) {
            let usage = self.passed.entry(id).or_default();
            usage.call_sites += 1;
            usage.names.extend(names);
            usage.uncertain = usage.uncertain.or(uncertain);
        } else if file
            .component
            .interactions
            .iter()
            .any(|i| i.declaration == definition.span)
        {
            self.interactive.entry(from).or_default().insert(span);
        }
    }
    pub(super) fn passed_props(&self, app: &Path, path: &Path, id: FileId) -> Option<&PassedProps> {
        let stem = path.file_stem()?.to_str()?;
        if self
            .unknown
            .get(app)
            .is_some_and(|names| names.contains(stem))
        {
            return None;
        }
        self.passed.get(&id)
    }
    pub(super) fn interactive(&self, id: FileId, span: Span) -> bool {
        self.interactive
            .get(&id)
            .is_some_and(|sites| sites.contains(&span))
    }
}
