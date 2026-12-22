//! Resolution of imports and doc links to workspace files: relative paths,
//! tsconfig path aliases, and the extension/index candidate fallback.

use std::path::{Path, PathBuf};

use crate::{astro::LinkTarget, facts::UnknownReason, repo::Workspace};

use super::{
    context::AnalysisContext,
    paths::{
        file_is_in_app, link_resolution_candidates, normalize_relative_path, points_to_asset,
        sanitize_relative_link_target,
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
    fn find_existing_candidate(&self, joined: &Path) -> Option<PathBuf> {
        link_resolution_candidates(joined)
            .into_iter()
            .find(|candidate| self.file_exists(candidate))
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
                self.resolve_relative_doc_path(source_path, clean_target)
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
    pub(crate) fn resolve_relative_doc_path(
        &self,
        source_path: &Path,
        clean_target: &str,
    ) -> Option<PathBuf> {
        let parent_base = source_path
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf();
        let mut bases = vec![parent_base];
        // With directory-format URLs the page itself is a path segment
        // (`plugin/shell.mdx` serves `/plugin/shell/`), so `../opener/` names
        // the sibling page `plugin/opener.mdx`. The trailing-slash convention
        // is invisible to static analysis, so accept either interpretation
        // (sound-first). An `index.*` file's URL is its parent directory,
        // which the first base already covers.
        if source_path.file_stem().is_some_and(|stem| stem != "index") {
            bases.push(source_path.with_extension(""));
        }

        bases.iter().find_map(|base| {
            let joined = normalize_relative_path(&base.join(clean_target));
            self.find_existing_candidate(&joined)
        })
    }
}

pub(crate) struct ModuleResolver<'a> {
    pub(crate) workspace: &'a Workspace,
    pub(crate) import_aliases: &'a [ImportAlias],
    pub(crate) paths: &'a std::collections::HashMap<PathBuf, usize>,
}

impl ModuleResolver<'_> {
    /// Resolve only to indexed source files. Never probe arbitrary import paths.
    pub(crate) fn resolve_module(
        &self,
        from: &Path,
        specifier: &str,
    ) -> Result<PathBuf, UnknownReason> {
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

    fn module_candidate(&self, path: &Path) -> Result<PathBuf, UnknownReason> {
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
                .contains_key(relative)
                .then(|| relative.to_owned())
                .ok_or(UnknownReason::Unresolved);
        }
        for base in [relative.to_owned(), relative.join("index")] {
            let mut candidates = EXTENSIONS.iter().filter_map(|ext| {
                let mut candidate = base.as_os_str().to_os_string();
                candidate.push(".");
                candidate.push(ext);
                let path = PathBuf::from(candidate);
                self.paths.contains_key(path.as_path()).then_some(path)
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
