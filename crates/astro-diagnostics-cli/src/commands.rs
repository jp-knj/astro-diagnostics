//! CLI dispatch and one-shot report output.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use astro_diagnostics::{
    CheckOptions, CheckReport, CheckRequest, Config, DiagnosticChangeKind, DiffReport, DiffRequest,
    Error, RuleFilter, Severity,
};

use crate::cli::{
    AnalysisOptions, CheckCommand, Command, CommonOptions, DiffCommand, JsonOutputTarget,
};
use crate::profile::CommandTimer;

const EXIT_DIAGNOSTICS: u8 = 1;
pub(crate) const EXIT_INVOCATION_ERROR: u8 = 2;

pub(crate) fn run(command: Command) -> ExitCode {
    let result = match command {
        Command::Check(command) => run_check(command),
        Command::Diff(command) => run_diff(command),
        Command::Session(command) => crate::session::run(&command),
    };
    result.unwrap_or_else(|error| {
        eprintln!("{error}");
        ExitCode::from(EXIT_INVOCATION_ERROR)
    })
}

fn run_check(command: CheckCommand) -> Result<ExitCode, Error> {
    let CheckCommand {
        path,
        save_baseline,
        baseline,
        options,
    } = command;
    let mut timer =
        CommandTimer::for_reports(&options, &[baseline.as_deref(), save_baseline.as_deref()])?;
    let check_options = timer.phase("configuration", || load_options(&path, &options.analysis))?;
    let threshold = check_options.fail_on;

    if options.verbose {
        eprintln!("Loading workspace from {}...", path.display());
    }

    let request = CheckRequest {
        root: path,
        options: check_options,
    };
    let report = timer.analyze(
        &request,
        astro_diagnostics::check,
        astro_diagnostics::profile::check,
    )?;

    if let Some(path) = save_baseline {
        timer.phase("save_baseline", || {
            write_file(&path, astro_diagnostics::render_json(&report))
        })?;
        if options.verbose {
            eprintln!("Saved baseline to {}.", path.display());
        }
    }

    let code = if let Some(path) = baseline {
        let base = timer.phase("load_baseline", || load_baseline(&path))?;
        let diff = timer.phase("compare", || {
            astro_diagnostics::diff_reports(&base, &report)
        });
        timer.phase("report", || finish_diff(&diff, &options, threshold))?
    } else {
        timer.phase("report", || finish_check(&report, &options, threshold))?
    };
    timer.finish(&options.analysis, "cli_check")?;
    Ok(code)
}

fn run_diff(command: DiffCommand) -> Result<ExitCode, Error> {
    let DiffCommand {
        base,
        head,
        options,
    } = command;
    // The head checkout owns the config for both versions.
    let mut timer = CommandTimer::for_reports(&options, &[])?;
    let check_options = timer.phase("configuration", || load_options(&head, &options.analysis))?;
    let threshold = check_options.fail_on;

    if options.verbose {
        eprintln!(
            "Running diff between {} and {}...",
            base.display(),
            head.display()
        );
    }

    let request = DiffRequest {
        base,
        head,
        options: check_options,
    };
    let report = timer.analyze(
        &request,
        astro_diagnostics::diff,
        astro_diagnostics::profile::diff,
    )?;
    let code = timer.phase("report", || finish_diff(&report, &options, threshold))?;
    timer.finish(&options.analysis, "cli_diff")?;
    Ok(code)
}

pub(crate) fn load_options(root: &Path, options: &AnalysisOptions) -> Result<CheckOptions, Error> {
    let config = Config::load(root)?.unwrap_or_default();
    let rules = if !options.rules.is_empty() {
        RuleFilter::Only(options.rules.clone())
    } else if !config.disabled_rules.is_empty() {
        RuleFilter::AllExcept(config.disabled_rules)
    } else {
        RuleFilter::All
    };
    Ok(CheckOptions {
        rules,
        include: options.include.clone(),
        exclude: options.exclude.clone(),
        fail_on: options
            .fail_on
            .map(Severity::from)
            .or(config.fail_on)
            .unwrap_or(Severity::Error),
        thresholds: config.thresholds,
        overrides: config.overrides,
    })
}

fn load_baseline(path: &Path) -> Result<CheckReport, Error> {
    let text = fs::read_to_string(path).map_err(|error| Error::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    astro_diagnostics::parse_report_json(&text)
}

fn finish_check(
    report: &CheckReport,
    options: &CommonOptions,
    threshold: Severity,
) -> Result<ExitCode, Error> {
    if let Some(path) = &options.html {
        write_file(path, astro_diagnostics::render_html(report))?;
    }
    if let Some(target) = &options.json {
        write_json(target, astro_diagnostics::render_json(report))?;
    }
    if !matches!(options.json, Some(JsonOutputTarget::Stdout)) {
        print!("{}", astro_diagnostics::render_text(report));
    }
    if options.verbose {
        eprintln!(
            "Completed check with {} diagnostics.",
            report.diagnostics.len()
        );
    }

    Ok(ExitCode::from(check_code(report, threshold)))
}

pub(crate) fn check_code<D: std::borrow::Borrow<astro_diagnostics::Diagnostic>>(
    report: &CheckReport<D>,
    threshold: Severity,
) -> u8 {
    u8::from(
        report
            .diagnostics
            .iter()
            .any(|d| d.borrow().severity.is_at_least(threshold)),
    )
}

fn finish_diff(
    report: &DiffReport,
    options: &CommonOptions,
    threshold: Severity,
) -> Result<ExitCode, Error> {
    if let Some(path) = &options.html {
        write_file(path, astro_diagnostics::render_diff_html(report))?;
    }
    if let Some(target) = &options.json {
        write_json(target, astro_diagnostics::render_diff_json(report))?;
    }
    if !matches!(options.json, Some(JsonOutputTarget::Stdout)) {
        print!("{}", astro_diagnostics::render_diff_text(report));
    }
    if options.verbose {
        eprintln!("Completed diff with {} changes.", report.changes.len());
    }

    let failed = report.changes.iter().any(|change| {
        matches!(
            change.kind,
            DiagnosticChangeKind::New | DiagnosticChangeKind::Worsened
        ) && change.diagnostic.severity.is_at_least(threshold)
    });
    Ok(diagnostic_exit_code(failed))
}

fn diagnostic_exit_code(failed: bool) -> ExitCode {
    if failed {
        ExitCode::from(EXIT_DIAGNOSTICS)
    } else {
        ExitCode::SUCCESS
    }
}

fn write_file(path: &Path, content: String) -> Result<(), Error> {
    fs::write(path, content).map_err(|error| Error::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

fn write_json(target: &JsonOutputTarget, json: String) -> Result<(), Error> {
    match target {
        JsonOutputTarget::Stdout => {
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(json.as_bytes())
                .and_then(|()| stdout.write_all(b"\n"))
                .map_err(|error| Error::Io {
                    path: PathBuf::from("-"),
                    message: error.to_string(),
                })
        }
        JsonOutputTarget::File(path) => write_file(path, json),
    }
}
