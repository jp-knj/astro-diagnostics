//! Link only definitions from the source inventory. Never execute project code.
use super::*;
use crate::{
    analysis::resolve::{collect_import_aliases, ImportAlias, ModuleResolver},
    astro::imports::{runtime_imports, ImportFact, RuntimeImport},
    repo::{load_workspace, Workspace},
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::OnceLock,
};

/// Index source files under the discovered Astro apps and link their modules.
/// All paths accepted by the returned snapshot are workspace-relative.
pub fn analyze_workspace(root: &Path) -> Result<WorkspaceAnalysis, Error> {
    let workspace = load_workspace(root)?;
    Ok(crate::astro::collect_source_facts(&workspace))
}

/// Snapshot-local index. Native modules occupy the sorted prefix so the
/// same number indexes source records, module links and evaluated values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct FileId(pub(crate) usize);

#[derive(Debug, Default)]
pub(crate) struct FileIndex {
    paths: HashMap<PathBuf, FileId>,
    modules: usize,
}

impl FileIndex {
    pub(super) fn from_modules(files: &[FileFacts]) -> Self {
        let paths = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), FileId(i)))
            .collect();
        Self {
            paths,
            modules: files.len(),
        }
    }

    pub(crate) fn id(&self, path: &Path) -> Option<FileId> {
        self.paths.get(path).copied()
    }

    pub(crate) fn module(&self, path: &Path) -> Option<usize> {
        self.id(path).map(|id| id.0).filter(|&id| id < self.modules)
    }

    pub(crate) fn register(&mut self, path: &Path) -> FileId {
        let next = FileId(self.paths.len());
        *self.paths.entry(path.into()).or_insert(next)
    }

    pub(crate) fn reserve(&mut self, count: usize) {
        self.paths.reserve(count - self.modules);
    }
}

type Target = Result<Resolution, UnknownReason>;
type MdxTarget = Result<(FileId, Span), UnknownReason>;

#[derive(Debug, Default)]
pub(super) struct FileLinks {
    pub(super) targets: BTreeMap<Span, Target>,
    pub(super) members: BTreeMap<Span, BTreeMap<String, Target>>,
}

#[derive(Debug, Default)]
pub struct WorkspaceAnalysis {
    pub(crate) import_aliases: Vec<ImportAlias>,
    // Files, link tables and evaluation caches share the same snapshot-local
    // file numbers. Iterate the sorted files for deterministic source order.
    pub(crate) files: Vec<FileFacts>,
    // Lowered expressions are working state, separate from the public facts.
    // Sessions keep them for relinking namespace members and reevaluation.
    pub(super) recipes: Vec<BTreeMap<Span, evaluate::Expr>>,
    pub(super) escapes: evaluate::EscapeIndex,
    pub(crate) index: FileIndex,
    pub(super) links: Vec<FileLinks>,
    // One slot per runtime binding or static namespace member. External imports have no target,
    // while failed local lookups retain the reason for conservative diagnostics.
    mdx_imports: Vec<Box<[Option<MdxTarget>]>>,
    references: OnceLock<HashMap<Location, Vec<Location>>>,
    callers: OnceLock<HashMap<Location, Vec<(usize, usize)>>>,
}

impl WorkspaceAnalysis {
    pub(crate) fn from_files(mut files: Vec<FileFacts>) -> Self {
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let links = files.iter().map(|_| FileLinks::default()).collect();
        let recipes = files
            .iter_mut()
            .map(|f| std::mem::take(&mut f.recipes))
            .collect();
        Self {
            index: FileIndex::from_modules(&files),
            files,
            recipes,
            links,
            ..Self::default()
        }
    }

