//! Resolution of imports and doc links to workspace files: relative paths,
//! tsconfig path aliases, and the extension/index candidate fallback.

use std::path::{Path, PathBuf};

use crate::{astro::LinkTarget, repo::Workspace};

use super::{
    context::AnalysisContext,
    paths::{
        file_is_in_app, link_resolution_candidates, normalize_relative_path, points_to_asset,
        sanitize_link_path, sanitize_relative_link_target,
    },
    rules,
};

/// One tsconfig path alias, scoped to the app whose tsconfig declared it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ImportAlias {
    /// App root relative to the workspace (`.` for a root app).
    app_relative_root: PathBuf,
    /// Import-specifier prefix with the `*` stripped (`@/`).
    prefix: String,
    /// Workspace-relative directory the prefix maps to (`src/`).
    target: PathBuf,
}

impl ImportAlias {
    fn suffix<'a>(&self, from_file: &Path, source: &'a str) -> Option<&'a str> {
        let suffix = source.strip_prefix(&self.prefix)?;
        file_is_in_app(from_file, &self.app_relative_root).then_some(suffix)
    }
}

impl AnalysisContext<'_> {
    /// Whether an import specifier resolves into the project (a relative path or
    /// a configured tsconfig path alias) rather than an npm package.
    pub(crate) fn is_local_import(&self, from_file: &Path, source: &str) -> bool {
        is_relative_import_source(source)
            || self
                .import_aliases
                .iter()
                .any(|alias| alias.suffix(from_file, source).is_some())
    }

    /// Resolves an alias import (`@/components/Counter.tsx`) to an existing
    /// workspace file. Every alias whose app contains `from_file` is tried,
    /// most specific app first, so a root app's `@/*` cannot shadow a nested
    /// app's identical alias; the first candidate present in the index wins.
    fn resolve_aliased_component(&self, from_file: &Path, source: &str) -> Option<PathBuf> {
        self.import_aliases.iter().find_map(|alias| {
            let rest = alias.suffix(from_file, source)?;
            let joined = normalize_relative_path(&alias.target.join(rest));
            self.find_existing_candidate(&joined)
        })
    }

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
        if points_to_asset(target.as_str()) {
            return true;
        }
        match target {
            LinkTarget::Relative(_) => {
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

    /// Resolves a component `import` specifier to the workspace file it refers
    /// to. Handles filesystem-relative specifiers (`./`, `../`) and tsconfig
    /// path aliases; bare and namespace imports are non-enumerable here and
    /// yield `None` (the component is then skipped — sound-first).
    pub(crate) fn resolve_local_component(
        &self,
        from_file: &Path,
        source: &str,
    ) -> Option<PathBuf> {
        let clean = sanitize_link_path(source)?;
        if clean.starts_with("./") || clean.starts_with("../") {
            let base_dir = from_file.parent().unwrap_or_else(|| Path::new(""));
            let joined = normalize_relative_path(&base_dir.join(clean));
            return self.find_existing_candidate(&joined);
        }
        self.resolve_aliased_component(from_file, clean)
    }

    /// Whether an imported JSX/TSX component hydrates browser behaviour (hooks,
    /// event handlers, browser globals). Resolution covers relative and alias
    /// imports into the workspace index; anything unresolvable is treated as
    /// non-interactive (sound-first). Results are memoized per component file.
    pub(crate) fn imported_component_is_interactive(
        &self,
        from_file: &Path,
        import_source: &str,
    ) -> bool {
        let Some(clean) = sanitize_link_path(import_source) else {
            return false;
        };
        if !rules::component_interactivity::is_jsx_component_source(clean) {
            return false;
        }
        let Some(path) = self.resolve_local_component(from_file, import_source) else {
            return false;
        };

        let mut memo = self
            .interactivity
            .lock()
            .expect("interactivity memo lock should not be poisoned");
        if let Some(&interactive) = memo.get(&path) {
            return interactive;
        }
        let interactive = self.facts.source(&path).is_some_and(|source| {
            rules::component_interactivity::component_source_is_interactive(source, &path)
        });
        memo.insert(path, interactive);
        interactive
    }
}

fn is_relative_import_source(source: &str) -> bool {
    source.starts_with("./") || source.starts_with("../") || source.starts_with('/')
}

/// Reads each app's `tsconfig.json` and returns its `compilerOptions.paths`
/// aliases (e.g. `"@/*": ["./src/*"]` → prefix `@/` mapping to the app's
/// `src/`), scoped to that app. Known gap: `extends` chains are not followed.
pub(super) fn collect_import_aliases(workspace: &Workspace) -> Vec<ImportAlias> {
    let mut aliases = Vec::new();
    // Order apps once. Absolute roots distinguish a root app (`.`) from a
    // direct child, whose relative paths both have one component.
    let mut apps: Vec<_> = workspace.apps.iter().collect();
    apps.sort_by_key(|app| std::cmp::Reverse(app.root.components().count()));
    for app in apps {
        for (key, value) in read_tsconfig_paths(&app.root) {
            let prefix = key.trim_end_matches('*');
            if prefix.is_empty() {
                continue;
            }
            let target_fragment = value.trim_end_matches('*').trim_start_matches("./");
            let target = if app.relative_root == Path::new(".") {
                PathBuf::from(target_fragment)
            } else {
                app.relative_root.join(target_fragment)
            };
            aliases.push(ImportAlias {
                app_relative_root: app.relative_root.clone(),
                prefix: prefix.to_owned(),
                target,
            });
        }
    }
    aliases
}

fn read_tsconfig_paths(app_root: &Path) -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(app_root.join("tsconfig.json")) else {
        return Vec::new();
    };
    let Some(block) = extract_brace_block(&text, "\"paths\"") else {
        return Vec::new();
    };
    object_string_entries(block)
}

