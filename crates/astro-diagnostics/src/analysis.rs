//! Rule execution over typed workspace facts.

mod rules;

use std::{
    collections::BTreeSet,
    ffi::OsStr,
    path::{Component, Path, PathBuf},
};

use glob::Pattern;

use crate::{
    astro::{Facts, FactsStore, LinkTarget},
    config::Thresholds,
    repo::{App, Workspace, WorkspaceFile, WorkspaceFileKind},
    AppSummary, CheckOptions, Diagnostic, Error, RuleFilter, RuleId, WorkspaceSummary,
};

pub(crate) struct AnalysisContext<'a> {
    workspace: &'a Workspace,
    facts: &'a FactsStore,
    rule_filter: &'a RuleFilter,
    include_patterns: Vec<Pattern>,
    exclude_patterns: Vec<Pattern>,
    indexed_files: BTreeSet<PathBuf>,
    /// tsconfig `compilerOptions.paths` aliases (`@/*` → `./src/*`), used both
    /// to tell local component imports from npm packages and to resolve
    /// alias-imported components to workspace files.
    import_aliases: Vec<ImportAlias>,
    thresholds: Thresholds,
    /// Compiled `[[overrides]]`: path-scoped rule suppression.
    overrides: Vec<CompiledOverride>,
    /// Per-app statically-known routes, keyed by the app's relative root.
    route_indexes: Vec<(PathBuf, RouteIndex)>,
    /// Shared per-run memo of "is this JSX/TSX component interactive?"
    /// (biome-parses the component source once per workspace, not per rule).
    interactivity: std::sync::Mutex<std::collections::BTreeMap<PathBuf, bool>>,
}

struct CompiledOverride {
    paths: Vec<Pattern>,
    disabled_rules: Vec<RuleId>,
}

/// Statically enumerable routes of one app. `complete` is the sound-first
/// gate: absolute links are only verified when every route the site can serve
/// is visible to static analysis.
#[derive(Debug)]
struct RouteIndex {
    complete: bool,
    /// Extension-stripped page routes (`/guides/setup`) plus `public/` files
    /// verbatim (`/robots.txt`). No trailing slashes except the root `/`.
    static_routes: BTreeSet<String>,
    /// Route prefixes owned by dynamic pages (`[slug]`, `[...rest]`), with a
    /// trailing `/` (`/blog/`); `/` when the dynamic segment is top-level.
    dynamic_prefixes: Vec<String>,
}

/// One tsconfig path alias, scoped to the app whose tsconfig declared it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ImportAlias {
    /// App root relative to the workspace (`.` for a root app).
    app_relative_root: PathBuf,
    /// Import-specifier prefix with the `*` stripped (`@/`).
    prefix: String,
    /// Workspace-relative directory the prefix maps to (`src/`).
    target: PathBuf,
}

pub(crate) struct AnalyzedFile<'a> {
    pub file: &'a WorkspaceFile,
    pub facts: &'a Facts,
    pub source: &'a str,
}

pub(crate) trait Rule: Sync {
    fn kind(&self) -> RuleKind;
    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic>;

    /// Stable rule id (CLI flags, JSON, fingerprints); defaulted from `kind()`.
    fn id(&self) -> &'static str {
        self.kind().id()
    }
}

/// Declares [`RuleKind`] from one entry per rule: the enum variant, `ALL`,
/// `id`, and `description` are generated together, so a rule cannot appear in
/// one and be silently missing from another. Adding a rule here without wiring
/// its singleton in [`rule_instance`] is a compile error (exhaustive match).
macro_rules! declare_rule_kinds {
    ($($variant:ident => $id:literal, $description:literal;)+) => {
        /// Every rule the analysis layer ships.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum RuleKind {
            $($variant,)+
        }

        impl RuleKind {
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant,)+];

            pub(crate) fn id(self) -> &'static str {
                match self {
                    $(Self::$variant => $id,)+
                }
            }

            pub(crate) fn description(self) -> &'static str {
                match self {
                    $(Self::$variant => $description,)+
                }
            }
        }
    };
}