    /// Module IDs and resolution inputs are unchanged. Only the owners of
    /// MDX import lists may have moved. Their targets still use module IDs.
    pub(super) fn replace_page_index(&mut self, index: FileIndex) {
        if !self.mdx_imports.is_empty() {
            let mut imports = Vec::with_capacity(index.paths.len());
            imports.resize_with(index.paths.len(), Box::default);
            for (path, old) in &self.index.paths {
                let links = &mut self.mdx_imports[old.0];
                if !links.is_empty() {
                    if let Some(new) = index.id(path) {
                        imports[new.0] = std::mem::take(links);
                    }
                }
            }
            self.mdx_imports = imports;
        }
        self.index = index;
    }
    pub(crate) fn discard_update_state(&mut self) {
        use rayon::prelude::*;
        let recipes = std::mem::take(&mut self.recipes);
        if parallel_batch(recipes.len()) {
            recipes.into_par_iter().for_each(drop);
        }
        self.escapes = evaluate::EscapeIndex::default();
    }
    pub(crate) fn release(mut self) {
        use rayon::prelude::*;
        if parallel_batch(self.files.len()) {
            if !self.recipes.is_empty() {
                self.discard_update_state();
            }
            self.files.into_par_iter().zip_eq(self.links).for_each(drop);
        }
    }
    pub fn files(&self) -> impl Iterator<Item = &FileFacts> {
        self.files.iter()
    }
    pub fn file(&self, path: &Path) -> Option<&FileFacts> {
        Some(&self.files[self.index.module(path)?])
    }
    /// Resolve an identifier, import binding, named export or opening tag name.
    pub fn resolve(&self, path: &Path, span: Span) -> Result<&Resolution, UnknownReason> {
        let id = self.index.module(path).ok_or(UnknownReason::Unresolved)?;
        self.resolve_id(FileId(id), span)
    }
    pub(crate) fn resolve_id(&self, id: FileId, span: Span) -> Result<&Resolution, UnknownReason> {
        self.links[id.0]
            .targets
            .get(&span)
            .ok_or(UnknownReason::Unresolved)?
            .as_ref()
            .map_err(|r| *r)
    }
    pub fn value(&self, path: &Path, span: Span) -> Option<&StaticValue> {
        let file = self.file(path)?;
        file.value(span).or_else(|| {
            let target = &self.resolve(path, span).ok()?.definition;
            self.file(&target.path)?.value(target.span)
        })
    }
    /// Resolved references in path and span order. Built on the first query.
    pub fn references_to(&self, target: &Location) -> impl Iterator<Item = &Location> {
        let index = self.references.get_or_init(|| {
            let mut index = HashMap::<Location, Vec<Location>>::new();
            for (file, links) in self.files.iter().zip(&self.links) {
                for (&span, result) in &links.targets {
                    let Ok(res) = result else { continue };
                    let def = &res.definition;
                    if span != def.span || file.path != def.path {
                        index.entry(def.clone()).or_default().push(Location {
                            path: file.path.clone(),
                            span,
                        });
                    }
                }
            }
            index
        });
        index.get(target).into_iter().flatten()
    }
    /// Component uses in source order. Cache only file and element IDs.
    pub fn callers(&self, target: &Location) -> impl Iterator<Item = (&Path, &ElementFact)> {
        let index = self.callers.get_or_init(|| {
            let mut index = HashMap::<Location, Vec<(usize, usize)>>::new();
            for (id, (file, links)) in self.files.iter().zip(&self.links).enumerate() {
                for el in &file.elements {
                    if let Some(Ok(res)) = links.targets.get(&el.name_span) {
                        index
                            .entry(res.definition.clone())
                            .or_default()
                            .push((id, el.id));
                    }
                }
            }
            index
        });
        index.get(target).into_iter().flatten().map(|&(id, el)| {
            let file = &self.files[id];
            (file.path.as_path(), &file.elements[el])
        })
    }
    pub(crate) fn local_mdx_imports<'a>(
        &'a self,
        id: FileId,
        imports: &'a [ImportFact],
    ) -> impl Iterator<Item = (RuntimeImport<'a>, MdxTarget)> {
        let targets = self.mdx_imports.get(id.0).map_or(&[][..], AsRef::as_ref);
        debug_assert_eq!(runtime_imports(imports).count(), targets.len());
        runtime_imports(imports)
            .zip(targets)
            .filter_map(|(import, &target)| target.map(|result| (import, result)))
    }

    pub(crate) fn link<'a>(
        &mut self,
        workspace: &Workspace,
        mdx: impl Iterator<Item = (FileId, &'a Path, &'a [ImportFact])>,
        r: &mut crate::profile::Recorder<'_>,
    ) {
        r.phase("resolve", |_| {
            self.import_aliases = collect_import_aliases(workspace);
            self.relink(workspace, mdx, 0..self.files.len());
        });
        r.phase("evaluate", |r| {
            r.count("evaluated", self.files.len());
            evaluate::workspace(self);
        });
    }

    pub(super) fn relink<'a>(
        &mut self,
        workspace: &Workspace,
        mdx: impl Iterator<Item = (FileId, &'a Path, &'a [ImportFact])>,
        ids: impl Iterator<Item = usize>,
    ) {
        self.references.take();
        self.callers.take();
        let resolver = ModuleResolver::new(workspace, &self.import_aliases, &self.index);
        let mut linker = Linker {
            files: &self.files,
            resolver,
            cache: HashMap::new(),
            defaults: HashMap::new(),
            visiting: BTreeSet::new(),
        };
        for (id, path, imports) in mdx {
            if self.mdx_imports.is_empty() {
                self.mdx_imports
                    .resize_with(self.index.paths.len(), Box::default);
            }
            self.mdx_imports[id.0] = runtime_imports(imports)
                .map(|import| {
                    self.is_local_import(path, import.source)
                        .then(|| linker.mdx_target(path, import.source, import.exported))
                })
                .collect();
        }
        for id in ids {
            let f = &self.files[id];
            let links = &mut self.links[id];
            links.targets.clear();
            links.members.clear();
            let path = &f.path;
            let site = |span| Location {
                path: path.clone(),
                span,
            };
            for decl in &f.module.declarations {
                links.targets.insert(
                    decl.span,
                    Ok(Resolution {
                        definition: site(decl.span),
                        via: vec![],
                    }),
                );
            }
            for import in &f.module.imports {
                for b in &import.bindings {
                    let target = if b.type_only {
                        Err(UnknownReason::Unresolved)
                    } else {
                        linker.import(path, &import.source, &b.exported)
                    };
                    links.targets.insert(b.span, via(target, site(b.span)));
                }
            }
            if f.astro.is_some() {
                links
                    .targets
                    .insert(Span::empty(0), linker.resolve(FileId(id), "default"));
            }
            for export in &f.module.exports {
                // An export-star span stands for several distinct definitions.
                if !export.type_only && export.name != "*" {
                    links
                        .targets
                        .entry(export.span)
                        .or_insert_with(|| linker.resolve(FileId(id), &export.name));
                }
            }
            for r in &f.module.references {
                if let Some(binding) = r.binding {
                    let target = links
                        .targets
                        .get(&binding)
                        .cloned()
                        .unwrap_or(Err(UnknownReason::Unresolved));
                    links.targets.insert(r.span, target);
                }
            }
            let mut members = BTreeSet::new();
            for expr in self.recipes[id].values() {
                expr.members(&mut members);
            }
            for e in &f.elements {
                if let (Some(binding), Some((_, member))) = (e.binding, e.name.split_once('.')) {
                    members.insert((binding, member.to_owned()));
                }
            }
            for (binding, name) in members {
                let origin = site(binding);
                if let Some(target) =
                    linker.namespace_member(&origin, links.targets.get(&binding), &name)
                {
                    links
                        .members
                        .entry(binding)
                        .or_default()
                        .insert(name, target);
                }
            }
            resolve_elements(f, links);
        }
    }
}

