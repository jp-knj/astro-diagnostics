//! Decide which pages each rule must recheck after a batch of edits.
//!
//! Updates accumulate in [`DiagnosticCache`] until the next check. The runner
//! and the findings cache use the same [`Scopes`] to run checks and discard
//! previous findings for exactly those pages.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    hash::{BuildHasher, RandomState},
    sync::Arc,
};

use super::{
    context::CheckPlan, paths::is_content_markdown_file, registry::Dependency,
    rules::links::fragment_target, AnalysisContext,
};
use crate::{astro::LinkTarget, facts::FileId};

/// A sorted list of pages per dependency, shared by all rules that use it.
#[derive(Default)]
pub(super) struct Scopes {
    pub(super) local: Vec<FileId>,
    titles: Vec<FileId>,
    fragments: Vec<FileId>,
    routes: Vec<FileId>,
    components_changed: bool,
}

impl Scopes {
    /// `None` runs the whole rule. An empty slice reuses all its findings.
    pub(super) fn pages_for(&self, dependency: Dependency) -> Option<&[FileId]> {
        match dependency {
            Dependency::Local => Some(&self.local),
            Dependency::Titles => Some(&self.titles),
            Dependency::Fragments => Some(&self.fragments),
            Dependency::Routes => Some(&self.routes),
            Dependency::Components if !self.components_changed => Some(&self.local),
            Dependency::Components | Dependency::BuildOutput => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct DiagnosticCache {
    pub(super) plan: Option<Arc<CheckPlan>>,
    pub(super) findings: super::findings::Findings,
    routes_enabled: Vec<bool>,
    titles: Option<TitleIndex>,
    fragments: FragmentIndex,

    // Edits since the last check, including reevaluated importers.
    dirty: BTreeSet<FileId>,
    old_titles: BTreeMap<FileId, Option<Box<str>>>,
    components_changed: bool,
}

impl DiagnosticCache {
    pub(crate) fn mark_dirty(
        &mut self,
        ids: impl Iterator<Item = FileId>,
        components_changed: bool,
    ) {
        self.dirty.extend(ids);
        self.components_changed |= components_changed;
    }

    /// Keep the title from the last check, even across several updates.
    pub(crate) fn record_title_change(&mut self, id: FileId, before: Option<&str>) {
        if self
            .plan
            .as_ref()
            .is_some_and(|plan| plan.needs(Dependency::Titles) && plan.includes_page(id))
        {
            self.old_titles
                .entry(id)
                .or_insert_with(|| before.map(Into::into));
        }
    }

    /// Consume all pending edits. A new plan invalidates every rule and index.
    pub(super) fn recheck_scopes(&mut self, cx: &AnalysisContext<'_>) -> Option<Scopes> {
        let same_plan = self
            .plan
            .as_ref()
            .is_some_and(|plan| Arc::ptr_eq(plan, &cx.plan));
        if !same_plan {
            *self = Self {
                plan: Some(Arc::clone(&cx.plan)),
                routes_enabled: cx.routes_enabled.clone(),
                ..Self::default()
            };
            if cx.plan.needs(Dependency::Fragments) {
                self.fragments.update(cx, &cx.plan.files.pages);
            }
            return None;
        }

        let mut scopes = Scopes {
            local: self
                .dirty
                .iter()
                .copied()
                .filter(|&id| cx.plan.includes_page(id))
                .collect(),
            components_changed: std::mem::take(&mut self.components_changed),
            ..Scopes::default()
        };
        if !self.old_titles.is_empty() {
            scopes.titles = self.title_pages(cx);
        }
        if cx.plan.needs(Dependency::Fragments) {
            self.fragments.update(cx, &scopes.local);
            scopes.fragments = self
                .fragments
                .affected_pages(cx, &scopes.local, &self.dirty);
        }
        if cx.plan.needs(Dependency::Routes) {
            scopes.routes = self.route_pages(cx, &scopes.local);
        }
        self.dirty.clear();
        Some(scopes)
    }

    fn route_pages(&mut self, cx: &AnalysisContext<'_>, local: &[FileId]) -> Vec<FileId> {
        if self.routes_enabled == cx.routes_enabled {
            return local
                .iter()
                .copied()
                .filter(|&id| cx.route_index(id).is_some() && cx.facts.markdown(id).is_some())
                .collect();
        }

        // A config can change without a source edit. When an app loses
        // route coverage we must also remove its old findings.
        let pages = cx
            .plan
            .files
            .pages
            .iter()
            .copied()
            .filter(|&id| {
                let app = cx.facts.records[id.0].position.0;
                let changed = self.routes_enabled[app] != cx.routes_enabled[app];
                (changed || (cx.routes_enabled[app] && self.dirty.contains(&id)))
                    && cx.facts.markdown(id).is_some()
            })
            .collect();
        self.routes_enabled.clone_from(&cx.routes_enabled);
        pages
    }

    fn title_pages(&mut self, cx: &AnalysisContext<'_>) -> Vec<FileId> {
        let old_titles = std::mem::take(&mut self.old_titles);
        let mut changed_groups = HashMap::<_, HashSet<_>>::new();
        let mut pages = Vec::new();

        // A move between titles changes the count in both sibling groups.
        for (&id, old) in &old_titles {
            let before = old.as_deref();
            let after = cx.title(id);
            if before == after {
                continue;
            }
            if let Some(index) = &mut self.titles {
                index.replace(id, before, after);
            }
            let file = cx.page(id).file;
            if !is_content_markdown_file(file) {
                continue;
            }
            for title in [before, after].into_iter().flatten() {
                changed_groups
                    .entry(title)
                    .or_default()
                    .insert(file.relative_path.parent());
            }
            // A page that lost its title no longer belongs to any group.
            if after.is_none() {
                pages.push(id);
            }
        }

        if changed_groups.is_empty() {
            return pages;
        }
        // Build from current facts only on the first effective title change.
        let index = self.titles.get_or_insert_with(|| TitleIndex::new(cx));
        for (title, directories) in changed_groups {
            for id in index.candidates(title) {
                let file = cx.page(id).file;
                if cx.title(id) == Some(title)
                    && directories.contains(&file.relative_path.parent())
                    && is_content_markdown_file(file)
                {
                    pages.push(id);
                }
            }
        }
        pages.sort_unstable();
        pages
    }
}

/// Keep hashes and IDs across edits. Candidates still need an exact title
/// and directory match against the current page.
struct TitleIndex {
    hasher: RandomState,
    by_hash: BTreeSet<(u64, FileId)>,
}

impl TitleIndex {
    fn new(cx: &AnalysisContext<'_>) -> Self {
        let hasher = RandomState::new();
        let by_hash = cx
            .plan
            .files
            .pages
            .iter()
            .filter_map(|&id| cx.title(id).map(|title| (hasher.hash_one(title), id)))
            .collect();
        Self { hasher, by_hash }
    }

    fn replace(&mut self, id: FileId, before: Option<&str>, after: Option<&str>) {
        if let Some(title) = before {
            self.by_hash.remove(&(self.hasher.hash_one(title), id));
        }
        if let Some(title) = after {
            self.by_hash.insert((self.hasher.hash_one(title), id));
        }
    }

    fn candidates(&self, title: &str) -> impl Iterator<Item = FileId> + '_ {
        let hash = self.hasher.hash_one(title);
        self.by_hash
            .range((hash, FileId(0))..=(hash, FileId(usize::MAX)))
            .map(|&(_, id)| id)
    }
}

#[derive(Default)]
struct FragmentIndex {
    outgoing: HashMap<FileId, HashSet<FileId>>,
    incoming: HashMap<FileId, HashSet<FileId>>,
}

impl FragmentIndex {
    fn affected_pages(
        &self,
        cx: &AnalysisContext<'_>,
        local: &[FileId],
        dirty: &BTreeSet<FileId>,
    ) -> Vec<FileId> {
        let mut pages: BTreeSet<_> = local
            .iter()
            .copied()
            .filter(|&id| cx.facts.markdown(id).is_some())
            .collect();
        // Excluded targets can still invalidate links from selected pages.
        for target in dirty {
            if let Some(sources) = self.incoming.get(target) {
                pages.extend(sources.iter().copied());
            }
        }
        pages.into_iter().collect()
    }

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
                if let Some((target, _)) = fragment_target(cx, &cx.page(source), link) {
                    self.outgoing.entry(source).or_default().insert(target);
                    self.incoming.entry(target).or_default().insert(source);
                }
            }
        }
    }
}