declare_rule_kinds! {
    FrontmatterMissingTitle => "frontmatter-missing-title",
        "Content page is missing a `title` value in frontmatter.";
    BrokenRelativeLink => "broken-relative-link",
        "Markdown link points at a relative path that does not exist.";
    IslandWithoutClientDirective => "island-without-client-directive",
        "Imported JSX/TSX island is rendered without a `client:*` directive.";
    TooManyHydratedIslands => "too-many-hydrated-islands",
        "Page hydrates more islands than the recommended budget.";
    ClientLoadOveruse => "client-load-overuse",
        "Page uses `client:load` for more components than recommended; prefer \
         `client:idle` or `client:visible` where possible.";
    ImageMissingDimensions => "image-missing-dimensions",
        "`<img>` tag is missing explicit `width` and/or `height` attributes; \
         contributes to Cumulative Layout Shift (CLS).";
    OversizedFrontmatter => "oversized-frontmatter",
        "Content page frontmatter has grown past the recommended size.";
    UnusedLocalImport => "unused-local-import",
        "Local component/module import is never used in the file.";
    ImageMissingAltText => "image-missing-alt-text",
        "`<img>` tag is missing non-empty alt text.";
    HeadingLevelSkipped => "heading-level-skipped",
        "Heading hierarchy skips a level (for example h1 followed by h3).";
    DuplicateFrontmatterTitle => "duplicate-frontmatter-title",
        "Two or more pages share the same `title` value in frontmatter.";
    UnusedComponentProp => "unused-component-prop",
        "A component declares a prop that no call site in the workspace ever passes.";
    BrokenAbsoluteLink => "broken-absolute-link",
        "Absolute link does not match any statically known page route. Only \
         checked when the app's routes are fully enumerable (no content \
         collections, redirects, integrations, i18n, or base path).";
    ParseRecoveryWarning => "parse-warning",
        "The parser recovered from malformed syntax (unclosed element, stray \
         closing tag, or invalid frontmatter); analysis of this file may be \
         incomplete.";
}

impl RuleKind {
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.id() == id)
    }
}

/// Singleton per rule kind; the exhaustive match makes missing wiring a compile error.
fn rule_instance(kind: RuleKind) -> &'static dyn Rule {
    match kind {
        RuleKind::FrontmatterMissingTitle => &rules::FRONTMATTER_MISSING_TITLE_RULE,
        RuleKind::BrokenRelativeLink => &rules::BROKEN_RELATIVE_LINK_RULE,
        RuleKind::IslandWithoutClientDirective => &rules::ISLAND_WITHOUT_CLIENT_DIRECTIVE_RULE,
        RuleKind::TooManyHydratedIslands => &rules::TOO_MANY_HYDRATED_ISLANDS_RULE,
        RuleKind::ClientLoadOveruse => &rules::CLIENT_LOAD_OVERUSE_RULE,
        RuleKind::ImageMissingDimensions => &rules::IMAGE_MISSING_DIMENSIONS_RULE,
        RuleKind::OversizedFrontmatter => &rules::OVERSIZED_FRONTMATTER_RULE,
        RuleKind::UnusedLocalImport => &rules::UNUSED_LOCAL_IMPORT_RULE,
        RuleKind::ImageMissingAltText => &rules::IMAGE_MISSING_ALT_TEXT_RULE,
        RuleKind::HeadingLevelSkipped => &rules::HEADING_LEVEL_SKIPPED_RULE,
        RuleKind::DuplicateFrontmatterTitle => &rules::DUPLICATE_FRONTMATTER_TITLE_RULE,
        RuleKind::UnusedComponentProp => &rules::UNUSED_COMPONENT_PROP_RULE,
        RuleKind::BrokenAbsoluteLink => &rules::BROKEN_ABSOLUTE_LINK_RULE,
        RuleKind::ParseRecoveryWarning => &rules::PARSE_RECOVERY_WARNING_RULE,
    }
}

