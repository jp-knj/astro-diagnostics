//! Resolve imports once, then retain just the evidence consumed by rules.
use super::{rules::component_interactivity, AnalysisContext};
use crate::astro::tree::{AttributeOrSpread, Node};
use crate::astro::{FactKind, Needs};
use oxc_allocator::Allocator;
use oxc_ast::ast::Statement;
use oxc_parser::Parser;
use oxc_span::SourceType;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct ComponentIndex {
    passed: BTreeMap<PathBuf, PassedProps>,
    unknown: BTreeMap<PathBuf, BTreeSet<String>>,
    interactive: BTreeMap<PathBuf, BTreeSet<String>>,
}

#[derive(Default)]
pub(super) struct PassedProps {
    pub names: BTreeSet<Box<str>>,
    pub call_sites: usize,
    uncertain: bool,
}

struct Target {
    path: PathBuf,
    export: String,
}

impl ComponentIndex {
    pub(super) fn build(context: &AnalysisContext<'_>, needs: &Needs) -> Self {
        let mut index = Self::default();
        let props = needs.contains(&FactKind::Props);
        let islands = needs.contains(&FactKind::Interactivity);
        if !props && !islands {
            return index;
        }
        let mut graph = ModuleGraph::default();
        let mut activity = BTreeMap::new();
        for entry in context.all_files() {
            let path = &entry.file.relative_path;
            let tags = entry
                .facts
                .islands
                .iter()
                .map(|tag| tag.component_name.split('.').next().unwrap_or_default())
                .collect::<BTreeSet<_>>();
            let mut targets = BTreeMap::new();
            for import in &entry.facts.imports {
                if !context.is_local_import(path, &import.source) {
                    continue;
                }
                let module = std::cell::OnceCell::new();
                for local in &import.local_names {
                    let exported = match &import.bindings {
                        Some(bindings) => match bindings.get(local) {
                            Some(name) => name.as_ref(),
                            None => continue,
                        },
                        None => "default",
                    };
                    // Static data imports never require opening a barrel. An
                    // escaped component can still invalidate other prop evidence.
                    if !(tags.contains(local.as_ref()) || props && import.escapes.contains(local)) {
                        continue;
                    }
                    let Some(target) = module
                        .get_or_init(|| context.resolve_module(path, &import.source))
                        .as_ref()
                        .and_then(|file| {
                            graph.resolve(context, file, exported, &mut BTreeSet::new())
                        })
                    else {
                        index.unresolved(entry.app_root, &import.source, local, exported);
                        continue;
                    };
                    if props
                        && target.path.extension().is_some_and(|e| e == "astro")
                        && target.export == "default"
                    {
                        if import.escapes.contains(local) {
                            index
                                .passed
                                .entry(target.path.clone())
                                .or_default()
                                .uncertain = true;
                        }
                        targets.insert(local.as_ref(), target.path);
                    } else if islands
                        && component_interactivity::is_jsx_component_source(
                            &target.path.to_string_lossy(),
                        )
                    {
                        let exports = activity.entry(target.path.clone()).or_insert_with(|| {
                            std::fs::read_to_string(context.workspace.root.join(&target.path))
                                .ok()
                                .map(|source| {
                                    component_interactivity::interactive_exports(
                                        &source,
                                        &target.path,
                                    )
                                })
                                .unwrap_or_default()
                        });
                        if target.export == "*" {
                            index
                                .interactive
                                .entry(path.clone())
                                .or_default()
                                .extend(exports.iter().map(|name| format!("{local}.{name}")));
                        } else if exports.contains(&target.export) {
                            index
                                .interactive
                                .entry(path.clone())
                                .or_default()
                                .insert(local.to_string());
                        }
                    }
                }
            }
            if props {
                targets.insert("Astro.self", path.clone());
                index.record(&entry.facts.tree, &targets);
            }
        }
        index
    }

