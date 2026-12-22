//! Incremental analysis for callers that keep a workspace open across edits.
use super::{evaluate, FileFacts, WorkspaceAnalysis};
use crate::{
    analysis::{
        resolve::{collect_import_aliases, ModuleResolver},
        ComponentIndex,
    },
    astro::{
        self,
        facts::{collect_session, extract_file},
        FactsStore,
    },
    pipeline::check_facts,
    repo::{load_workspace, Workspace, WorkspaceFileKind},
    CheckOptions, CheckReport, Error,
};
use rayon::prelude::*;
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

/// Paths are relative to the workspace root and sorted by path.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct WorkspaceUpdate {
    /// Source files parsed from disk, including Markdown and MDX.
    pub parsed: Vec<PathBuf>,
    /// Native modules whose static values were recomputed, including importers.
    pub evaluated: Vec<PathBuf>,
    /// The workspace inventory changed and required fresh file numbers.
    pub rebuilt: bool,
}

/// A disk-backed workspace that retains parsed files and lowered expressions.
/// Use `update` for a complete list of changed paths or `refresh` to discover changes.
pub struct WorkspaceSession {
    workspace: Workspace,
    store: FactsStore,
    positions: HashMap<PathBuf, (usize, usize)>,
    importers: Option<Vec<Importers>>,
}

impl WorkspaceSession {
    /// Discover the workspace and collect its initial facts from disk.
    pub fn open(root: &Path) -> Result<Self, Error> {
        let workspace = load_workspace(root)?;
        let store = collect_session(&workspace);
        let positions = source_positions(&workspace);
        Ok(Self {
            workspace,
            store,
            positions,
            importers: None,
        })
    }

    /// Borrow the last updated snapshot. Locations are local to this snapshot.
    pub fn analysis(&self) -> &WorkspaceAnalysis {
        &self.store.analysis
    }

    /// Run the requested rules on current facts, reusing valid indexes.
    pub fn check(&self, options: &CheckOptions) -> Result<CheckReport, Error> {
        check_facts(&self.workspace, &self.store, options)
    }

    pub(crate) fn into_report(self, options: &CheckOptions) -> Result<CheckReport, Error> {
        crate::pipeline::check_once(&self.workspace, self.store, options)
    }

