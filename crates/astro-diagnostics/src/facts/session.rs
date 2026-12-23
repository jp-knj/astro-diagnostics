//! Incremental analysis for callers that keep a workspace open across edits.
use super::{evaluate, FileFacts, FileId, FileIndex, WorkspaceAnalysis};
use crate::{
    analysis::{
        resolve::{collect_import_aliases, ImportAlias, ModuleResolver},
        ComponentIndex, DiagnosticCache,
    },
    astro::{
        facts::{collect_session, extract_file, inventory, mdx_pages, Extracted, FileRecord, Page},
        FactsStore,
    },
    pipeline::check_facts,
    profile::{self, Profiled, Recorder},
    repo::{load_workspace, App, Workspace, WorkspaceFile, WorkspaceFileKind},
    CheckOptions, CheckReport, Error, SharedDiagnostic,
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Mutex,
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

impl WorkspaceUpdate {
    fn record(&self, r: &mut Recorder<'_>) {
        r.count("reparsed", self.parsed.len());
        r.count("evaluated", self.evaluated.len());
        r.count("rebuilt", usize::from(self.rebuilt));
    }
}

/// A disk-backed workspace that retains parsed files and lowered expressions.
/// Use `update` for a complete list of changed paths or `refresh` to discover changes.
pub struct WorkspaceSession {
    workspace: Workspace,
    store: FactsStore,
    importers: Option<Vec<Importers>>,
    diagnostics: Mutex<DiagnosticCache>,
}

impl WorkspaceSession {
    /// Discover the workspace and collect its initial facts from disk.
    pub fn open(root: &Path) -> Result<Self, Error> {
        Self::open_with(root, &mut Recorder::default())
    }

    /// Open a session and measure discovery, extraction and indexing.
    pub fn open_profiled(root: &Path) -> Result<Profiled<Self>, Error> {
        profile::record("open", |r| Self::open_with(root, r))
    }

    pub(crate) fn open_with(root: &Path, r: &mut Recorder<'_>) -> Result<Self, Error> {
        let workspace = r.phase("discovery", |_| load_workspace(root))?;
        let store = collect_session(&workspace, r);
        Ok(Self {
            workspace,
            store,
            importers: None,
            diagnostics: Mutex::default(),
        })
    }

    /// Borrow the last updated snapshot. Locations are local to this snapshot.
    pub fn analysis(&self) -> &WorkspaceAnalysis {
        &self.store.analysis
    }

    /// Run the requested rules on current facts, reusing valid indexes.
    pub fn check(&self, options: &CheckOptions) -> Result<CheckReport, Error> {
        self.check_with(options, &mut Recorder::default())
    }

    /// Measure one check, including cache construction performed by this call.
    pub fn check_profiled(&self, options: &CheckOptions) -> Result<Profiled<CheckReport>, Error> {
        profile::record("session_check", |r| self.check_with(options, r))
    }

    /// Return a snapshot that shares unchanged diagnostics with the session.
    /// Holding the report does not prevent subsequent updates.
    pub fn check_shared(
        &self,
        options: &CheckOptions,
    ) -> Result<CheckReport<SharedDiagnostic>, Error> {
        self.report_with(options, &mut Recorder::default(), SharedDiagnostic::clone)
    }

    /// Measure a check that shares its diagnostic data.
    pub fn check_shared_profiled(
        &self,
        options: &CheckOptions,
    ) -> Result<Profiled<CheckReport<SharedDiagnostic>>, Error> {
        profile::record("session_check", |r| {
            self.report_with(options, r, SharedDiagnostic::clone)
        })
    }

    pub(crate) fn check_with(
        &self,
        options: &CheckOptions,
        r: &mut Recorder<'_>,
    ) -> Result<CheckReport, Error> {
        self.report_with(options, r, |d| (**d).clone())
    }

    fn report_with<T>(
        &self,
        options: &CheckOptions,
        r: &mut Recorder<'_>,
        project: fn(&SharedDiagnostic) -> T,
    ) -> Result<CheckReport<T>, Error> {
        // Do not hold a lock while Rayon is executing rules. Concurrent
        // checks may start cold, and only publish complete results. Updates
        // require exclusive access to the session.
        let mut cache = std::mem::take(&mut *self.diagnostics.lock().unwrap());
        let report = check_facts(
            &self.workspace,
            &self.store,
            options,
            &mut cache,
            r,
            project,
        );
        *self.diagnostics.lock().unwrap() = cache;
        report
    }

    pub(crate) fn into_report(
        self,
        options: &CheckOptions,
        r: &mut Recorder<'_>,
    ) -> Result<CheckReport, Error> {
        let report = self.check_with(options, r);
        r.phase("cleanup", |_| self.store.release());
        report
    }

    /// Supply every changed workspace-relative path, including both ends of
    /// renames. Rediscovery also reads new or reclassified sources. Use
    /// [`Self::refresh`] if any events may have been missed.
    pub fn update(
        &mut self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<WorkspaceUpdate, Error> {
        self.update_with(paths, &mut Recorder::default())
    }

    /// Measure an update, including rediscovery if required.
    pub fn update_profiled(
        &mut self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
    ) -> Result<Profiled<WorkspaceUpdate>, Error> {
        profile::record("update", |r| self.update_with(paths, r))
    }

    fn update_with(
        &mut self,
        paths: impl IntoIterator<Item = impl AsRef<Path>>,
        r: &mut Recorder<'_>,
    ) -> Result<WorkspaceUpdate, Error> {
        // Keep the complete batch. Discovery may renumber even the files
        // that appeared before the first addition or removal in the list.
        let paths: Vec<_> = paths.into_iter().collect();
        let changed = paths.iter().map(|input| {
            let path = input.as_ref();
            path.strip_prefix(".").unwrap_or(path)
        });
        let ids: Option<Vec<_>> = changed.clone().map(|p| self.store.id(p)).collect();
        if let Some(mut positions) = ids {
            positions.sort_unstable();
            positions.dedup();
            if positions.iter().all(|&id| self.is_current_source(id)) {
                let update = self.apply(&positions, false, r);
                update.record(r);
                return Ok(update);
            }
        }
        let workspace = r.phase("discovery", |_| load_workspace(&self.workspace.root))?;
        let changed: Vec<_> = changed.collect();
        Ok(self.refresh_selected(workspace, Some(&changed), r))
    }

    fn is_current_source(&self, id: FileId) -> bool {
        let (a, i) = self.store.records[id.0].position;
        let file = &self.workspace.apps[a].files[i];
        // Do not follow a symlink installed in place of a file or parent.
        file.kind != WorkspaceFileKind::PublicAsset
            && file.absolute_path.is_file()
            && file
                .absolute_path
                .canonicalize()
                .is_ok_and(|p| p == file.absolute_path)
    }

    /// Discover additions, removals and config changes, then compare source
    /// contents. No modification times or file sizes are used for cache hits.
    pub fn refresh(&mut self) -> Result<WorkspaceUpdate, Error> {
        self.refresh_with(&mut Recorder::default())
    }

    /// Measure discovery, source reuse and recomputation across the workspace.
    pub fn refresh_profiled(&mut self) -> Result<Profiled<WorkspaceUpdate>, Error> {
        profile::record("refresh", |r| self.refresh_with(r))
    }

    fn refresh_with(&mut self, r: &mut Recorder<'_>) -> Result<WorkspaceUpdate, Error> {
        let workspace = r.phase("discovery", |_| load_workspace(&self.workspace.root))?;
        Ok(self.refresh_workspace(workspace, r))
    }

    pub(crate) fn refresh_workspace(
        &mut self,
        workspace: Workspace,
        r: &mut Recorder<'_>,
    ) -> WorkspaceUpdate {
        self.refresh_selected(workspace, None, r)
    }

    fn refresh_selected(
        &mut self,
        workspace: Workspace,
        changed: Option<&[&Path]>,
        r: &mut Recorder<'_>,
    ) -> WorkspaceUpdate {
        let rebuilt = !same_inventory(&self.workspace, &workspace);
        let aliases = r.phase("aliases", |_| collect_import_aliases(&workspace));
        let relink = if rebuilt {
            let keep_modules = workspace.root == self.workspace.root
                && aliases == self.store.analysis.import_aliases
                && same_modules(&self.workspace, &workspace);
            r.phase("reindex", |_| {
                if keep_modules {
                    self.reindex_pages(&workspace);
                } else {
                    self.reindex(&workspace);
                }
            });
            !keep_modules
        } else if workspace.root == self.workspace.root {
            aliases != self.store.analysis.import_aliases
        } else {
            !r.phase("compare_imports", |_| {
                self.same_imports(&workspace, &aliases)
            })
        };
        self.workspace = workspace;
        self.store.analysis.import_aliases = aliases;
        let mut positions = self.store.sources(&self.workspace);
        if let Some(paths) = changed {
            let total = positions.len();
            self.select_changes(paths, &mut positions);
            r.count("skipped_sources", total - positions.len());
        }
        let mut update = self.apply(&positions, relink, r);
        update.rebuilt = rebuilt;
        update.record(r);
        update
    }

    /// Resolve watcher paths against the new inventory. A directory or
    /// ambiguous spelling can stand for multiple entries, so keep the full
    /// comparison in that case. Never infer equality from metadata.
    fn select_changes(&self, paths: &[&Path], positions: &mut Vec<FileId>) {
        let mut selected = vec![false; self.store.records.len()];
        for &path in paths {
            if let Some(id) = self.store.id(path) {
                selected[id.0] = true;
                continue;
            }
            // Removed files and configuration inputs have no source ID.
            if !path
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                return;
            }
            let absolute = self.workspace.root.join(path);
            match absolute.canonicalize() {
                Ok(p) if p != absolute || p.is_dir() => return,
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return,
                _ => {}
            }
        }
        positions.retain(|&id| {
            // New or reclassified files have no retained text. Also retry
            // unreadable inputs, whose empty placeholder is not a cache hit.
            selected[id.0]
                || match self.store.source(id) {
                    None => true,
                    Some("") => !self.can_reuse(id, &[]),
                    Some(_) => false,
                }
        });
    }

    /// Equal inventories give the same file IDs. Verify the existing edges
    /// before carrying them across checkouts. A relative import can leave the
    /// root and re-enter it by name, and aliases may point outside the root.
    /// The normal update then invalidates edges affected by source edits.
    fn same_imports(&self, next: &Workspace, aliases: &[ImportAlias]) -> bool {
        let ws = self.analysis();
        if ws.import_aliases.len() != aliases.len()
            || !ws
                .import_aliases
                .iter()
                .zip(aliases)
                .all(|(a, b)| a.same_pattern(b))
        {
            return false;
        }
        let mut before = ModuleResolver::new(&self.workspace, &ws.import_aliases, &ws.index);
        let mut after = ModuleResolver::new(next, aliases, &ws.index);
        let modules = ws.files.iter().flat_map(|file| {
            sources(file).map(move |source| (file.path.as_path(), source.as_str()))
        });
        modules
            .chain(
                mdx_pages(
                    &self.workspace,
                    &self.store.records,
                    (0..self.store.records.len()).map(FileId),
                )
                .flat_map(|(_, path, imports)| {
                    imports.iter().map(move |i| (path, i.source.as_ref()))
                }),
            )
            .all(|(path, source)| {
                before.resolve_module(path, source) == after.resolve_module(path, source)
            })
    }

    // Page and asset edits can renumber MDX callers and change link targets
    // without affecting the native graph. Source edits in the same batch
    // still go through the normal dependency invalidation in apply().
    fn reindex_pages(&mut self, next: &Workspace) {
        let mut index = FileIndex::from_modules(&self.store.analysis.files);
        self.reindex_records(next, &mut index);
        self.store.analysis.replace_page_index(index);
        self.importers = None;
        self.store.components.take();
        *self.diagnostics.get_mut().unwrap() = DiagnosticCache::default();
    }

    // A new candidate can make any previously resolved or missing import
    // ambiguous. Rebuild file IDs and links, but preserve unchanged parses.
    fn reindex(&mut self, next: &Workspace) {
        let current = &mut self.store.analysis;
        let mut files = Vec::new();
        for (mut file, recipes) in current.files.drain(..).zip(current.recipes.drain(..)) {
            file.recipes = recipes;
            files.push(Some(file));
        }
        let mut snapshots = Vec::new();
        for file in next.apps.iter().flat_map(modules) {
            let path = &file.relative_path;
            snapshots.push(
                current
                    .index
                    .module(path)
                    .and_then(|id| files[id].take())
                    .unwrap_or_else(|| super::extract::empty(path, "")),
            );
        }
        let mut analysis = WorkspaceAnalysis::from_files(snapshots);
        self.reindex_records(next, &mut analysis.index);
        self.store.analysis = analysis;
    }

    fn reindex_records(&mut self, next: &Workspace, index: &mut FileIndex) {
        self.store.records = inventory(next, index, |file, record| {
            let Some(old) = self.store.analysis.index.id(&file.relative_path) else {
                return;
            };
            let previous = &mut self.store.records[old.0];
            let (app, slot) = previous.position;
            if self.workspace.apps[app].relative_root == next.apps[record.position.0].relative_root
                && self.workspace.apps[app].files[slot].kind == file.kind
            {
                record.source = previous.source.take();
                record.page = previous.page.take();
            }
        });
    }

    fn can_reuse(&self, id: FileId, bytes: &[u8]) -> bool {
        self.store.source(id).map(str::as_bytes) == Some(bytes)
            && (!bytes.is_empty()
                || (self.store.markdown(id).is_none_or(|f| !f.is_unreadable())
                    && self
                        .analysis()
                        .files
                        .get(id.0)
                        .is_none_or(FileFacts::is_readable)))
    }

    fn read_changes(&self, positions: &[FileId], r: &mut Recorder<'_>) -> Vec<(FileId, Extracted)> {
        crate::sources::process(
            positions,
            r,
            crate::sources::Batch::Compare(&|id, bytes| self.can_reuse(id, bytes)),
            |id| {
                let (a, i) = self.store.records[id.0].position;
                &self.workspace.apps[a].files[i]
            },
            // A refresh normally keeps almost all slots empty.
            |id, file, input, timer| Box::new((id, extract_file(file, input, timer))),
        )
        .into_iter()
        .flatten()
        .map(|changed| *changed)
        .collect()
    }

    fn apply(
        &mut self,
        positions: &[FileId],
        relink: bool,
        r: &mut Recorder<'_>,
    ) -> WorkspaceUpdate {
        let changed = self.read_changes(positions, r);
        if !relink && changed.is_empty() {
            return WorkspaceUpdate::default();
        }
        if relink {
            self.store.components.take();
        }
        let edited: Vec<_> = changed.iter().map(|(id, _)| *id).collect();
        let previous = self
            .store
            .components
            .get()
            .map(|_| self.component_usage(edited.iter().copied()));
        let mut update = WorkspaceUpdate::default();
        let cache = self.diagnostics.get_mut().unwrap();
        let mut modules = Vec::new();
        let mut mdx = Vec::new();
        for (id, (snapshot, page, source)) in changed {
            let record = &mut self.store.records[id.0];
            let (a, i) = record.position;
            let file = &self.workspace.apps[a].files[i];
            let path = &file.relative_path;
            record.source = Some(source);
            let old = std::mem::replace(&mut record.page, page);
            let before = old.as_ref().and_then(Page::markdown);
            let after = record.page.as_ref().and_then(Page::markdown);
            let previous_title = before.and_then(crate::astro::Facts::known_title);
            if !relink && previous_title != after.and_then(crate::astro::Facts::known_title) {
                cache.record_title_change(id, previous_title);
            }
            if !relink && file.kind == WorkspaceFileKind::Mdx {
                let page = after.expect("MDX facts");
                if before.is_none_or(|prev| prev.imports != page.imports) {
                    self.importers = None;
                    mdx.push(id);
                }
            }
            if let Some(snapshot) = snapshot {
                modules.push(*snapshot);
            }
            update.parsed.push(path.clone());
        }
        update.parsed.sort_unstable();
        let ids = if modules.is_empty() && !relink {
            if !mdx.is_empty() {
                r.phase("resolve", |_| {
                    self.store.analysis.relink(
                        &self.workspace,
                        mdx_pages(&self.workspace, &self.store.records, mdx),
                        std::iter::empty(),
                    );
                });
            }
            BTreeSet::new()
        } else {
            r.phase("recompute", |r| self.recompute(modules, relink, mdx, r))
        };
        // With stable bindings and no additional affected modules, the
        // edited files are the only possible changes to component usage.
        if let Some(before) = previous {
            if self.store.components.get().is_some()
                && before != self.component_usage(edited.iter().copied())
            {
                self.store.components.take();
            }
        }
        let cache = self.diagnostics.get_mut().unwrap();
        if relink {
            *cache = DiagnosticCache::default();
        } else {
            cache.mark_dirty(
                edited.into_iter().chain(ids.iter().copied().map(FileId)),
                self.store.components.get().is_none(),
            );
        }
        update.evaluated.extend(
            ids.iter()
                .map(|&id| self.store.analysis.files[id].path.clone()),
        );
        update
    }

    fn component_usage(&self, ids: impl Iterator<Item = FileId>) -> ComponentIndex {
        ComponentIndex::collect(&self.store, &self.workspace, ids)
    }

    fn recompute(
        &mut self,
        modules: Vec<FileFacts>,
        all: bool,
        mut mdx: Vec<FileId>,
        r: &mut Recorder<'_>,
    ) -> BTreeSet<usize> {
        let ws = &mut self.store.analysis;
        let mut escapes = evaluate::EscapeChanges::default();
        let mut dirty = BTreeSet::new();
        let mut relink = BTreeSet::new();
        let mut reevaluate = BTreeSet::new();
        let edited = modules.len();
        for mut file in modules {
            let id = ws.index.module(&file.path).expect("indexed module");
            let old = &ws.files[id];
            if self.importers.is_some() && !sources(&file).eq(sources(old)) {
                self.importers = None;
            }
            if !all {
                escapes.remove(ws, id);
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
            mdx.extend((0..self.store.records.len()).map(FileId));
            dirty.extend(0..ws.files.len());
        } else if !relink.is_empty() {
            self.store.components.take();
            let importers = self
                .importers
                .get_or_insert_with(|| dependents(&self.workspace, ws, &self.store.records));
            expand(&mut relink, importers);
            // Edited modules already contributed their old edges above.
            for &id in relink.difference(&dirty) {
                escapes.remove(ws, id);
            }
            for &id in &relink {
                mdx.extend_from_slice(&importers[id].mdx);
            }
            dirty.extend(relink);
            mdx.sort_unstable();
            mdx.dedup();
        }
        r.phase("resolve", |_| {
            let imports = mdx_pages(&self.workspace, &self.store.records, mdx);
            ws.relink(&self.workspace, imports, dirty.iter().copied());
        });

        // A consumer can invalidate an imported object's shape by passing it
        // to arbitrary code. Adding or removing that use affects its producer
        // and every other consumer, even when their imports did not change.
        r.phase("escapes", |r| {
            r.count("modules", dirty.len());
            if all {
                evaluate::rebuild_escapes(ws);
            } else {
                escapes.apply(ws, &dirty, &mut reevaluate);
            }
        });
        if !reevaluate.is_empty() {
            let importers = self
                .importers
                .get_or_insert_with(|| dependents(&self.workspace, ws, &self.store.records));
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
        r.phase("evaluate", |_| evaluate::selected(ws, &mask));
        dirty
    }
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
    mdx: Vec<FileId>,
}

// Include module edges even if an individual export was missing, cyclic or
// ambiguous. An edit can turn any of those lookups into a valid binding.
fn dependents(
    workspace: &Workspace,
    ws: &WorkspaceAnalysis,
    pages: &[FileRecord],
) -> Vec<Importers> {
    let mut resolver = ModuleResolver::new(workspace, &ws.import_aliases, &ws.index);
    let mut importers: Vec<_> = ws.files.iter().map(|_| Importers::default()).collect();
    for (id, file) in ws.files.iter().enumerate() {
        for source in sources(file) {
            if let Ok(target) = resolver.resolve_module(&file.path, source) {
                importers[target.0].modules.push(id);
            }
        }
    }
    for (id, path, imports) in mdx_pages(workspace, pages, (0..pages.len()).map(FileId)) {
        for import in imports {
            if let Ok(target) = resolver.resolve_module(path, &import.source) {
                importers[target.0].mdx.push(id);
            }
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

fn modules(app: &App) -> impl Iterator<Item = &WorkspaceFile> {
    app.files.iter().filter(|file| {
        matches!(
            file.kind,
            WorkspaceFileKind::Component | WorkspaceFileKind::Astro
        )
    })
}

fn same_modules(a: &Workspace, b: &Workspace) -> bool {
    a.apps.len() == b.apps.len()
        && a.apps
            .iter()
            .zip(&b.apps)
            .all(|(x, y)| x.relative_root == y.relative_root && modules(x).eq(modules(y)))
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

#[test]
fn matches_lean_importer_closure() {
    // Each row fixes the six edges between distinct modules. Also exercise
    // every self-loop combination and duplicate imports of each target.
    let mut graphs = 0;
    for line in include_str!("incremental.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("graph "))
    {
        let mut row = line.split_whitespace().map(|s| s.parse::<usize>().unwrap());
        let mask = row.next().unwrap();
        assert_eq!(mask, graphs);
        let expected: [usize; 8] = row.collect::<Vec<_>>().try_into().unwrap();
        for loops in 0..8_usize {
            let mut graph: [Importers; 3] = Default::default();
            let mut edge = 0;
            for (source, users) in graph.iter_mut().enumerate() {
                for target in 0..3 {
                    let present = if source == target {
                        loops & (1 << source) != 0
                    } else {
                        let present = mask & (1 << edge) != 0;
                        edge += 1;
                        present
                    };
                    if present {
                        users.modules.extend([target, target]);
                    }
                }
            }
            for (seeds, &answer) in expected.iter().enumerate() {
                let mut visited = (0..3).filter(|id| seeds & (1 << id) != 0).collect();
                expand(&mut visited, &graph);
                let actual = visited.iter().fold(0_usize, |bits, id| bits | (1 << id));
                assert_eq!(actual, answer, "graph={mask} loops={loops} seeds={seeds}");
            }
        }
        graphs += 1;
    }
    assert_eq!(graphs, 64);
}