fn resolve_elements(f: &FileFacts, links: &mut FileLinks) {
    for e in &f.elements {
        let result = if e.name == "Astro.self" && f.astro.is_some() {
            Ok(Resolution {
                definition: Location {
                    path: f.path.clone(),
                    span: Span::empty(0),
                },
                via: vec![],
            })
        } else if let Some(binding) = e.binding {
            if let Some((_, member)) = e.name.split_once('.') {
                links
                    .members
                    .get(&binding)
                    .and_then(|m| m.get(member))
                    .cloned()
                    .unwrap_or(Err(UnknownReason::Unresolved))
            } else {
                links
                    .targets
                    .get(&binding)
                    .cloned()
                    .unwrap_or(Err(UnknownReason::Unresolved))
            }
        } else {
            continue;
        };
        links.targets.insert(e.name_span, result);
    }
}

fn via(target: Target, location: Location) -> Target {
    target.map(|mut t| {
        t.via.insert(0, location);
        t
    })
}

struct Linker<'a> {
    files: &'a [FileFacts],
    resolver: ModuleResolver<'a>,
    cache: HashMap<(FileId, String), Target>,
    defaults: HashMap<FileId, MdxTarget>,
    visiting: BTreeSet<(FileId, String)>,
}

impl<'a> Linker<'a> {
    fn file(&self, path: &Path) -> Option<&'a FileFacts> {
        Some(&self.files[self.resolver.paths.module(path)?])
    }

    // Member access on ordinary imported constants stays in the evaluator.
    // Only a namespace import or namespace export can introduce a module edge.
    fn namespace_member(
        &mut self,
        site: &Location,
        binding: Option<&Target>,
        name: &str,
    ) -> Option<Target> {
        let file = self.file(&site.path)?;
        if let Some(i) = file.module.imports.iter().find(|i| {
            i.bindings
                .iter()
                .any(|b| !b.type_only && b.span == site.span && b.exported == "*")
        }) {
            return Some(via(self.import(&file.path, &i.source, name), site.clone()));
        }
        let binding = binding?.as_ref().ok()?;
        let def = &binding.definition;
        let file = self.file(&def.path)?;
        let source = file
            .module
            .exports
            .iter()
            .find(|e| e.span == def.span && e.local == "*" && e.name != "*")?
            .source
            .as_ref()?;
        let mut result = via(self.import(&file.path, source, name), def.clone());
        if let Ok(resolution) = &mut result {
            resolution.via.splice(0..0, binding.via.iter().cloned());
        }
        Some(result)
    }

    // MDX consumers only need the definition, not the full re-export chain.
    fn mdx_target(&mut self, path: &'a Path, source: &'a str, exported: &str) -> MdxTarget {
        let module = self.resolver.resolve_module(path, source)?;
        // The compact cache is only for default imports. Named exports use
        // resolve's (module, export name) cache.
        if exported == "default" {
            if let Some(&target) = self.defaults.get(&module) {
                return target;
            }
        }
        let target = self.resolve(module, exported).map(|r| {
            let def = r.definition;
            (
                self.resolver
                    .paths
                    .id(&def.path)
                    .expect("linked definition"),
                def.span,
            )
        });
        if exported == "default"
            && !matches!(target, Err(UnknownReason::Cycle | UnknownReason::Limit))
        {
            self.defaults.insert(module, target);
        }
        target
    }

    fn import(&mut self, path: &'a Path, source: &'a str, name: &str) -> Target {
        let next = self.resolver.resolve_module(path, source)?;
        self.resolve(next, name)
    }
    fn resolve(&mut self, id: FileId, name: &str) -> Target {
        let key = (id, name.to_owned());
        if let Some(target) = self.cache.get(&key) {
            return target.clone();
        }
        if self.visiting.len() >= 64 {
            return Err(UnknownReason::Limit);
        }
        if !self.visiting.insert(key.clone()) {
            return Err(UnknownReason::Cycle);
        }
        let result = self.find(id, name);
        self.visiting.remove(&key);
        if !matches!(result, Err(UnknownReason::Cycle | UnknownReason::Limit)) {
            self.cache.insert(key, result.clone());
        }
        result
    }
    fn find(&mut self, id: FileId, name: &str) -> Target {
        let file = &self.files[id.0];
        let path = &file.path;
        if !file.server_complete() {
            return Err(if file.is_readable() {
                UnknownReason::Syntax
            } else {
                UnknownReason::Unreadable
            });
        }
        let site = |span| Location {
            path: path.to_owned(),
            span,
        };
        let local = |span| {
            Ok(Resolution {
                definition: site(span),
                via: vec![],
            })
        };
        if file.astro.is_some() && name == "default" {
            return local(Span::empty(0));
        }
        let m = &file.module;
        if let Some(e) = m
            .exports
            .iter()
            .find(|e| !e.type_only && e.name == name && name != "*")
        {
            if e.local == "*" {
                return local(e.span);
            }
            if let Some(src) = &e.source {
                return via(self.import(path, src, &e.local), site(e.span));
            }
            if e.local == "default" {
                return local(e.span);
            }
            for import in &m.imports {
                if let Some(b) = import
                    .bindings
                    .iter()
                    .find(|b| b.name == e.local && !b.type_only)
                {
                    return via(
                        via(self.import(path, &import.source, &b.exported), site(b.span)),
                        site(e.span),
                    );
                }
            }
            let decl = m
                .declarations
                .iter()
                .find(|d| d.root && d.name == e.local)
                .ok_or(UnknownReason::Unresolved)?;
            return local(decl.span);
        }
        if name == "default" || name == "*" {
            return Err(UnknownReason::Unresolved);
        }
        let mut found: Option<Resolution> = None;
        let mut failure = None;
        for edge in m.exports.iter().filter(|e| e.name == "*" && !e.type_only) {
            let Some(src) = &edge.source else { continue };
            let next = self.resolver.resolve_module(path, src)?;
            match via(self.resolve(next, name), site(edge.span)) {
                Ok(target) => {
                    if found
                        .as_ref()
                        .is_some_and(|prev| prev.definition != target.definition)
                    {
                        return Err(UnknownReason::Ambiguous);
                    }
                    found = Some(target);
                }
                Err(UnknownReason::Unresolved) => {}
                Err(reason) => failure = Some(reason),
            }
        }
        if let Some(reason) = failure {
            return Err(reason);
        }
        found.ok_or(UnknownReason::Unresolved)
    }
}