    /// Re-read the specified workspace-relative paths. Include both ends of
    /// renames. Unknown paths, config files and removals trigger discovery.
    pub fn update(
        &mut self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<WorkspaceUpdate, Error> {
        let mut positions = BTreeSet::new();
        for input in paths {
            let path = input.as_ref();
            let Some(&(a, i)) = self.positions.get(path) else {
                return self.refresh();
            };
            let file = &self.workspace.apps[a].files[i];
            // Do not follow a symlink installed in place of a file or parent.
            if !file.absolute_path.is_file()
                || !file
                    .absolute_path
                    .canonicalize()
                    .is_ok_and(|p| p == file.absolute_path)
            {
                return self.refresh();
            }
            positions.insert((a, i));
        }
        Ok(self.apply(&positions.into_iter().collect::<Vec<_>>(), false))
    }

    /// Discover additions, removals and config changes, then compare source
    /// contents. No modification times or file sizes are used for cache hits.
    pub fn refresh(&mut self) -> Result<WorkspaceUpdate, Error> {
        Ok(self.refresh_from(load_workspace(&self.workspace.root)?))
    }

    pub(crate) fn refresh_from(&mut self, workspace: Workspace) -> WorkspaceUpdate {
        let rebuilt = !same_inventory(&self.workspace, &workspace);
        if rebuilt {
            self.reindex(&workspace);
        }
        // A relative import can leave a checkout and re-enter it by name.
        // Its target may change across roots even with identical source text.
        let aliases = collect_import_aliases(&workspace);
        let relink = rebuilt
            || workspace.root != self.workspace.root
            || aliases != self.store.analysis.import_aliases;
        self.workspace = workspace;
        self.store.analysis.import_aliases = aliases;
        let positions: Vec<_> = self.positions.values().copied().collect();
        let mut update = self.apply(&positions, relink);
        update.rebuilt = rebuilt;
        update
    }

    // A new candidate can make any previously resolved or missing import
    // ambiguous. Rebuild file IDs and links, but preserve unchanged parses.
    fn reindex(&mut self, next: &Workspace) {
        let positions = source_positions(next);
        self.store.sources.retain(|path, _| {
            let Some(&(a, _)) = positions.get(path) else {
                return false;
            };
            let (old, _) = self.positions[path];
            self.workspace.apps[old].relative_root == next.apps[a].relative_root
        });
        self.store
            .by_path
            .retain(|path, _| self.store.sources.contains_key(path));
        self.positions = positions;

        let current = &mut self.store.analysis;
        let mut files = Vec::new();
        for (mut file, recipes) in current.files.drain(..).zip(current.recipes.drain(..)) {
            if self.positions.contains_key(&file.path) {
                file.recipes = recipes;
                files.push(file);
            }
        }
        for (path, &(a, i)) in &self.positions {
            let kind = next.apps[a].files[i].kind;
            if matches!(
                kind,
                WorkspaceFileKind::Component | WorkspaceFileKind::Astro
            ) && !current.by_path.contains_key(path)
            {
                // No retained source, so apply always replaces this slot.
                files.push(super::extract::empty(path, ""));
            }
        }
        *current = WorkspaceAnalysis::from_files(files);
    }

    fn apply(&mut self, positions: &[(usize, usize)], relink: bool) -> WorkspaceUpdate {
        let changed: Vec<_> = positions
            .par_iter()
            .filter_map(|&(a, i)| {
                let app = &self.workspace.apps[a];
                let file = &app.files[i];
                let path = &file.relative_path;
                let input = std::fs::read(&file.absolute_path);
                // Identical bytes from a readable snapshot are already valid UTF-8.
                // An unreadable snapshot also stores an empty string, so it must
                // be retried even when the new file is empty.
                if input
                    .as_deref()
                    .is_ok_and(|bytes| self.store.source(path).map(str::as_bytes) == Some(bytes))
                    && !self
                        .store
                        .get(path)
                        .is_some_and(astro::Facts::is_unreadable)
                    && self
                        .analysis()
                        .file(path)
                        .is_none_or(FileFacts::is_readable)
                {
                    return None;
                }
                Some((path.clone(), extract_file(app, file, input)))
            })
            .collect();

        if !relink && changed.is_empty() {
            return WorkspaceUpdate::default();
        }
        if relink {
            self.store.components.take();
        }
        let previous = self
            .store
            .components
            .get()
            .map(|_| self.component_usage(changed.iter().map(|(path, _)| path)));
        let mut update = WorkspaceUpdate::default();
        let mut modules = Vec::new();
        let mut mdx = Vec::new();
        for (path, (snapshot, page, source)) in changed {
            self.store.sources.insert(path.clone(), source);
            let old = self.store.by_path.remove(&path);
            if let Some(page) = page {
                if !relink
                    && path.extension().is_some_and(|ext| ext == "mdx")
                    && old.as_ref().is_none_or(|prev| prev.imports != page.imports)
                {
                    self.importers = None;
                    self.store.analysis.mdx_imports.remove(&path);
                    mdx.extend(
                        page.imports
                            .iter()
                            .map(|i| (path.clone(), i.source.to_string())),
                    );
                }
                self.store.by_path.insert(path.clone(), page);
            }
            if let Some(snapshot) = snapshot {
                modules.push(snapshot);
            }
            update.parsed.push(path);
        }
        update.parsed.sort_unstable();
        let ids = if modules.is_empty() && !relink {
            if !mdx.is_empty() {
                self.store
                    .analysis
                    .relink(&self.workspace, mdx, std::iter::empty());
            }
            BTreeSet::new()
        } else {
            self.recompute(modules, relink, mdx)
        };
        // With stable bindings and no additional affected modules, the
        // edited files are the only possible changes to component usage.
        if let Some(before) = previous {
            if self.store.components.get().is_some()
                && before != self.component_usage(update.parsed.iter())
            {
                self.store.components.take();
            }
        }
        for id in ids {
            let facts = &self.store.analysis.files[id];
            let path = &facts.path;
            update.evaluated.push(path.clone());
            if facts.astro.is_some() && facts.is_readable() {
                let (a, i) = self.positions[path];
                let app = &self.workspace.apps[a];
                let page =
                    astro::native::project(app, &app.files[i], &self.store.sources[path], facts);
                self.store.by_path.insert(path.clone(), page);
            }
        }
        update
    }

    fn component_usage<'a>(&self, paths: impl Iterator<Item = &'a PathBuf>) -> ComponentIndex {
        ComponentIndex::collect(
            &self.store,
            paths.map(|path| {
                let (a, i) = self.positions[path];
                let app = &self.workspace.apps[a];
                (app.relative_root.as_path(), &app.files[i])
            }),
        )
    }

