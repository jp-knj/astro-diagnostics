//! Command-line argument definitions and value parsing.

use std::{convert::Infallible, path::PathBuf, str::FromStr};

use astro_diagnostics::{GlobPattern, RuleId, Severity};
use clap::{Args, Parser, Subcommand, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "astro-diagnostics", version)]
#[command(bin_name = "astro-diagnostics")]
#[command(about = "Astro-specific site diagnostics and PR regression reports")]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Check an Astro project or workspace.
    Check(CheckCommand),
    /// Compare two workspaces and report regressions.
    Diff(DiffCommand),
    /// Keep a workspace open and check one JSON request per line on stdin.
    Session(SessionCommand),
}

#[derive(Debug, Args)]
pub(crate) struct CheckCommand {
    #[arg(default_value = ".")]
    pub(crate) path: PathBuf,

    /// Write the check report JSON to this path for use as a future baseline.
    #[arg(long = "save-baseline")]
    pub(crate) save_baseline: Option<PathBuf>,

    /// Compare against a baseline report saved with `--save-baseline`; the
    /// command then reports and fails on regressions (like `diff`) without
    /// re-checking a base checkout.
    #[arg(long)]
    pub(crate) baseline: Option<PathBuf>,

    #[command(flatten)]
    pub(crate) options: CommonOptions,
}

#[derive(Debug, Args)]
pub(crate) struct DiffCommand {
    #[arg(long)]
    pub(crate) base: PathBuf,

    #[arg(long)]
    pub(crate) head: PathBuf,

    #[command(flatten)]
    pub(crate) options: CommonOptions,
}

#[derive(Debug, Args)]
pub(crate) struct SessionCommand {
    #[arg(default_value = ".")]
    pub(crate) path: PathBuf,

    #[command(flatten)]
    pub(crate) options: AnalysisOptions,
}

#[derive(Debug, Clone, Args)]
pub(crate) struct CommonOptions {
    #[arg(long)]
    pub(crate) html: Option<PathBuf>,

    #[arg(long)]
    pub(crate) json: Option<JsonOutputTarget>,

    #[command(flatten)]
    pub(crate) analysis: AnalysisOptions,

    #[arg(long)]
    pub(crate) verbose: bool,
}

#[derive(Debug, Clone, Args)]
pub(crate) struct AnalysisOptions {
    #[arg(long = "rule")]
    pub(crate) rules: Vec<RuleId>,

    #[arg(long = "include")]
    pub(crate) include: Vec<GlobPattern>,

    #[arg(long = "exclude")]
    pub(crate) exclude: Vec<GlobPattern>,

    /// Severity that makes the exit code non-zero. Defaults to `error`, or to
    /// `fail-on` from `astro-diagnostics.toml` when present.
    #[arg(long = "fail-on", value_enum)]
    pub(crate) fail_on: Option<SeverityArg>,

    /// Print phase timings, cache use and slowest files and rules to stderr.
    #[arg(long)]
    pub(crate) profile: bool,

    /// Write the full performance profile to a separate JSON file.
    #[arg(long, value_name = "FILE")]
    pub(crate) profile_json: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum SeverityArg {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub(crate) enum JsonOutputTarget {
    Stdout,
    File(PathBuf),
}

impl From<SeverityArg> for Severity {
    fn from(severity: SeverityArg) -> Self {
        match severity {
            SeverityArg::Info => Self::Info,
            SeverityArg::Warning => Self::Warning,
            SeverityArg::Error => Self::Error,
        }
    }
}

impl FromStr for JsonOutputTarget {
    type Err = Infallible;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "-" {
            Ok(Self::Stdout)
        } else {
            Ok(Self::File(PathBuf::from(s)))
        }
    }
}