#[test]
fn matches_lean_inventory_owners() {
    fn populate(index: &mut FileIndex, mask: usize) {
        for (bit, path) in ["a.mdx", "banner.svg", "b.mdx"].into_iter().enumerate() {
            if mask & (1 << bit) != 0 {
                index.register(Path::new(path));
            }
        }
    }

    let mut cases = 0;
    for line in include_str!("incremental.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("index "))
    {
        let mut fields = line.split_whitespace();
        let mut ws = WorkspaceAnalysis::from_files(
            ["b.ts", "a.ts"]
                .map(|name| extract::empty(Path::new(name), ""))
                .into(),
        );
        populate(&mut ws.index, fields.next().unwrap().parse().unwrap());
        let mut next = FileIndex::from_modules(&ws.files);
        populate(&mut next, fields.next().unwrap().parse().unwrap());
        let owners: Vec<_> = fields
            .map(|field| match field {
                "-" => None,
                id => Some(FileId(id.parse().unwrap())),
            })
            .collect();
        assert_eq!(next.paths.len(), owners.len());

        // Tag each import with its old owner's slot so a move to the
        // wrong page is observable even when the targets are identical.
        ws.mdx_imports
            .resize_with(ws.index.paths.len(), Box::default);
        for (path, id) in &ws.index.paths {
            if path.extension().is_some_and(|ext| ext == "mdx") {
                ws.mdx_imports[id.0] = Box::new([Some(Ok((FileId(1), Span::empty(id.0))))]);
            }
        }
        for (path, id) in &next.paths {
            assert_eq!(ws.index.id(path), owners[id.0], "{line} {path:?}");
        }
        ws.replace_page_index(next);
        assert_eq!(ws.index.module(Path::new("a.ts")), Some(0));
        assert_eq!(ws.index.module(Path::new("b.ts")), Some(1));
        assert_eq!(ws.mdx_imports.len(), owners.len());
        for (path, id) in &ws.index.paths {
            let links = &ws.mdx_imports[id.0];
            if id.0 >= 2 {
                assert_eq!(ws.index.module(path), None);
            }
            if let Some(old) =
                owners[id.0].filter(|_| path.extension().is_some_and(|ext| ext == "mdx"))
            {
                assert_eq!(
                    &**links,
                    &[Some(Ok((FileId(1), Span::empty(old.0))))],
                    "{line}"
                );
            } else {
                assert!(links.is_empty(), "{line} {path:?}");
            }
        }
        cases += 1;
    }
    assert_eq!(cases, 64);
}