    fn recompute(
        &mut self,
        modules: Vec<FileFacts>,
        all: bool,
        mut mdx: Vec<(PathBuf, String)>,
    ) -> BTreeSet<usize> {
        let ws = &mut self.store.analysis;
        let previous = (!all).then(|| evaluate::escapes(ws));
        let mut dirty = BTreeSet::new();
        let mut relink = BTreeSet::new();
        let mut reevaluate = BTreeSet::new();
        let edited = modules.len();
        for mut file in modules {
            let id = ws.by_path[&file.path];
            let old = &ws.files[id];
            if self.importers.is_some() && !sources(&file).eq(sources(old)) {
                self.importers = None;
            }
            if !all {
                if old.component.interactions != file.component.interactions {
                    self.store.components.take();
                }
                if bindings_changed(old, &file) {
                    relink.insert(id);
                } else if file.module.exports.iter().any(|e| !e.type_only) {
                    reevaluate.insert(id);
                }
            }
            ws.recipes[id] = std::mem::take(&mut file.recipes);
            ws.files[id] = file;
            dirty.insert(id);
        }
        if all {
            self.importers = None;
            ws.mdx_imports.clear();
            mdx.extend(
                mdx_sources(&self.store.by_path)
                    .map(|(path, source)| (path.clone(), source.to_owned())),
            );
            dirty.extend(0..ws.files.len());
        } else if !relink.is_empty() {
            self.store.components.take();
            let importers = self
                .importers
                .get_or_insert_with(|| dependents(&self.workspace, ws, &self.store.by_path));
            expand(&mut relink, importers);
            for &id in &relink {
                mdx.extend(importers[id].mdx.iter().cloned());
            }
            dirty.extend(relink);
            mdx.sort_unstable();
            mdx.dedup();
        }
        ws.relink(&self.workspace, mdx, dirty.iter().copied());

        // A consumer can invalidate an imported object's shape by passing it
        // to arbitrary code. Adding or removing that use affects its producer
        // and every other consumer, even when their imports did not change.
        let current = evaluate::escapes(ws);
        if let Some(previous) = previous {
            reevaluate.extend(previous.symmetric_difference(&current).map(|&(id, _)| id));
        }
        if !reevaluate.is_empty() {
            let importers = self
                .importers
                .get_or_insert_with(|| dependents(&self.workspace, ws, &self.store.by_path));
            expand(&mut reevaluate, importers);
            dirty.extend(reevaluate);
        }
        if dirty.len() > edited {
            self.store.components.take();
        }
        let mut mask = vec![false; ws.files.len()];
        for &id in &dirty {
            mask[id] = true;
        }
        evaluate::selected(ws, &mask, current);
        dirty
    }
}

