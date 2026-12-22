//! Rule execution context, diagnostic assembly and suppression.

use std::{num::NonZeroU32, path::Path, sync::Arc};

use glob::Pattern;

use crate::{
    astro::{Facts, FactsStore},
    built_site::BuiltSiteCheck,
    config::Thresholds,
    facts::FileId,
    fingerprint,
    profile::{cached, CacheCounter, Recorder},
    repo::{App, Workspace, WorkspaceFileKind},
    span::Span,
    AppSummary, CheckOptions, Diagnostic, Error, RuleId, Severity, WorkspaceSummary,
};

use super::{
    files::{matches_filters, AnalysisFiles, AnalyzedFile},
    modules::ComponentIndex,
    paths::{is_content_markdown_file, posix_path},
    registry::{known_rule, selected_rules, Dependency, Rule, BROKEN_BUILT_LINK},
    routes::{config_permits_route_enumeration, RouteIndex},
    DiagnosticCache,
};

#[derive(Default)]
pub(super) struct Caches {
    pub components: CacheCounter,
    pub anchors: CacheCounter,
    pub imports: CacheCounter,
}

pub(crate) struct AnalysisContext<'a> {
    pub(super) caches: Option<Box<Caches>>,
    pub(super) workspace: &'a Workspace,
    pub(super) facts: &'a FactsStore,
    pub(super) plan: Arc<CheckPlan>,
    pub(super) routes_enabled: Vec<bool>,
    /// Fresh `dist/` output discovered for each app. Rendered-link validation
    /// is automatic and stays silent when no build output exists.
    built_sites: Vec<BuiltSiteCheck>,
}

/// Inventory-derived inputs. No source text, checkout roots or borrowed views.
pub(super) struct CheckPlan {
    pub(super) options: CheckOptions,
    pub(super) rules: Vec<&'static Rule>,
    pub(super) files: AnalysisFiles,
    include_patterns: Vec<Pattern>,
    exclude_patterns: Vec<Pattern>,
    overrides: Vec<CompiledOverride>,
}

struct CompiledOverride {
    paths: Vec<Pattern>,
    disabled_rules: Vec<RuleId>,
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

impl CheckPlan {
    fn new(
        workspace: &Workspace,
        facts: &FactsStore,
        options: &CheckOptions,
    ) -> Result<Self, Error> {
        let include_patterns = compile_patterns(&options.include)?;
        let exclude_patterns = compile_patterns(&options.exclude)?;
        let overrides = compile_overrides(&options.overrides)?;
        let rules = selected_rules(&options.rules)?;
        let files = AnalysisFiles::new(
            workspace,
            facts,
            &include_patterns,
            &exclude_patterns,
            rules.iter().any(|r| r.dependency == Dependency::Routes),
        );
        Ok(Self {
            options: options.clone(),
            rules,
            files,
            include_patterns,
            exclude_patterns,
            overrides,
        })
    }
}

pub(crate) fn build_context<'a>(
    workspace: &'a Workspace,
    facts: &'a FactsStore,
    options: &CheckOptions,
    cache: Option<&DiagnosticCache>,
    r: &mut Recorder<'_>,
) -> Result<AnalysisContext<'a>, Error> {
    let previous = cache
        .and_then(|c| c.plan.as_ref())
        .filter(|plan| &plan.options == options);
    r.count("plan_reused", usize::from(previous.is_some()));
    let plan = match previous {
        Some(plan) => Arc::clone(plan),
        None => Arc::new(CheckPlan::new(workspace, facts, options)?),
    };
    r.count("selected_pages", plan.files.pages.len());
    let routes_enabled = plan
        .files
        .routes
        .iter()
        .zip(&workspace.apps)
        .map(|(index, app)| index.is_some() && config_permits_route_enumeration(&app.root))
        .collect();
    let built_sites = if plan.rules.iter().any(|rule| rule.id == BROKEN_BUILT_LINK) {
        r.phase("built_sites", |_| {
            workspace
                .apps
                .iter()
                .map(|app| BuiltSiteCheck::discover(workspace, app))
                .collect::<Result<Vec<_>, Error>>()
        })?
        .into_iter()
        .flatten()
        .collect()
    } else {
        Vec::new()
    };

    Ok(AnalysisContext {
        caches: r.0.is_some().then(Box::default),
        workspace,
        facts,
        plan,
        routes_enabled,
        built_sites,
    })
}

fn compile_overrides(overrides: &[crate::Override]) -> Result<Vec<CompiledOverride>, Error> {
    overrides
        .iter()
        .map(|entry| {
            for rule_id in &entry.disabled_rules {
                known_rule(rule_id)?;
            }
            Ok(CompiledOverride {
                paths: compile_patterns(&entry.paths)?,
                disabled_rules: entry.disabled_rules.clone(),
            })
        })
        .collect()
}

