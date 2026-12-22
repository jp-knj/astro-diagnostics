//! Resolution of imports and doc links to workspace files: relative paths,
//! tsconfig path aliases, and the extension/index candidate fallback.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::{
    astro::LinkTarget,
    facts::{FileId, FileIndex, UnknownReason},
    repo::Workspace,
};

use super::{
    context::AnalysisContext,
    paths::{
        file_is_in_app, normalize_relative_path, points_to_asset, sanitize_relative_link_target,
    },
};

/// One tsconfig path alias, scoped to the app whose tsconfig declared it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportAlias {
    /// App root relative to the workspace (`.` for a root app).
    app_relative_root: PathBuf,
    pattern: String,
    targets: Vec<PathBuf>,
}

impl ImportAlias {
    /// An alias determines which specifiers are local even when none of its
    /// target paths resolve to an indexed file.
    pub(crate) fn same_pattern(&self, other: &Self) -> bool {
        self.app_relative_root == other.app_relative_root && self.pattern == other.pattern
    }

    fn suffix<'a>(&self, from_file: &Path, source: &'a str) -> Option<&'a str> {
        if !file_is_in_app(from_file, &self.app_relative_root) {
            return None;
        }
        match self.pattern.split_once('*') {
            Some((prefix, suffix)) => source.strip_prefix(prefix)?.strip_suffix(suffix),
            None => (self.pattern == source).then_some(""),
        }
    }
}

impl crate::WorkspaceAnalysis {
    /// Whether an import specifier resolves into the project (a relative path or
    /// a configured tsconfig path alias) rather than an npm package.
    pub(crate) fn is_local_import(&self, from_file: &Path, source: &str) -> bool {
        is_relative_import_source(source)
            || self
                .import_aliases
                .iter()
                .any(|alias| alias.suffix(from_file, source).is_some())
    }
}

impl AnalysisContext<'_> {
    /// The first existing workspace file among a joined path's resolution
    /// candidates (verbatim, with a doc extension added, or as `index.*`).
    fn find_existing_candidate(&self, joined: &Path) -> Option<FileId> {
        let exact = self.facts.id(joined);
        if exact.is_some() || joined.extension().is_some() {
            return exact;
        }
        ["md", "mdx", "astro"]
            .into_iter()
            .find_map(|ext| self.facts.id(&joined.with_extension(ext)))
            .or_else(|| {
                ["index.md", "index.mdx", "index.astro"]
                    .into_iter()
                    .find_map(|index| self.facts.id(&joined.join(index)))
            })
    }

    pub(crate) fn resolve_doc_link(&self, source_path: &Path, target: &LinkTarget) -> bool {
        // This rule validates navigation between doc pages. Links to co-located
        // assets (images, media, fonts, downloads) point at real files that
        // aren't indexed as pages, so treat them as resolved rather than broken.
        match target {
            LinkTarget::Relative(raw) => {
                if points_to_asset(raw) {
                    return true;
                }
                let Some(clean_target) = sanitize_relative_link_target(target) else {
                    return true;
                };
                self.resolve_relative_doc(source_path, clean_target)
                    .is_some()
            }
            // Root-absolute links (`/…`) resolve through Astro's build-time
            // routing — redirects, generated routes, integration-injected pages —
            // which static analysis can't see. Flagging them produced almost
            // entirely false positives on real sites, so we don't verify them.
            LinkTarget::Absolute(_) | LinkTarget::Anchor(_) | LinkTarget::External(_) => true,
        }
    }

    /// Resolves a sanitized relative link target to an existing workspace
    /// file, trying the source file's directory first.
    pub(crate) fn resolve_relative_doc(
        &self,
        source_path: &Path,
        clean_target: &str,
    ) -> Option<FileId> {
        let resolve = |base: &Path| {
            let joined = normalize_relative_path(&base.join(clean_target));
            self.find_existing_candidate(&joined)
        };
        let parent = source_path.parent().unwrap_or_else(|| Path::new(""));
        // With directory-format URLs the page itself is a path segment
        // (`plugin/shell.mdx` serves `/plugin/shell/`), so `../opener/` names
        // the sibling page `plugin/opener.mdx`. The trailing-slash convention
        // is invisible to static analysis, so accept either interpretation
        // (sound-first). An `index.*` file's URL is its parent directory,
        // which the first base already covers.
        resolve(parent).or_else(|| {
            if source_path.file_stem()? == "index" {
                return None;
            }
            resolve(&source_path.with_extension(""))
        })
    }
}

type ModuleTarget = Result<FileId, UnknownReason>;

/// One cache per resolution pass. The inventory and alias configuration
/// are fixed for its lifetime, including missing and ambiguous modules.
pub(crate) struct ModuleResolver<'a> {
    workspace: &'a Workspace,
    import_aliases: &'a [ImportAlias],
    pub(crate) paths: &'a FileIndex,
    modules: HashMap<(Option<&'a Path>, &'a str), ModuleTarget>,
}

