//! Session-local, unsuppressed findings in rule selection order. A file ID
//! belongs to one inventory. A new inventory or new options start a fresh cache.

use std::collections::{BTreeSet, HashMap, HashSet};

use super::{
    paths::is_content_markdown_file, registry::Dependency, rules::links::fragment_target,
    AnalysisContext, AnalyzedFile,
};
use crate::{astro::LinkTarget, facts::FileId, CheckOptions, Diagnostic};

#[derive(Default)]
pub(crate) struct DiagnosticCache {
    options: Option<CheckOptions>,
    pub(super) findings: Vec<Vec<Diagnostic>>,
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
    pub(super) fn prepare<'a>(&mut self, cx: &AnalysisContext<'a>) -> Option<Scopes<'a>> {
        let selected = |dependency| cx.rules.iter().any(|rule| rule.dependency == dependency);
        let pages = &cx.files.pages;
        if self.options.as_ref() != Some(cx.options) {
            *self = Self {
                options: Some(cx.options.clone()),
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
        if self.dirty.is_empty() {
            return Some(scopes);
        }
        scopes.local = Group::new(self.dirty.iter().filter_map(|&id| cx.files.page(id)));
        if selected(Dependency::Directory) && !self.changed_titles.is_empty() {
            let dirs: HashSet<_> = self
                .changed_titles
                .iter()
                .filter_map(|&id| cx.files.page(id))
                .filter(|entry| is_content_markdown_file(entry.file))
                .filter_map(|entry| entry.file.relative_path.parent())
                .collect();
            if !dirs.is_empty() {
                scopes.directory = Group::new(pages.iter().copied().filter(|entry| {
                    entry
                        .file
                        .relative_path
                        .parent()
                        .is_some_and(|dir| dirs.contains(dir))
                        && is_content_markdown_file(entry.file)
                }));
            }
        }
        if selected(Dependency::Fragment) {
            self.fragments.update(cx, &scopes.local.pages);
            // Exclusion filters only limit reporting. Excluded targets can still change.
            let mut affected = BTreeSet::new();
            for id in &self.dirty {
                if let Some(sources) = self.fragments.incoming.get(id) {
                    affected.extend(sources.iter().copied());
                }
            }
            scopes.fragment = Group::new(
                self.dirty
                    .union(&affected)
                    .filter_map(|&id| cx.files.page(id))
                    .filter(|entry| entry.facts.markdown().is_some()),
            );
        }
        self.changed_titles.clear();
        self.dirty.clear();
        Some(scopes)
    }
}

#[derive(Default)]
pub(super) struct Scopes<'a> {
    local: Group<'a>,
    directory: Group<'a>,
    fragment: Group<'a>,
    components_changed: bool,
}

impl<'a> Scopes<'a> {
    pub(super) fn group(&self, dependency: Dependency) -> Option<&Group<'a>> {
        match dependency {
            Dependency::Local => Some(&self.local),
            Dependency::Directory => Some(&self.directory),
            Dependency::Fragment => Some(&self.fragment),
            Dependency::Components if !self.components_changed => Some(&self.local),
            // Shared component evidence can affect other callers. Routes and
            // rendered pages depend on disk inputs outside the source inventory.
            Dependency::Components | Dependency::External => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Group<'a> {
    pub(super) pages: Vec<AnalyzedFile<'a>>,
}

impl<'a> Group<'a> {
    fn new(pages: impl Iterator<Item = AnalyzedFile<'a>>) -> Self {
        let pages: Vec<_> = pages.collect();
        debug_assert!(pages.windows(2).all(|w| w[0].id < w[1].id));
        Self { pages }
    }

    pub(super) fn remove_stale(&self, cx: &AnalysisContext<'_>, findings: &mut Vec<Diagnostic>) {
        findings.retain(|d| {
            !d.path
                .as_deref()
                .and_then(|path| cx.facts.id(path))
                .is_some_and(|id| {
                    self.pages
                        .binary_search_by_key(&id, |entry| entry.id)
                        .is_ok()
                })
        });
    }
}

#[derive(Default)]
struct FragmentEdges {
    outgoing: HashMap<FileId, HashSet<FileId>>,
    incoming: HashMap<FileId, HashSet<FileId>>,
}

impl FragmentEdges {
    fn update(&mut self, cx: &AnalysisContext<'_>, sources: &[AnalyzedFile<'_>]) {
        for entry in sources {
            let Some(page) = entry.facts.markdown() else {
                continue;
            };
            let source = entry.id;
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
                if let Some((path, _)) = fragment_target(cx, entry, link) {
                    if let Some(target) = cx.facts.id(&path) {
                        self.outgoing.entry(source).or_default().insert(target);
                        self.incoming.entry(target).or_default().insert(source);
                    }
                }
            }
        }
    }
}