    fn unresolved(&mut self, app: &Path, source: &str, local: &str, exported: &str) {
        let unknown = self.unknown.entry(app.to_owned()).or_default();
        if let Some(stem) = Path::new(source).file_stem().and_then(|s| s.to_str()) {
            unknown.insert(stem.to_owned());
        }
        unknown.insert(local.to_string());
        unknown.insert(exported.to_owned());
    }

    fn record(&mut self, nodes: &[Node], targets: &BTreeMap<&str, PathBuf>) {
        for node in nodes {
            let Node::Element(el) = node else {
                continue;
            };
            if let Some(file) = targets.get(el.name.as_ref()).filter(|_| !el.shadowed) {
                let usage = self.passed.entry(file.clone()).or_default();
                usage.call_sites += 1;
                for attr in &el.attributes {
                    match attr {
                        AttributeOrSpread::Attribute(a) => {
                            usage.names.insert(a.name.clone());
                        }
                        AttributeOrSpread::Shorthand(slot) => {
                            usage.names.insert(slot.raw.trim().into());
                        }
                        AttributeOrSpread::Spread(_) => usage.uncertain = true,
                    }
                }
            }
            self.record(&el.children, targets);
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
        self.passed.get(path).filter(|usage| !usage.uncertain)
    }

    pub(super) fn interactive(&self, from: &Path, name: &str) -> bool {
        self.interactive
            .get(from)
            .is_some_and(|names| names.contains(name))
    }
}

#[derive(Default)]
struct ModuleGraph {
    barrels: BTreeMap<PathBuf, Barrel>,
}

#[derive(Default)]
struct Barrel {
    named: BTreeMap<String, (String, String)>,
    stars: Vec<String>,
}

impl ModuleGraph {
    fn resolve(
        &mut self,
        context: &AnalysisContext<'_>,
        path: &Path,
        name: &str,
        visiting: &mut BTreeSet<PathBuf>,
    ) -> Option<Target> {
        if !matches!(path.extension()?.to_str()?, "js" | "ts" | "mjs") {
            return Some(Target {
                path: path.to_owned(),
                export: name.to_owned(),
            });
        }
        if visiting.len() >= 64 || !visiting.insert(path.to_owned()) {
            return None;
        }
        let barrel = self
            .barrels
            .entry(path.to_owned())
            .or_insert_with(|| Barrel::read(&context.workspace.root.join(path)));
        let edges = if let Some(edge) = barrel.named.get(name) {
            vec![edge.clone()]
        } else if name != "default" {
            barrel
                .stars
                .iter()
                .map(|src| (src.clone(), name.to_owned()))
                .collect()
        } else {
            Vec::new()
        };
        let mut resolved = None;
        for (source, export) in edges {
            if let Some(next) = context.resolve_module(path, &source) {
                if let Some(target) = self.resolve(context, &next, &export, visiting) {
                    if resolved.is_some() {
                        resolved = None;
                        break;
                    }
                    resolved = Some(target);
                }
            }
        }
        visiting.remove(path);
        resolved
    }
}

impl Barrel {
    fn read(path: &Path) -> Self {
        let mut result = Self::default();
        let Ok(source) = std::fs::read_to_string(path) else {
            return result;
        };
        let arena = Allocator::default();
        let parsed = Parser::new(&arena, &source, SourceType::ts()).parse();
        if !parsed.errors.is_empty() {
            return result;
        }
        for stmt in &parsed.program.body {
            match stmt {
                Statement::ExportNamedDeclaration(decl) if !decl.export_kind.is_type() => {
                    let Some(src) = &decl.source else {
                        continue;
                    };
                    for spec in &decl.specifiers {
                        if !spec.export_kind.is_type() {
                            result.named.insert(
                                spec.exported.name().to_string(),
                                (src.value.to_string(), spec.local.name().to_string()),
                            );
                        }
                    }
                }
                Statement::ExportAllDeclaration(decl)
                    if !decl.export_kind.is_type() && decl.exported.is_none() =>
                {
                    result.stars.push(decl.source.value.to_string());
                }
                _ => {}
            }
        }
        result
    }
}