pub(crate) fn build_context<'a>(
    workspace: &'a Workspace,
    facts: &'a FactsStore,
    options: &'a CheckOptions,
) -> Result<AnalysisContext<'a>, Error> {
    let include_patterns = compile_patterns(&options.include)?;
    let exclude_patterns = compile_patterns(&options.exclude)?;
    let indexed_files = workspace
        .apps
        .iter()
        .flat_map(|app| app.files.iter())
        .map(|file| file.relative_path.clone())
        .collect();
    let import_aliases = collect_import_aliases(workspace);
    let overrides = compile_overrides(&options.overrides)?;
    let route_indexes = build_route_indexes(workspace);

    Ok(AnalysisContext {
        workspace,
        facts,
        rule_filter: &options.rules,
        include_patterns,
        exclude_patterns,
        indexed_files,
        import_aliases,
        thresholds: options.thresholds,
        overrides,
        route_indexes,
        interactivity: std::sync::Mutex::new(std::collections::BTreeMap::new()),
    })
}

fn build_route_indexes(workspace: &Workspace) -> Vec<(PathBuf, RouteIndex)> {
    workspace
        .apps
        .iter()
        .map(|app| (app.relative_root.clone(), build_route_index(app)))
        .collect()
}

fn build_route_index(app: &App) -> RouteIndex {
    let mut static_routes = BTreeSet::new();
    let mut dynamic_prefixes = Vec::new();
    let mut has_content_collections = false;

    for file in &app.files {
        let app_relative = if app.relative_root == Path::new(".") {
            file.relative_path.as_path()
        } else {
            file.relative_path
                .strip_prefix(&app.relative_root)
                .unwrap_or(&file.relative_path)
        };

        match file.kind {
            WorkspaceFileKind::PublicAsset => {
                if let Ok(public_path) = app_relative.strip_prefix("public") {
                    static_routes.insert(format!("/{}", posix_path(public_path)));
                }
            }
            WorkspaceFileKind::Astro | WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx => {
                if app_relative.starts_with("src/content") {
                    has_content_collections = true;
                }
                let Ok(page_path) = app_relative.strip_prefix("src/pages") else {
                    continue;
                };
                match route_for_page(page_path) {
                    PageRoute::Static(route) => {
                        static_routes.insert(route);
                    }
                    PageRoute::Dynamic(prefix) => dynamic_prefixes.push(prefix),
                }
            }
            WorkspaceFileKind::Component => {}
        }
    }

    RouteIndex {
        complete: !has_content_collections && config_permits_route_enumeration(&app.root),
        static_routes,
        dynamic_prefixes,
    }
}

enum PageRoute {
    Static(String),
    Dynamic(String),
}

fn route_for_page(page_path: &Path) -> PageRoute {
    let mut segments = Vec::new();
    for component in page_path.components() {
        let text = component.as_os_str().to_string_lossy();
        if text.contains('[') {
            let prefix = if segments.is_empty() {
                "/".to_owned()
            } else {
                format!("/{}/", segments.join("/"))
            };
            return PageRoute::Dynamic(prefix);
        }
        segments.push(text.into_owned());
    }

    if let Some(last) = segments.last_mut() {
        for extension in [".astro", ".mdx", ".md"] {
            if let Some(stripped) = last.strip_suffix(extension) {
                *last = stripped.to_owned();
                break;
            }
        }
    }
    if segments.last().is_some_and(|segment| segment == "index") {
        segments.pop();
    }

    PageRoute::Static(if segments.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", segments.join("/"))
    })
}

/// Whether the app's `astro.config.*` is free of features that create or
/// reshape routes invisibly to static analysis. Keyword presence anywhere in
/// the config counts, but only as a standalone identifier token (sound-first:
/// a comment mentioning `redirects` still closes the gate rather than risking
/// false positives, while `baseUrl`/`database` no longer close it over the
/// substring `base`).
fn config_permits_route_enumeration(app_root: &Path) -> bool {
    const ROUTE_SHAPING_KEYWORDS: &[&str] = &["redirects", "integrations", "i18n", "base"];
    for name in crate::repo::ASTRO_CONFIG_NAMES {
        if let Ok(text) = std::fs::read_to_string(app_root.join(name)) {
            return !ROUTE_SHAPING_KEYWORDS
                .iter()
                .any(|keyword| contains_identifier_token(&text, keyword));
        }
    }
    false
}

/// Whether `text` contains `token` as a standalone identifier — not as a
/// substring of a longer identifier like `baseUrl` or `database`.
pub(crate) fn contains_identifier_token(text: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }

    text.match_indices(token).any(|(start, _)| {
        let end = start + token.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        !before.is_some_and(is_identifier_char) && !after.is_some_and(is_identifier_char)
    })
}

fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
}

fn compile_overrides(overrides: &[crate::Override]) -> Result<Vec<CompiledOverride>, Error> {
    overrides
        .iter()
        .map(|entry| {
            for rule_id in &entry.disabled_rules {
                known_rule_kind(rule_id)?;
            }
            Ok(CompiledOverride {
                paths: compile_patterns(&entry.paths)?,
                disabled_rules: entry.disabled_rules.clone(),
            })
        })
        .collect()
}

pub(crate) fn run(context: &AnalysisContext<'_>) -> Result<Vec<Diagnostic>, Error> {
    let rules = selected_rules(context.rule_filter)?;
    let mut diagnostics = Vec::new();

    for rule in rules {
        diagnostics.extend(rule.run(context));
    }

    // Suppression is a display-level filter: it must not affect what facts the
    // rules see (whole-program soundness), only what leaves the report.
    diagnostics.retain(|diagnostic| !context.is_suppressed(diagnostic));

    diagnostics.sort_by(compare_diagnostics);
    Ok(diagnostics)
}

pub(crate) fn describe_rule(rule_id: &RuleId) -> &'static str {
    RuleKind::from_id(rule_id.as_str()).map_or("Unknown rule.", RuleKind::description)
}

impl<'a> AnalysisContext<'a> {
    pub(crate) fn workspace_summary(&self) -> WorkspaceSummary {
        let apps = self
            .workspace
            .apps
            .iter()
            .filter_map(|app| {
                let file_count = app
                    .files
                    .iter()
                    .filter(|file| {
                        file.kind != WorkspaceFileKind::Component
                            && self.is_included(&file.relative_path)
                    })
                    .count();

                (file_count > 0).then(|| AppSummary {
                    root: app.root.clone(),
                    name: app_name(self.workspace, app),
                    file_count,
                })
            })
            .collect::<Vec<_>>();

        let file_count = apps.iter().map(|app| app.file_count).sum();

        WorkspaceSummary {
            root: self.workspace.root.clone(),
            apps,
            file_count,
        }
    }

