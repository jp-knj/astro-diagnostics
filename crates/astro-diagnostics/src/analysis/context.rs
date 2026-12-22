//! Rule execution context, diagnostic assembly and suppression.

use std::{num::NonZeroU32, path::Path};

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
    registry::{known_rule, selected_rules, Rule, BROKEN_BUILT_LINK},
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
    pub(super) rules: Vec<&'static Rule>,
    include_patterns: Vec<Pattern>,
    exclude_patterns: Vec<Pattern>,
    pub(super) files: AnalysisFiles<'a>,
    pub(super) options: &'a CheckOptions,
    thresholds: Thresholds,
    /// Compiled `[[overrides]]`: path-scoped rule suppression.
    overrides: Vec<CompiledOverride>,
    /// Fresh `dist/` output discovered for each app. Rendered-link validation
    /// is automatic and stays silent when no build output exists.
    built_sites: Vec<BuiltSiteCheck>,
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

pub(crate) fn build_context<'a>(
    workspace: &'a Workspace,
    facts: &'a FactsStore,
    options: &'a CheckOptions,
    r: &mut Recorder<'_>,
) -> Result<AnalysisContext<'a>, Error> {
    let include_patterns = compile_patterns(&options.include)?;
    let exclude_patterns = compile_patterns(&options.exclude)?;
    let files = AnalysisFiles::new(workspace, facts, &include_patterns, &exclude_patterns);
    let overrides = compile_overrides(&options.overrides)?;
    let rules = selected_rules(&options.rules)?;
    let built_sites = if rules.iter().any(|rule| rule.id == BROKEN_BUILT_LINK) {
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
        options,
        rules,
        include_patterns,
        exclude_patterns,
        files,
        thresholds: options.thresholds,
        overrides,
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
            .files
            .app_counts
            .iter()
            .map(|&(app, file_count)| AppSummary {
                root: app.root.clone(),
                name: app_name(self.workspace, app),
                file_count,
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
    pub(super) pages: &'a [AnalyzedFile<'a>],
}

impl<'a> std::ops::Deref for RuleContext<'a> {
    type Target = AnalysisContext<'a>;

    fn deref(&self) -> &Self::Target {
        self.inner
    }
}

impl<'a> RuleContext<'a> {
    pub(crate) fn analyzed_files(&self) -> impl Iterator<Item = AnalyzedFile<'a>> + '_ {
        self.pages.iter().copied()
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
    pub(crate) fn file_exists(&self, relative_path: &Path) -> bool {
        self.facts.id(relative_path).is_some()
    }

    /// Markdown target and retained source, including excluded pages.
    pub(crate) fn file_facts(&self, relative_path: &Path) -> Option<(&Facts, &str)> {
        let id = self.facts.id(relative_path)?;
        Some((self.facts.markdown(id)?, self.facts.source(id)?))
    }

    pub(crate) fn thresholds(&self) -> &Thresholds {
        &self.thresholds
    }

    pub(crate) fn built_sites(&self) -> &[BuiltSiteCheck] {
        &self.built_sites
    }

    pub(crate) fn path_is_included(&self, path: &Path) -> bool {
        matches_filters(path, &self.include_patterns, &self.exclude_patterns)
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