/// Returns the `{ … }` substring that follows `needle`, brace-balanced. Tolerates
/// JSONC (comments / trailing commas) since we only scan structure, not values.
fn extract_brace_block<'a>(text: &'a str, needle: &str) -> Option<&'a str> {
    let after = &text[text.find(needle)? + needle.len()..];
    let start = after.find('{')?;
    let bytes = after.as_bytes();
    let mut depth = 0usize;
    for (offset, byte) in bytes.iter().enumerate().skip(start) {
        match byte {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&after[start..=offset]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extracts `"key": <value>` pairs from a JSON object substring, where the
/// interesting value is the first double-quoted string after the colon (either
/// a direct string or the first element of an array). Entries with no string
/// value are skipped.
fn object_string_entries(block: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let bytes = block.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'"' {
            i += 1;
            continue;
        }
        let Some((key, after_key)) = read_quoted(block, i) else {
            break;
        };
        let mut cursor = skip_json_whitespace(bytes, after_key);
        if bytes.get(cursor) != Some(&b':') {
            i = after_key;
            continue;
        }
        cursor = skip_json_whitespace(bytes, cursor + 1);
        if bytes.get(cursor) == Some(&b'[') {
            cursor = skip_json_whitespace(bytes, cursor + 1);
        }
        if bytes.get(cursor) == Some(&b'"') {
            if let Some((value, after_value)) = read_quoted(block, cursor) {
                entries.push((key, value));
                i = after_value;
                continue;
            }
        }
        i = cursor.max(after_key);
    }
    entries
}

/// Reads the `"…"` starting at `start`; returns the content and the index just
/// past the closing quote.
fn read_quoted(block: &str, start: usize) -> Option<(String, usize)> {
    let bytes = block.as_bytes();
    let content_start = start + 1;
    let mut end = content_start;
    while end < bytes.len() && bytes[end] != b'"' {
        end += 1;
    }
    (end < bytes.len()).then(|| (block[content_start..end].to_owned(), end + 1))
}

fn skip_json_whitespace(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}