    /// Files in scope for reporting (honors `--include`/`--exclude`).
    pub(crate) fn analyzed_files(&'a self) -> Vec<AnalyzedFile<'a>> {
        self.collect_files(true)
    }

    /// Every source file in the workspace, ignoring `--include`/`--exclude`.
    /// Whole-program rules must collect facts (e.g. which props a component is
    /// passed) from the full app — a call site hidden by a filter would
    /// otherwise make a used prop look dead. Reporting still uses
    /// [`analyzed_files`](Self::analyzed_files).
    pub(crate) fn all_files(&'a self) -> Vec<AnalyzedFile<'a>> {
        self.collect_files(false)
    }

    fn collect_files(&'a self, only_included: bool) -> Vec<AnalyzedFile<'a>> {
        let mut files = Vec::new();

        for app in &self.workspace.apps {
            for file in &app.files {
                if matches!(
                    file.kind,
                    WorkspaceFileKind::PublicAsset | WorkspaceFileKind::Component
                ) {
                    continue;
                }
                if only_included && !self.is_included(&file.relative_path) {
                    continue;
                }

                let facts = self
                    .facts
                    .get(&file.relative_path)
                    .expect("facts store must contain every workspace file");
                let source = self
                    .facts
                    .source(&file.relative_path)
                    .expect("facts store must retain source for every workspace file");

                files.push(AnalyzedFile {
                    file,
                    facts,
                    source,
                });
            }
        }

        files
    }

    pub(crate) fn file_exists(&self, relative_path: &Path) -> bool {
        self.indexed_files.contains(relative_path)
    }

    pub(crate) fn thresholds(&self) -> &Thresholds {
        &self.thresholds
    }

    /// Verifies a root-absolute link (`/guides/setup/`) against the owning
    /// app's route index. Returns `true` (resolved) whenever verification
    /// isn't sound: incomplete index, asset target, or unowned source file.
    pub(crate) fn resolve_absolute_link(&self, source_path: &Path, target: &str) -> bool {
        if points_to_asset(target) {
            return true;
        }
        let Some(index) = self.route_index_for(source_path) else {
            return true;
        };
        if !index.complete {
            return true;
        }
        let Some(clean) = sanitize_link_path(target) else {
            return true;
        };

        let normalized = normalize_route(clean);
        index.static_routes.contains(&normalized)
            || index.dynamic_prefixes.iter().any(|prefix| {
                normalized.starts_with(prefix.as_str()) || format!("{normalized}/") == *prefix
            })
    }

    /// The most specific app (deepest relative root) containing `source_path`.
    fn route_index_for(&self, source_path: &Path) -> Option<&RouteIndex> {
        self.route_indexes
            .iter()
            .filter(|(root, _)| file_is_in_app(source_path, root))
            .max_by_key(|(root, _)| root.components().count())
            .map(|(_, index)| index)
    }

    /// Whether a diagnostic is silenced by an `[[overrides]]` entry or an
    /// inline `<!-- astro-diagnostics-ignore … -->` comment in its file.
    fn is_suppressed(&self, diagnostic: &Diagnostic) -> bool {
        let Some(path) = &diagnostic.path else {
            return false;
        };
        let path_text = posix_path(path);

        let by_override = self.overrides.iter().any(|entry| {
            entry
                .disabled_rules
                .iter()
                .any(|rule| rule == &diagnostic.rule)
                && entry
                    .paths
                    .iter()
                    .any(|pattern| pattern.matches(&path_text))
        });
        if by_override {
            return true;
        }

        self.facts.get(path).is_some_and(|facts| {
            facts
                .suppressions
                .iter()
                .any(|suppression| suppression.matches(diagnostic.rule.as_str(), diagnostic.line))
        })
    }

    /// Whether an import specifier resolves into the project (a relative path or
    /// a configured tsconfig path alias) rather than an npm package.
    pub(crate) fn is_local_import(&self, source: &str) -> bool {
        is_relative_import_source(source)
            || self
                .import_aliases
                .iter()
                .any(|alias| source.starts_with(alias.prefix.as_str()))
    }

    /// Resolves an alias import (`@/components/Counter.tsx`) to an existing
    /// workspace file. Every alias whose app contains `from_file` is tried,
    /// most specific app first, so a root app's `@/*` cannot shadow a nested
    /// app's identical alias; the first candidate present in the index wins.
    fn resolve_aliased_component(&self, from_file: &Path, source: &str) -> Option<PathBuf> {
        let mut matching = self
            .import_aliases
            .iter()
            .filter(|alias| {
                source.starts_with(alias.prefix.as_str())
                    && file_is_in_app(from_file, &alias.app_relative_root)
            })
            .collect::<Vec<_>>();
        matching
            .sort_by_key(|alias| std::cmp::Reverse(alias.app_relative_root.components().count()));

        matching.into_iter().find_map(|alias| {
            let rest = &source[alias.prefix.len()..];
            let joined = normalize_relative_path(&alias.target.join(rest));
            link_resolution_candidates(&joined)
                .into_iter()
                .find(|candidate| self.file_exists(candidate))
        })
    }

    pub(crate) fn resolve_doc_link(&self, source_path: &Path, target: &LinkTarget) -> bool {
        // This rule validates navigation between doc pages. Links to co-located
        // assets (images, media, fonts, downloads) point at real files that
        // aren't indexed as pages, so treat them as resolved rather than broken.
        if points_to_asset(target.as_str()) {
            return true;
        }
        match target {
            LinkTarget::Relative(_) => self.resolve_relative_doc_link(source_path, target),
            // Root-absolute links (`/…`) resolve through Astro's build-time
            // routing — redirects, generated routes, integration-injected pages —
            // which static analysis can't see. Flagging them produced almost
            // entirely false positives on real sites, so we don't verify them.
            LinkTarget::Absolute(_) | LinkTarget::Anchor(_) | LinkTarget::External(_) => true,
        }
    }

    fn resolve_relative_doc_link(&self, source_path: &Path, target: &LinkTarget) -> bool {
        let Some(clean_target) = sanitize_relative_link_target(target) else {
            return true;
        };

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

        bases.iter().any(|base| {
            let joined = normalize_relative_path(&base.join(clean_target));
            link_resolution_candidates(&joined)
                .iter()
                .any(|candidate| self.file_exists(candidate))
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
            return link_resolution_candidates(&joined)
                .into_iter()
                .find(|candidate| self.file_exists(candidate));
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

    fn is_included(&self, path: &Path) -> bool {
        let path_text = posix_path(path);

        let included = if self.include_patterns.is_empty() {
            true
        } else {
            self.include_patterns
                .iter()
                .any(|pattern| pattern.matches(&path_text))
        };

        included
            && !self
                .exclude_patterns
                .iter()
                .any(|pattern| pattern.matches(&path_text))
    }
}

fn compile_patterns(patterns: &[crate::GlobPattern]) -> Result<Vec<Pattern>, Error> {
    patterns
        .iter()
        .map(|pattern| {
            Pattern::new(pattern.as_str()).map_err(|error| {
                Error::Analysis(format!(
                    "Invalid glob pattern `{}`: {}",
                    pattern.as_str(),
                    error
                ))
            })
        })
        .collect()
}

fn selected_rules(filter: &RuleFilter) -> Result<Vec<&'static dyn Rule>, Error> {
    match filter {
        RuleFilter::All => Ok(RuleKind::ALL.iter().copied().map(rule_instance).collect()),
        RuleFilter::Only(rule_ids) => {
            let mut selected = Vec::with_capacity(rule_ids.len());
            for rule_id in rule_ids {
                selected.push(rule_instance(known_rule_kind(rule_id)?));
            }
            Ok(selected)
        }
        RuleFilter::AllExcept(rule_ids) => {
            let mut excluded = Vec::with_capacity(rule_ids.len());
            for rule_id in rule_ids {
                excluded.push(known_rule_kind(rule_id)?);
            }
            Ok(RuleKind::ALL
                .iter()
                .copied()
                .filter(|kind| !excluded.contains(kind))
                .map(rule_instance)
                .collect())
        }
    }
}

fn known_rule_kind(rule_id: &RuleId) -> Result<RuleKind, Error> {
    RuleKind::from_id(rule_id.as_str())
        .ok_or_else(|| Error::Analysis(format!("Unknown rule id `{rule_id}`.")))
}

/// Whether a markdown file's location gives it a file-derived route: under
/// `src/pages/` (file-based routing) or `src/content/` (content collections,
/// whose directory tree conventionally mirrors the generated routes).
/// Markdown anywhere else under `src/` (e.g. `src/data/`) reaches the site
/// through `getStaticPaths` with arbitrary permalinks, so resolving its
/// relative links against the file tree proves nothing (sound-first: skip).
pub(crate) fn has_file_derived_route(file: &WorkspaceFile) -> bool {
    if !matches!(
        file.kind,
        WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
    ) {
        return false;
    }

    let mut previous_was_src = false;
    for component in file.relative_path.components() {
        let Some(name) = component.as_os_str().to_str() else {
            continue;
        };
        if previous_was_src && (name == "pages" || name == "content") {
            return true;
        }
        previous_was_src = name == "src";
    }

    false
}

pub(crate) fn is_content_markdown_file(file: &WorkspaceFile) -> bool {
    if !matches!(
        file.kind,
        WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
    ) {
        return false;
    }

    let mut in_content = false;
    for component in file.relative_path.components() {
        let Some(name) = component.as_os_str().to_str() else {
            continue;
        };
        if name == "content" {
            in_content = true;
        }
        // Non-page fragments: `partials/` (Starlight `<Render>` snippets) and
        // `_`-prefixed files/dirs (Astro's non-routed convention) aren't pages,
        // so page rules like missing/duplicate title must not apply to them.
        if name == "partials" || name.starts_with('_') {
            return false;
        }
    }

    in_content
}

fn is_relative_import_source(source: &str) -> bool {
    source.starts_with("./") || source.starts_with("../") || source.starts_with('/')
}

fn file_is_in_app(file: &Path, app_relative_root: &Path) -> bool {
    app_relative_root == Path::new(".") || file.starts_with(app_relative_root)
}

/// Reads each app's `tsconfig.json` and returns its `compilerOptions.paths`
/// aliases (e.g. `"@/*": ["./src/*"]` → prefix `@/` mapping to the app's
/// `src/`), scoped to that app. Known gap: `extends` chains are not followed.
fn collect_import_aliases(workspace: &Workspace) -> Vec<ImportAlias> {
    let mut aliases = Vec::new();
    for app in &workspace.apps {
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

/// File extensions that denote a static asset rather than a doc route.
const ASSET_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "webp", "avif", "ico", "bmp", "pdf", "zip", "gz", "tar",
    "mp4", "webm", "mov", "mp3", "wav", "ogg", "woff", "woff2", "ttf", "otf", "eot", "csv", "json",
    "txt", "xml", "wasm",
];

fn points_to_asset(target: &str) -> bool {
    let Some(path) = sanitize_link_path(target) else {
        return false;
    };
    Path::new(path)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| {
            ASSET_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

fn sanitize_link_path(path: &str) -> Option<&str> {
    let without_fragment = path.split('#').next().unwrap_or(path);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);

    (!without_query.is_empty()).then_some(without_query)
}

fn sanitize_relative_link_target(target: &LinkTarget) -> Option<&str> {
    sanitize_link_path(target.as_relative_path()?)
}

fn link_resolution_candidates(path: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![path.to_path_buf()];

    if path.extension().is_none() {
        candidates.push(path.with_extension("md"));
        candidates.push(path.with_extension("mdx"));
        candidates.push(path.with_extension("astro"));
        candidates.push(path.join("index.md"));
        candidates.push(path.join("index.mdx"));
        candidates.push(path.join("index.astro"));
    }

    candidates
}

/// Route form used for matching: leading `/`, no trailing slash (except `/`).
fn normalize_route(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn normalize_relative_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();

    for component in path.components() {
        match component {
            Component::CurDir | Component::Prefix(_) | Component::RootDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }

    normalized
}

fn posix_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn compare_diagnostics(left: &Diagnostic, right: &Diagnostic) -> std::cmp::Ordering {
    left.path
        .cmp(&right.path)
        .then_with(|| left.line.cmp(&right.line))
        .then_with(|| left.rule.as_str().cmp(right.rule.as_str()))
        .then_with(|| left.message.cmp(&right.message))
}

fn app_name(workspace: &Workspace, app: &App) -> String {
    if app.relative_root == Path::new(".") {
        workspace
            .root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("root")
            .to_owned()
    } else {
        app.root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("app")
            .to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sanitize(raw: &str) -> Option<String> {
        sanitize_relative_link_target(&LinkTarget::classify(raw)).map(str::to_owned)
    }

    fn content_file(relative: &str) -> WorkspaceFile {
        WorkspaceFile {
            absolute_path: PathBuf::from("/repo").join(relative),
            relative_path: PathBuf::from(relative),
            kind: WorkspaceFileKind::Mdx,
        }
    }

    #[test]
    fn asset_targets_are_not_validated_as_doc_routes() {
        for raw in ["./images/header.png", "/assets/logo.svg", "docs/data.json"] {
            assert!(points_to_asset(raw), "{raw} should be treated as an asset");
        }
        for raw in ["./guide", "/reference/config/", "page.md"] {
            assert!(!points_to_asset(raw), "{raw} should be a doc route");
        }
    }

    #[test]
    fn non_page_fragments_are_excluded_from_page_rules() {
        assert!(is_content_markdown_file(&content_file(
            "src/content/docs/guide.mdx"
        )));
        assert!(!is_content_markdown_file(&content_file(
            "src/content/partials/card.mdx"
        )));
        assert!(!is_content_markdown_file(&content_file(
            "src/content/docs/_fragment.mdx"
        )));
    }

    #[test]
    fn file_derived_routes_require_src_pages_or_src_content() {
        for path in [
            "src/pages/guide.md",
            "src/content/docs/guide.mdx",
            "apps/web/src/pages/index.md",
        ] {
            assert!(
                has_file_derived_route(&content_file(path)),
                "{path} should have a file-derived route"
            );
        }
        for path in [
            "src/data/post/landing.md",
            "src/snippets/note.mdx",
            "content/outside-src.md",
            "docs/src-less/pages/x.md",
        ] {
            assert!(
                !has_file_derived_route(&content_file(path)),
                "{path} must not have a file-derived route"
            );
        }
    }

    #[test]
    fn identifier_token_matching_requires_word_boundaries() {
        // Route-shaping keywords must close the gate…
        for text in [
            "base: '/docs'",
            "'base': x",
            "// mentions base here",
            "i18n: {}",
        ] {
            let keyword = if text.contains("i18n") {
                "i18n"
            } else {
                "base"
            };
            assert!(
                contains_identifier_token(text, keyword),
                "`{text}` should match `{keyword}` as a token"
            );
        }
        // …but longer identifiers that merely contain them must not.
        for text in [
            "baseUrl: '/'",
            "basePath",
            "database",
            "my_base",
            "rebase",
            "$base2",
        ] {
            assert!(
                !contains_identifier_token(text, "base"),
                "`{text}` must not match `base`"
            );
        }
        assert!(!contains_identifier_token("anything", ""));
    }

    #[test]
    fn rule_kind_ids_are_unique_and_well_formed() {
        use std::collections::BTreeSet;
        let ids: Vec<&'static str> = RuleKind::ALL.iter().copied().map(RuleKind::id).collect();
        let unique: BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "rule ids must be unique: {ids:?}");
        for id in ids {
            assert!(
                id.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "rule id `{id}` must be lowercase-with-hyphens"
            );
            assert!(!id.is_empty());
        }
    }

    #[test]
    fn rule_kind_from_id_round_trips() {
        for kind in RuleKind::ALL.iter().copied() {
            assert_eq!(RuleKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(RuleKind::from_id("not-a-real-rule"), None);
    }

    #[test]
    fn rule_kind_descriptions_are_non_empty() {
        for kind in RuleKind::ALL.iter().copied() {
            assert!(
                !kind.description().is_empty(),
                "{kind:?} has empty description"
            );
        }
    }

    #[test]
    fn rule_instance_id_matches_rule_kind_id() {
        for kind in RuleKind::ALL.iter().copied() {
            assert_eq!(rule_instance(kind).id(), kind.id());
            assert_eq!(rule_instance(kind).kind(), kind);
        }
    }

    #[test]
    fn describe_rule_known_and_unknown() {
        assert_eq!(
            describe_rule(&RuleId::new("frontmatter-missing-title")),
            RuleKind::FrontmatterMissingTitle.description()
        );
        assert_eq!(describe_rule(&RuleId::new("not-a-rule")), "Unknown rule.");
    }

    #[test]
    fn relative_paths_pass_through_sanitize() {
        assert_eq!(sanitize("./guide.md"), Some("./guide.md".to_owned()));
        assert_eq!(
            sanitize("../shared/x.mdx"),
            Some("../shared/x.mdx".to_owned())
        );
        assert_eq!(sanitize("section.html"), Some("section.html".to_owned()));
    }

    #[test]
    fn external_uri_schemes_are_rejected() {
        for raw in [
            "http://example.com",
            "https://example.com",
            "mailto:hi@example.com",
            "tel:+15555550100",
            "vscode:extension/eliostruyf.foo",
            "file:///etc/hosts",
            "sms:+15555550100",
            "ssh://git@github.com",
            "git+https://x",
        ] {
            assert_eq!(sanitize(raw), None, "expected None for {raw}");
        }
    }

    #[test]
    fn absolute_paths_and_anchors_are_rejected() {
        assert_eq!(sanitize("/absolute"), None);
        assert_eq!(sanitize("#section"), None);
        assert_eq!(sanitize(""), None);
    }

    #[test]
    fn colon_in_filename_is_not_a_scheme() {
        assert_eq!(sanitize("a:foo"), Some("a:foo".to_owned()));
        assert_eq!(sanitize("ab:"), Some("ab:".to_owned()));
    }

    #[test]
    fn fragment_and_query_are_stripped() {
        assert_eq!(sanitize("guide.md#section"), Some("guide.md".to_owned()));
        assert_eq!(sanitize("guide.md?v=1"), Some("guide.md".to_owned()));
        assert_eq!(
            sanitize("guide.md?v=1#section"),
            Some("guide.md".to_owned())
        );
    }
}