fn source_positions(workspace: &Workspace) -> HashMap<PathBuf, (usize, usize)> {
    workspace
        .apps
        .iter()
        .enumerate()
        .flat_map(|(a, app)| {
            app.files
                .iter()
                .enumerate()
                .filter(|(_, f)| f.kind != WorkspaceFileKind::PublicAsset)
                .map(move |(i, f)| (f.relative_path.clone(), (a, i)))
        })
        .collect()
}

fn sources(file: &FileFacts) -> impl Iterator<Item = &String> {
    file.module
        .imports
        .iter()
        .map(|i| &i.source)
        .chain(file.module.exports.iter().filter_map(|e| e.source.as_ref()))
}

// Keep the fields used by Linker::find and namespace_member stable. An Astro
// template with no runtime exports has only its synthetic default definition
// at byte zero. A new initializer can change a value without moving its name.
fn bindings_changed(old: &FileFacts, new: &FileFacts) -> bool {
    fn definitions(file: &FileFacts) -> impl Iterator<Item = (&str, crate::Span)> {
        file.module
            .declarations
            .iter()
            .filter(|d| d.root)
            .map(|d| (d.name.as_str(), d.span))
    }

    if old.is_readable() != new.is_readable()
        || old.server_complete() != new.server_complete()
        || old.astro.is_some() != new.astro.is_some()
        || old.module.exports != new.module.exports
    {
        return true;
    }
    if old.module.exports.iter().all(|e| e.type_only) {
        return false;
    }
    old.module.imports != new.module.imports || !definitions(old).eq(definitions(new))
}

#[derive(Default)]
struct Importers {
    modules: Vec<usize>,
    mdx: Vec<(PathBuf, String)>,
}

fn mdx_sources(pages: &HashMap<PathBuf, astro::Facts>) -> impl Iterator<Item = (&PathBuf, &str)> {
    pages
        .iter()
        .filter(|(path, _)| path.extension().is_some_and(|ext| ext == "mdx"))
        .flat_map(|(path, page)| page.imports.iter().map(move |i| (path, i.source.as_ref())))
}

// Include module edges even if an individual export was missing, cyclic or
// ambiguous. An edit can turn any of those lookups into a valid binding.
fn dependents(
    workspace: &Workspace,
    ws: &WorkspaceAnalysis,
    pages: &HashMap<PathBuf, astro::Facts>,
) -> Vec<Importers> {
    let resolver = ModuleResolver {
        workspace,
        import_aliases: &ws.import_aliases,
        paths: &ws.by_path,
    };
    let mut importers: Vec<_> = ws.files.iter().map(|_| Importers::default()).collect();
    for (id, file) in ws.files.iter().enumerate() {
        for source in sources(file) {
            if let Ok(target) = resolver.resolve_module(&file.path, source) {
                importers[ws.by_path[&target]].modules.push(id);
            }
        }
    }
    for (path, source) in mdx_sources(pages) {
        if let Ok(target) = resolver.resolve_module(path, source) {
            importers[ws.by_path[&target]]
                .mdx
                .push((path.clone(), source.to_owned()));
        }
    }
    importers
}

fn expand(changed: &mut BTreeSet<usize>, importers: &[Importers]) {
    let mut stack: Vec<_> = changed.iter().copied().collect();
    while let Some(id) = stack.pop() {
        for &importer in &importers[id].modules {
            if changed.insert(importer) {
                stack.push(importer);
            }
        }
    }
}

fn same_inventory(a: &Workspace, b: &Workspace) -> bool {
    a.apps.len() == b.apps.len()
        && a.apps.iter().zip(&b.apps).all(|(x, y)| {
            x.relative_root == y.relative_root
                && x.files.len() == y.files.len()
                && x.files
                    .iter()
                    .zip(&y.files)
                    .all(|(l, r)| l.relative_path == r.relative_path && l.kind == r.kind)
        })
}
