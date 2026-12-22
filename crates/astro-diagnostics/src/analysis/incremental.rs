//! Per-rule invalidation within a session. File IDs and route indexes belong
//! to one inventory. Changing the inventory or options starts a fresh plan.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
};

use super::{
    context::CheckPlan, paths::is_content_markdown_file, registry::Dependency,
    rules::links::fragment_target, AnalysisContext,
};
use crate::{astro::LinkTarget, facts::FileId};

#[derive(Default)]
pub(crate) struct DiagnosticCache {
    pub(super) plan: Option<Arc<CheckPlan>>,
    routes_enabled: Vec<bool>,
    pub(super) findings: super::findings::Findings,
    dirty: BTreeSet<FileId>,
    changed_titles: BTreeSet<FileId>,
    components_changed: bool,
    fragments: FragmentEdges,
}

impl DiagnosticCache {
    pub(crate) fn invalidate(
        &mut self,
        ids: impl Iterator<Item = FileId>,
        changed_titles: Vec<FileId>,
        components_changed: bool,
    ) {
        self.dirty.extend(ids);
        self.changed_titles.extend(changed_titles);
        self.components_changed |= components_changed;
    }

    /// None means a full check. All pending edits are consumed together,
    /// including edits made between two checks and re-evaluated importers.
    pub(super) fn prepare(&mut self, cx: &AnalysisContext<'_>) -> Option<Scopes> {
        let selected = |dependency| {
            cx.plan
                .rules
                .iter()
                .any(|rule| rule.dependency == dependency)
        };
        let pages = &cx.plan.files.pages;
        if !self.plan.as_ref().is_some_and(|p| Arc::ptr_eq(p, &cx.plan)) {
            *self = Self {
                plan: Some(Arc::clone(&cx.plan)),
                routes_enabled: cx.routes_enabled.clone(),
                ..Self::default()
            };
            if selected(Dependency::Fragment) {
                self.fragments.update(cx, pages);
            }
            return None;
        }

        let mut scopes = Scopes {
            components_changed: std::mem::take(&mut self.components_changed),
            ..Scopes::default()
        };
        let included = |id: &FileId| pages.binary_search(id).is_ok();
        scopes.local = self.dirty.iter().copied().filter(included).collect();
        if selected(Dependency::Routes) {
            // A config can change without a source update. A gate closing
            // also needs to retire all old findings for that app.
            if self.routes_enabled == cx.routes_enabled {
                scopes.routes = scopes
                    .local
                    .iter()
                    .copied()
                    .filter(|&id| cx.route_index(id).is_some() && cx.facts.markdown(id).is_some())
                    .collect();
            } else {
                scopes.routes = pages
                    .iter()
                    .copied()
                    .filter(|&id| {
                        let app = cx.facts.records[id.0].position.0;
                        (self.routes_enabled[app] != cx.routes_enabled[app]
                            || (cx.routes_enabled[app] && self.dirty.contains(&id)))
                            && cx.facts.markdown(id).is_some()
                    })
                    .collect();
                self.routes_enabled.clone_from(&cx.routes_enabled);
            }
        }
        if selected(Dependency::Directory) && !self.changed_titles.is_empty() {
            let dirs: HashSet<_> = self
                .changed_titles
                .iter()
                .copied()
                .filter(included)
                .map(|id| cx.page(id).file)
                .filter(|file| is_content_markdown_file(file))
                .filter_map(|file| file.relative_path.parent())
                .collect();
            if !dirs.is_empty() {
                scopes.directory = pages
                    .iter()
                    .copied()
                    .filter(|&id| {
                        let file = cx.page(id).file;
                        file.relative_path
                            .parent()
                            .is_some_and(|dir| dirs.contains(dir))
                            && is_content_markdown_file(file)
                    })
                    .collect();
            }
        }
        if selected(Dependency::Fragment) {
            self.fragments.update(cx, &scopes.local);
            // Exclusion filters only limit reporting. Excluded targets can still change.
            let mut affected = BTreeSet::new();
            for id in &self.dirty {
                if let Some(sources) = self.fragments.incoming.get(id) {
                    affected.extend(sources.iter().copied());
                }
            }
            affected.extend(
                scopes
                    .local
                    .iter()
                    .copied()
                    .filter(|&id| cx.facts.markdown(id).is_some()),
            );
            scopes.fragment = affected.into_iter().collect();
        }
        self.changed_titles.clear();
        self.dirty.clear();
        Some(scopes)
    }
}

#[derive(Default)]
pub(super) struct Scopes {
    pub(super) local: Vec<FileId>,
    directory: Vec<FileId>,
    fragment: Vec<FileId>,
    routes: Vec<FileId>,
    components_changed: bool,
}

impl Scopes {
    pub(super) fn group(&self, dependency: Dependency) -> Option<&[FileId]> {
        match dependency {
            Dependency::Local => Some(&self.local),
            Dependency::Directory => Some(&self.directory),
            Dependency::Fragment => Some(&self.fragment),
            Dependency::Routes => Some(&self.routes),
            Dependency::Components if !self.components_changed => Some(&self.local),
            Dependency::Components | Dependency::External => None,
        }
    }
}

#[derive(Default)]
struct FragmentEdges {
    outgoing: HashMap<FileId, HashSet<FileId>>,
    incoming: HashMap<FileId, HashSet<FileId>>,
}

impl FragmentEdges {
    fn update(&mut self, cx: &AnalysisContext<'_>, sources: &[FileId]) {
        for &source in sources {
            let Some(page) = cx.facts.markdown(source) else {
                continue;
            };

            if let Some(old) = self.outgoing.remove(&source) {
                for target in old {
                    let incoming = self
                        .incoming
                        .get_mut(&target)
                        .expect("paired fragment edge");
                    incoming.remove(&source);
                    if incoming.is_empty() {
                        self.incoming.remove(&target);
                    }
                }
            }
            for link in &page.links {
                if !matches!(link.target, LinkTarget::Relative(_)) {
                    continue;
                }
                // Track the edge even if parsing or slugging currently fails.
                if let Some((path, _)) = fragment_target(cx, &cx.page(source), link) {
                    if let Some(target) = cx.facts.id(&path) {
                        self.outgoing.entry(source).or_default().insert(target);
                        self.incoming.entry(target).or_default().insert(source);
                    }
                }
            }
        }
    }
}