impl<'a> ModuleResolver<'a> {
    pub(crate) fn new(
        workspace: &'a Workspace,
        import_aliases: &'a [ImportAlias],
        paths: &'a FileIndex,
    ) -> Self {
        Self {
            workspace,
            import_aliases,
            paths,
            modules: HashMap::new(),
        }
    }

    pub(crate) fn resolve_module(&mut self, from: &'a Path, specifier: &'a str) -> ModuleTarget {
        // Only a single app can share aliases across importing directories.
        let scope = if self.workspace.apps.len() == 1 && !specifier.starts_with('.') {
            None
        } else {
            from.parent()
        };
        let key = (scope, specifier);
        if let Some(&target) = self.modules.get(&key) {
            return target;
        }
        let target = self.lookup(from, specifier);
        self.modules.insert(key, target);
        target
    }

    /// Resolve only to indexed source files. Never probe arbitrary import paths.
    fn lookup(&self, from: &Path, specifier: &str) -> ModuleTarget {
        // A Vite query may completely change a module's exports (e.g. ?raw).
        if specifier.contains('?') {
            return Err(UnknownReason::Unresolved);
        }
        if specifier.starts_with("./") || specifier.starts_with("../") {
            let parent = from.parent().ok_or(UnknownReason::Unresolved)?;
            return self.module_candidate(&self.workspace.root.join(parent).join(specifier));
        }
        for alias in self.import_aliases {
            let Some(capture) = alias.suffix(from, specifier) else {
                continue;
            };
            for target in &alias.targets {
                let Some(pattern) = target.to_str() else {
                    continue;
                };
                let path = PathBuf::from(pattern.replacen('*', capture, 1));
                match self.module_candidate(&path) {
                    Err(UnknownReason::Unresolved) => {}
                    result => return result,
                }
            }
        }
        Err(UnknownReason::Unresolved)
    }

    fn module_candidate(&self, path: &Path) -> ModuleTarget {
        const EXTENSIONS: [&str; 6] = ["astro", "tsx", "jsx", "ts", "js", "mjs"];
        let mut clean = PathBuf::new();
        for part in path.components() {
            if part == std::path::Component::ParentDir {
                if !clean.pop() {
                    return Err(UnknownReason::Unresolved);
                }
            } else {
                clean.push(part);
            }
        }
        let path = clean;
        let relative = path
            .strip_prefix(&self.workspace.root)
            .map_err(|_| UnknownReason::Unresolved)?;
        if relative
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTENSIONS.contains(&e))
        {
            return self
                .paths
                .module(relative)
                .map(FileId)
                .ok_or(UnknownReason::Unresolved);
        }
        for base in [relative.to_owned(), relative.join("index")] {
            let mut candidates = EXTENSIONS.iter().filter_map(|ext| {
                let mut candidate = base.as_os_str().to_os_string();
                candidate.push(".");
                candidate.push(ext);
                self.paths.module(Path::new(&candidate)).map(FileId)
            });
            if let Some(first) = candidates.next() {
                return crate::facts::presence::unique_target(1 + candidates.count())
                    .then_some(first)
                    .ok_or(UnknownReason::Ambiguous);
            }
        }
        Err(UnknownReason::Unresolved)
    }
}

fn is_relative_import_source(source: &str) -> bool {
    source.starts_with("./") || source.starts_with("../") || source.starts_with('/')
}

/// Resolve JSONC, baseUrl and inherited paths once per app. Keep locally
/// declared paths useful even when an npm base config is unavailable.
pub(crate) fn collect_import_aliases(workspace: &Workspace) -> Vec<ImportAlias> {
    let resolver = oxc_resolver::Resolver::default();
    let mut aliases = Vec::new();
    for app in &workspace.apps {
        let path = app.root.join("tsconfig.json");
        if !path.is_file() {
            continue;
        }
        let config = resolver.resolve_tsconfig(&path).ok().or_else(|| {
            let source = std::fs::read_to_string(&path).ok()?;
            oxc_resolver::TsConfig::parse(true, &path, &path, source)
                .ok()
                .map(Into::into)
        });
        let Some(config) = config else {
            continue;
        };
        let options = &config.compiler_options;
        let base = app
            .root
            .join(options.base_url.as_deref().unwrap_or_else(|| Path::new("")));
        for (pattern, paths) in options.paths.iter().flatten() {
            if pattern == "*" {
                continue;
            }
            aliases.push(ImportAlias {
                app_relative_root: app.relative_root.clone(),
                pattern: pattern.clone(),
                targets: paths.iter().map(|p| base.join(p)).collect(),
            });
        }
    }
    aliases.sort_by_key(|alias| {
        std::cmp::Reverse((
            usize::from(alias.app_relative_root != Path::new("."))
                * alias.app_relative_root.components().count(),
            alias.pattern.find('*').unwrap_or(usize::MAX),
        ))
    });
    aliases
}
