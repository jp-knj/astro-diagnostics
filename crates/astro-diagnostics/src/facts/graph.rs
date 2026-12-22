//! Link only definitions from the source inventory. Never execute project code.
use super::*;
use crate::{
    analysis::resolve::{collect_import_aliases, ImportAlias, ModuleResolver},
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
    pub(super) mdx_imports: HashMap<FileId, HashMap<String, Target>>,
    references: OnceLock<HashMap<Location, Vec<Location>>>,
    callers: OnceLock<HashMap<Location, Vec<(usize, usize)>>>,
}

impl WorkspaceAnalysis {
    pub(crate) fn from_files(mut files: Vec<FileFacts>) -> Self {
        files.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        let paths = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), FileId(i)))
            .collect();
        let links = files.iter().map(|_| FileLinks::default()).collect();
        let recipes = files
            .iter_mut()
            .map(|f| std::mem::take(&mut f.recipes))
            .collect();
        Self {
            index: FileIndex {
                paths,
                modules: files.len(),
            },
            files,
            recipes,
            links,
            ..Self::default()
        }
    }
    pub(crate) fn discard_update_state(&mut self) {
        self.recipes = Vec::new();
        self.escapes = evaluate::EscapeIndex::default();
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
        self.links[id]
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
    /// Missing entries are external imports. Keep failed local lookups so
    /// component rules can still account for unresolved bindings.
    pub(crate) fn mdx_import(&self, id: FileId, source: &str) -> Option<&Target> {
        self.mdx_imports.get(&id)?.get(source)
    }
    pub(crate) fn link<'a>(
        &mut self,
        workspace: &Workspace,
        mdx: impl Iterator<Item = (FileId, &'a Path, &'a str)>,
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
        mdx: impl Iterator<Item = (FileId, &'a Path, &'a str)>,
        ids: impl Iterator<Item = usize>,
    ) {
        self.references.take();
        self.callers.take();
        let resolver = ModuleResolver {
            workspace,
            import_aliases: &self.import_aliases,
            paths: &self.index,
        };
        let mut linker = Linker {
            files: &self.files,
            resolver,
            cache: HashMap::new(),
            mdx_aliases: HashMap::new(),
            visiting: BTreeSet::new(),
        };
        for (id, path, source) in mdx {
            if !self.is_local_import(path, source) {
                continue;
            }
            let target = linker.mdx_default(path, source);
            self.mdx_imports
                .entry(id)
                .or_default()
                .insert(source.to_owned(), target);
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
                    .insert(Span::empty(0), linker.resolve(path, "default"));
            }
            for export in &f.module.exports {
                // An export-star span stands for several distinct definitions.
                if !export.type_only && export.name != "*" {
                    links
                        .targets
                        .entry(export.span)
                        .or_insert_with(|| linker.resolve(path, &export.name));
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
    cache: HashMap<(PathBuf, String), Target>,
    mdx_aliases: HashMap<String, Target>,
    visiting: BTreeSet<(PathBuf, String)>,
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
        let module = &self.file(&site.path)?.module;
        if let Some(i) = module.imports.iter().find(|i| {
            i.bindings
                .iter()
                .any(|b| !b.type_only && b.span == site.span && b.exported == "*")
        }) {
            return Some(via(self.import(&site.path, &i.source, name), site.clone()));
        }
        let binding = binding?.as_ref().ok()?;
        let def = &binding.definition;
        let source = self
            .file(&def.path)?
            .module
            .exports
            .iter()
            .find(|e| e.span == def.span && e.local == "*" && e.name != "*")?
            .source
            .as_ref()?;
        let mut result = via(self.import(&def.path, source, name), def.clone());
        if let Ok(resolution) = &mut result {
            resolution.via.splice(0..0, binding.via.iter().cloned());
        }
        Some(result)
    }

    // Only a single app can share aliases by specifier alone. Relative
    // imports still depend on the page directory. Keep this cache local
    // to one link pass so edits and config changes invalidate it.
    fn mdx_default(&mut self, path: &Path, source: &str) -> Target {
        if self.resolver.workspace.apps.len() != 1 || source.starts_with('.') {
            return self.import(path, source, "default");
        }
        if let Some(target) = self.mdx_aliases.get(source) {
            return target.clone();
        }
        let target = self.import(path, source, "default");
        if !matches!(target, Err(UnknownReason::Cycle | UnknownReason::Limit)) {
            self.mdx_aliases.insert(source.to_owned(), target.clone());
        }
        target
    }

    fn import(&mut self, path: &Path, source: &str, name: &str) -> Target {
        let next = self.resolver.resolve_module(path, source)?;
        self.resolve(&next, name)
    }
    fn resolve(&mut self, path: &Path, name: &str) -> Target {
        let key = (path.to_path_buf(), name.to_owned());
        if let Some(target) = self.cache.get(&key) {
            return target.clone();
        }
        if self.visiting.len() >= 64 {
            return Err(UnknownReason::Limit);
        }
        if !self.visiting.insert(key.clone()) {
            return Err(UnknownReason::Cycle);
        }
        let result = self.find(path, name);
        self.visiting.remove(&key);
        if !matches!(result, Err(UnknownReason::Cycle | UnknownReason::Limit)) {
            self.cache.insert(key, result.clone());
        }
        result
    }
    fn find(&mut self, path: &Path, name: &str) -> Target {
        let file = self.file(path).ok_or(UnknownReason::Unresolved)?;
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
            match via(self.resolve(&next, name), site(edge.span)) {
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
