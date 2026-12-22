#![doc = include_str!("../README.md")]

use std::{error::Error as StdError, fmt, num::NonZeroU32, path::PathBuf, str::FromStr};

use serde::{Deserialize, Serialize};

pub(crate) mod analysis;
pub use analysis::SharedDiagnostic;
pub(crate) mod astro;
pub(crate) mod built_site;
pub mod config;
pub(crate) mod diff;
pub mod facts;
pub mod fingerprint;
pub use facts::{
    analyze_file, analyze_workspace, FileFacts, WorkspaceAnalysis, WorkspaceSession,
    WorkspaceUpdate,
};
pub(crate) mod pipeline;
pub mod profile;
pub(crate) mod repo;
pub(crate) mod report;
mod sources;
pub mod span;

pub use config::{Config, Override, Thresholds};
pub use fingerprint::{DiagnosticFingerprint, ParseFingerprintError, SpanHash};
pub use span::Span;

#[doc(hidden)]
pub mod __test_support {
    pub use crate::repo::{load_workspace, App, Workspace, WorkspaceFile, WorkspaceFileKind};
}

pub fn check(request: &CheckRequest) -> Result<CheckReport, Error> {
    pipeline::check(request, &mut profile::Recorder::default())
}

pub fn diff(request: &DiffRequest) -> Result<DiffReport, Error> {
    pipeline::diff(request, &mut profile::Recorder::default())
}

/// Diffs two already-computed check reports (e.g. a saved baseline vs a fresh
/// run) without re-checking any directory.
pub fn diff_reports(base: &CheckReport, head: &CheckReport) -> DiffReport {
    diff::compare(base, head)
}

/// Parses a check report previously written as JSON (`render_json` /
/// `--save-baseline`), rejecting unknown schema versions.
pub fn parse_report_json(json: &str) -> Result<CheckReport, Error> {
    let report: CheckReport = serde_json::from_str(json)
        .map_err(|error| Error::Diff(format!("Invalid baseline report: {error}")))?;
    if report.schema_version != SchemaVersion::CURRENT {
        return Err(Error::Diff(format!(
            "Baseline schema version {} is not supported (expected {}).",
            report.schema_version.0,
            SchemaVersion::CURRENT.0
        )));
    }
    Ok(report)
}

pub fn render_html(report: &CheckReport) -> String {
    report::render_html(report)
}

pub fn render_diff_html(report: &DiffReport) -> String {
    report::render_diff_html(report)
}

pub fn render_json<D: Serialize>(report: &CheckReport<D>) -> String {
    report::render_json(report)
}

pub fn render_diff_json(report: &DiffReport) -> String {
    report::render_diff_json(report)
}

/// Human-readable terminal rendering of a check report.
pub fn render_text(report: &CheckReport) -> String {
    report::render_text(report)
}

/// Human-readable terminal rendering of a diff report.
pub fn render_diff_text(report: &DiffReport) -> String {
    report::render_diff_text(report)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckRequest {
    pub root: PathBuf,
    pub options: CheckOptions,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffRequest {
    pub base: PathBuf,
    pub head: PathBuf,
    pub options: CheckOptions,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckOptions {
    pub rules: RuleFilter,
    pub include: Vec<GlobPattern>,
    pub exclude: Vec<GlobPattern>,
    pub fail_on: Severity,
    #[serde(default)]
    pub thresholds: Thresholds,
    /// Path-scoped rule suppression from `astro-diagnostics.toml` `[[overrides]]`.
    #[serde(default)]
    pub overrides: Vec<Override>,
}

impl Default for CheckOptions {
    fn default() -> Self {
        Self {
            rules: RuleFilter::All,
            include: Vec::new(),
            exclude: Vec::new(),
            fail_on: Severity::Error,
            thresholds: Thresholds::default(),
            overrides: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuleFilter {
    All,
    Only(Vec<RuleId>),
    /// Every rule except the listed ones (`disabled-rules` in `astro-diagnostics.toml`).
    /// Unknown ids are invocation errors, not silent no-ops.
    AllExcept(Vec<RuleId>),
}

/// A complete report. Session clients can opt into immutable
/// [shared diagnostics](SharedDiagnostic) with the same JSON representation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport<D = Diagnostic> {
    pub schema_version: SchemaVersion,
    pub workspace: WorkspaceSummary,
    pub diagnostics: Vec<D>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffReport {
    pub schema_version: SchemaVersion,
    pub base: WorkspaceSummary,
    pub head: WorkspaceSummary,
    pub changes: Vec<DiagnosticChange>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSummary {
    pub root: PathBuf,
    pub apps: Vec<AppSummary>,
    pub file_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSummary {
    pub root: PathBuf,
    pub name: String,
    pub file_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub rule: RuleId,
    pub severity: Severity,
    pub path: Option<PathBuf>,
    pub line: Option<NonZeroU32>,
    pub message: String,
    pub help: Option<String>,
    pub fingerprint: DiagnosticFingerprint,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticChange {
    pub kind: DiagnosticChangeKind,
    pub diagnostic: Diagnostic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticChangeKind {
    New,
    Worsened,
    Unchanged,
    Improved,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SchemaVersion(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GlobPattern(Box<str>);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RuleId(Box<str>);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Error {
    Io { path: PathBuf, message: String },
    Repo(String),
    Parse { path: PathBuf, message: String },
    Analysis(String),
    Diff(String),
}

impl CheckReport {
    pub fn new(workspace: WorkspaceSummary, diagnostics: Vec<Diagnostic>) -> Self {
        Self {
            schema_version: SchemaVersion::CURRENT,
            workspace,
            diagnostics,
        }
    }
}

impl DiffReport {
    pub fn new(
        base: WorkspaceSummary,
        head: WorkspaceSummary,
        changes: Vec<DiagnosticChange>,
    ) -> Self {
        Self {
            schema_version: SchemaVersion::CURRENT,
            base,
            head,
            changes,
        }
    }
}

impl SchemaVersion {
    pub const CURRENT: Self = Self(1);
}

impl Default for SchemaVersion {
    fn default() -> Self {
        Self::CURRENT
    }
}

impl GlobPattern {
    pub fn new(value: impl Into<Box<str>>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl RuleId {
    pub fn new(value: impl Into<Box<str>>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Severity {
    pub fn is_at_least(self, threshold: Self) -> bool {
        self >= threshold
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, message } => {
                write!(f, "IO error at {}: {}", path.display(), message)
            }
            Self::Parse { path, message } => {
                write!(f, "Parse error at {}: {}", path.display(), message)
            }
            Self::Repo(message) | Self::Analysis(message) | Self::Diff(message) => {
                f.write_str(message)
            }
        }
    }
}

impl StdError for Error {}

impl AsRef<str> for GlobPattern {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for RuleId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for GlobPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Display for RuleId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<&str> for GlobPattern {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for GlobPattern {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<&str> for RuleId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for RuleId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl FromStr for GlobPattern {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::from(s))
    }
}

impl FromStr for RuleId {
    type Err = std::convert::Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(Self::from(s))
    }
}