impl AnalysisContext<'_> {
    pub(super) fn components(&self) -> &ComponentIndex {
        cached(
            &self.facts.components,
            self.caches.as_ref().map(|c| &c.components),
            || {
                ComponentIndex::collect(
                    self.facts,
                    self.workspace,
                    (0..self.facts.records.len()).map(FileId),
                )
            },
        )
    }

    pub(crate) fn workspace_summary(&self) -> WorkspaceSummary {
        let apps = self
            .plan
            .files
            .app_counts
            .iter()
            .map(|&(index, file_count)| {
                let app = &self.workspace.apps[index];
                AppSummary {
                    root: app.root.clone(),
                    name: app_name(self.workspace, app),
                    file_count,
                }
            })
            .collect::<Vec<_>>();

        WorkspaceSummary {
            root: self.workspace.root.clone(),
            file_count: apps.iter().map(|app| app.file_count).sum(),
            apps,
        }
    }
}

/// Rules iterate their assigned pages, but resolve targets against the full workspace.
pub(crate) struct RuleContext<'a> {
    pub(super) inner: &'a AnalysisContext<'a>,
    pub(super) pages: &'a [FileId],
}

impl<'a> std::ops::Deref for RuleContext<'a> {
    type Target = AnalysisContext<'a>;

    fn deref(&self) -> &Self::Target {
        self.inner
    }
}

impl<'a> RuleContext<'a> {
    pub(crate) fn analyzed_files(&self) -> impl Iterator<Item = AnalyzedFile<'a>> + '_ {
        self.pages.iter().map(|&id| self.inner.page(id))
    }

    pub(crate) fn markdown_files(&self) -> impl Iterator<Item = AnalyzedFile<'a>> + '_ {
        self.analyzed_files().filter(|entry| {
            matches!(
                entry.file.kind,
                WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
            )
        })
    }

    pub(crate) fn content_markdown_files(&self) -> impl Iterator<Item = AnalyzedFile<'a>> + '_ {
        self.analyzed_files()
            .filter(|entry| is_content_markdown_file(entry.file))
    }
}

impl AnalysisContext<'_> {
    pub(super) fn route_index(&self, id: FileId) -> Option<&RouteIndex> {
        let app = self.facts.records[id.0].position.0;
        if self.routes_enabled[app] {
            self.plan.files.routes[app].as_ref()
        } else {
            None
        }
    }

    pub(super) fn page(&self, id: FileId) -> AnalyzedFile<'_> {
        let (a, i) = self.facts.records[id.0].position;
        let app = &self.workspace.apps[a];
        AnalyzedFile {
            app_root: &app.relative_root,
            file: &app.files[i],
            id,
            facts: self.facts.view(id),
            source: self.facts.source(id).expect("every page has a source"),
        }
    }

    pub(crate) fn file_exists(&self, relative_path: &Path) -> bool {
        self.facts.id(relative_path).is_some()
    }

    /// Markdown target and retained source, including excluded pages.
    pub(crate) fn file_facts(&self, relative_path: &Path) -> Option<(&Facts, &str)> {
        let id = self.facts.id(relative_path)?;
        Some((self.facts.markdown(id)?, self.facts.source(id)?))
    }

    pub(crate) fn thresholds(&self) -> &Thresholds {
        &self.plan.options.thresholds
    }

    pub(crate) fn built_sites(&self) -> &[BuiltSiteCheck] {
        &self.built_sites
    }

    pub(crate) fn path_is_included(&self, path: &Path) -> bool {
        matches_filters(
            path,
            &self.plan.include_patterns,
            &self.plan.exclude_patterns,
        )
    }

    /// Whether a diagnostic is silenced by an `[[overrides]]` entry or an
    /// inline `<!-- astro-diagnostics-ignore … -->` comment in its file.
    pub(super) fn is_suppressed(&self, diagnostic: &Diagnostic) -> bool {
        let Some(path) = &diagnostic.path else {
            return false;
        };
        if !self.plan.overrides.is_empty() {
            let path_text = posix_path(path);
            if self.plan.overrides.iter().any(|entry| {
                entry
                    .disabled_rules
                    .iter()
                    .any(|rule| rule == &diagnostic.rule)
                    && entry
                        .paths
                        .iter()
                        .any(|pattern| pattern.matches(&path_text))
            }) {
                return true;
            }
        }

        self.facts
            .id(path)
            .and_then(|id| self.facts.page(id))
            .is_some_and(|page| {
                page.suppressions().iter().any(|suppression| {
                    suppression.matches(diagnostic.rule.as_str(), diagnostic.line)
                })
            })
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
