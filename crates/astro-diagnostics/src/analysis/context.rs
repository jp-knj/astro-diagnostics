//! Analysis context: workspace file selection, thresholds, suppression, and
//! diagnostic assembly.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    path::{Path, PathBuf},
    sync::Mutex,
};

use glob::Pattern;

use crate::{
    astro::{Facts, FactsStore},
    built_site::BuiltSiteCheck,
    config::Thresholds,
    fingerprint,
    repo::{App, Workspace, WorkspaceFile, WorkspaceFileKind},
    span::Span,
    AppSummary, CheckOptions, Diagnostic, Error, RuleFilter, RuleId, Severity, WorkspaceSummary,
};

use super::{
    paths::{is_content_markdown_file, posix_path},
    registry::{known_rule_kind, selected_rules},
    resolve::{collect_import_aliases, ImportAlias},
    routes::{build_route_indexes, RouteIndex},
    RuleKind,
};

pub(crate) struct AnalysisContext<'a> {
    workspace: &'a Workspace,
    pub(super) facts: &'a FactsStore,
    pub(super) rule_filter: &'a RuleFilter,
    include_patterns: Vec<Pattern>,
    exclude_patterns: Vec<Pattern>,
    indexed_files: BTreeSet<PathBuf>,
    /// tsconfig `compilerOptions.paths` aliases (`@/*` → `./src/*`), used both
    /// to tell local component imports from npm packages and to resolve
    /// alias-imported components to workspace files.
    pub(super) import_aliases: Vec<ImportAlias>,
    thresholds: Thresholds,
    /// Compiled `[[overrides]]`: path-scoped rule suppression.
    overrides: Vec<CompiledOverride>,
    /// Per-app statically-known routes, keyed by the app's relative root.
    pub(super) route_indexes: Vec<(PathBuf, RouteIndex)>,
    /// Fresh `dist/` output discovered for each app. Rendered-link validation
    /// is automatic and stays silent when no build output exists.
    built_sites: Vec<BuiltSiteCheck>,
    /// Shared per-run memo of "is this JSX/TSX component interactive?"
    /// (biome-parses the component source once per workspace, not per rule).
    pub(super) interactivity: Mutex<BTreeMap<PathBuf, bool>>,
}

struct CompiledOverride {
    paths: Vec<Pattern>,
    disabled_rules: Vec<RuleId>,
}

pub(crate) struct AnalyzedFile<'a> {
    pub file: &'a WorkspaceFile,
    pub facts: &'a Facts,
    pub source: &'a str,
}

impl AnalyzedFile<'_> {
    /// Assembles a diagnostic anchored to this file: path and fingerprint are
    /// wired from the file's path/source/span so rules state only what varies.
    pub(crate) fn diagnostic(
        &self,
        rule_id: &str,
        severity: Severity,
        line: Option<NonZeroU32>,
        span: Span,
        message: impl Into<String>,
        help: impl Into<String>,
    ) -> Diagnostic {
        Diagnostic {
            rule: rule_id.into(),
            severity,
            path: Some(self.file.relative_path.clone()),
            line,
            message: message.into(),
            help: Some(help.into()),
            fingerprint: fingerprint::compute(rule_id, &self.file.relative_path, self.source, span),
        }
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
    let built_sites = if selected_rules(&options.rules)?
        .iter()
        .any(|rule| rule.kind() == RuleKind::BrokenBuiltLink)
    {
        workspace
            .apps
            .iter()
            .map(|app| BuiltSiteCheck::discover(workspace, app))
            .collect::<Result<Vec<_>, Error>>()?
            .into_iter()
            .flatten()
            .collect()
    } else {
        Vec::new()
    };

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
        built_sites,
        interactivity: Mutex::new(BTreeMap::new()),
    })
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

    /// Analyzed files whose kind is markdown/MDX — the scope of the doc-link
    /// and frontmatter rule family.
    pub(crate) fn markdown_files(&'a self) -> Vec<AnalyzedFile<'a>> {
        self.analyzed_files()
            .into_iter()
            .filter(|entry| {
                matches!(
                    entry.file.kind,
                    WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
                )
            })
            .collect()
    }

    /// Analyzed markdown/MDX files that are routed content pages (excludes
    /// `partials/` and `_`-prefixed non-page fragments).
    pub(crate) fn content_markdown_files(&'a self) -> Vec<AnalyzedFile<'a>> {
        self.analyzed_files()
            .into_iter()
            .filter(|entry| is_content_markdown_file(entry.file))
            .collect()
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

    /// Facts and retained source of a fact-extracted workspace file (pages and
    /// content markdown; `None` for components, assets, or unknown paths).
    pub(crate) fn file_facts(&self, relative_path: &Path) -> Option<(&Facts, &str)> {
        Some((
            self.facts.get(relative_path)?,
            self.facts.source(relative_path)?,
        ))
    }

    pub(crate) fn thresholds(&self) -> &Thresholds {
        &self.thresholds
    }

    pub(crate) fn built_sites(&self) -> &[BuiltSiteCheck] {
        &self.built_sites
    }

    pub(crate) fn path_is_included(&self, path: &Path) -> bool {
        self.is_included(path)
    }

    /// Whether a diagnostic is silenced by an `[[overrides]]` entry or an
    /// inline `<!-- astro-diagnostics-ignore … -->` comment in its file.
    pub(super) fn is_suppressed(&self, diagnostic: &Diagnostic) -> bool {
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
