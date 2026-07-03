//! Execution of the `check` and `diff` subcommands.

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use astro_diagnostics::{
    CheckOptions, CheckRequest, Config, DiagnosticChangeKind, DiffRequest, RuleFilter, RuleId,
    Severity,
};

use crate::cli::{CheckCommand, CommonOptions, DiffCommand, JsonOutputTarget};

const EXIT_CLEAN: u8 = 0;
const EXIT_DIAGNOSTICS: u8 = 1;
const EXIT_INVOCATION_ERROR: u8 = 2;

pub(crate) fn run_check(command: CheckCommand) -> ExitCode {
    let CheckCommand {
        path,
        save_baseline,
        baseline,
        options,
    } = command;

    let config = match Config::load(&path) {
        Ok(config) => config.unwrap_or_default(),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(EXIT_INVOCATION_ERROR);
        }
    };
    let check_options = to_check_options(&options, &config);
    let threshold = check_options.fail_on;

    if options.verbose {
        eprintln!("Loading workspace from {}...", path.display());
    }

    let request = CheckRequest {
        root: path,
        options: check_options,
    };

    let report = match astro_diagnostics::check(&request) {
        Ok(report) => report,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(EXIT_INVOCATION_ERROR);
        }
    };

    if let Some(baseline_path) = &save_baseline {
        if let Err(error) = write_file(baseline_path, astro_diagnostics::render_json(&report)) {
            eprintln!("{error}");
            return ExitCode::from(EXIT_INVOCATION_ERROR);
        }
        if options.verbose {
            eprintln!("Saved baseline to {}.", baseline_path.display());
        }
    }

    // Baseline mode: the deliverable is the regression diff, so `--json` /
    // `--html` and the exit code all describe the diff report.
    if let Some(baseline_path) = &baseline {
        let baseline_report = match load_baseline(baseline_path) {
            Ok(report) => report,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::from(EXIT_INVOCATION_ERROR);
            }
        };
        let diff_report = astro_diagnostics::diff_reports(&baseline_report, &report);

        if let Err(error) = write_diff_outputs(&diff_report, &options) {
            eprintln!("{error}");
            return ExitCode::from(EXIT_INVOCATION_ERROR);
        }
        if !json_goes_to_stdout(&options) {
            print!("{}", astro_diagnostics::render_diff_text(&diff_report));
        }
        if options.verbose {
            eprintln!("Completed diff with {} changes.", diff_report.changes.len());
        }
        return diff_exit_code(&diff_report, threshold);
    }

    if let Err(error) = write_outputs(&report, &options) {
        eprintln!("{error}");
        return ExitCode::from(EXIT_INVOCATION_ERROR);
    }

    if !json_goes_to_stdout(&options) {
        print!("{}", astro_diagnostics::render_text(&report));
    }

    if options.verbose {
        eprintln!(
            "Completed check with {} diagnostics.",
            report.diagnostics.len()
        );
    }

    let has_failing_diagnostics = report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity.is_at_least(threshold));

    if has_failing_diagnostics {
        ExitCode::from(EXIT_DIAGNOSTICS)
    } else {
        ExitCode::from(EXIT_CLEAN)
    }
}

fn load_baseline(path: &Path) -> Result<astro_diagnostics::CheckReport, astro_diagnostics::Error> {
    let text = fs::read_to_string(path).map_err(|error| astro_diagnostics::Error::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    astro_diagnostics::parse_report_json(&text)
}

fn diff_exit_code(report: &astro_diagnostics::DiffReport, threshold: Severity) -> ExitCode {
    let has_failing_changes = report.changes.iter().any(|change| {
        matches!(
            change.kind,
            DiagnosticChangeKind::New | DiagnosticChangeKind::Worsened
        ) && change.diagnostic.severity.is_at_least(threshold)
    });

    if has_failing_changes {
        ExitCode::from(EXIT_DIAGNOSTICS)
    } else {
        ExitCode::from(EXIT_CLEAN)
    }
}

pub(crate) fn run_diff(command: DiffCommand) -> ExitCode {
    let DiffCommand {
        base,
        head,
        options,
    } = command;

    // The head checkout owns the config: it is the state under review.
    let config = match Config::load(&head) {
        Ok(config) => config.unwrap_or_default(),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::from(EXIT_INVOCATION_ERROR);
        }
    };
    let check_options = to_check_options(&options, &config);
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

    match astro_diagnostics::diff(&request) {
        Ok(report) => {
            if let Err(error) = write_diff_outputs(&report, &options) {
                eprintln!("{error}");
                return ExitCode::from(EXIT_INVOCATION_ERROR);
            }

            if !json_goes_to_stdout(&options) {
                print!("{}", astro_diagnostics::render_diff_text(&report));
            }

            if options.verbose {
                eprintln!("Completed diff with {} changes.", report.changes.len());
            }

            diff_exit_code(&report, threshold)
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(EXIT_INVOCATION_ERROR)
        }
    }
}

/// Merges CLI flags with `astro-diagnostics.toml`; explicit flags always win.
fn to_check_options(options: &CommonOptions, config: &Config) -> CheckOptions {
    CheckOptions {
        rules: into_rule_filter(options.rules.clone(), &config.disabled_rules),
        include: options.include.clone(),
        exclude: options.exclude.clone(),
        fail_on: options
            .fail_on
            .map(Severity::from)
            .or(config.fail_on)
            .unwrap_or(Severity::Error),
        thresholds: config.thresholds,
        overrides: config.overrides.clone(),
    }
}

fn json_goes_to_stdout(options: &CommonOptions) -> bool {
    matches!(options.json, Some(JsonOutputTarget::Stdout))
}

fn write_outputs(
    report: &astro_diagnostics::CheckReport,
    options: &CommonOptions,
) -> Result<(), astro_diagnostics::Error> {
    if let Some(html_path) = &options.html {
        write_file(html_path, astro_diagnostics::render_html(report))?;
    }
    if let Some(json_target) = &options.json {
        write_json(json_target, astro_diagnostics::render_json(report))?;
    }
    Ok(())
}

fn write_diff_outputs(
    report: &astro_diagnostics::DiffReport,
    options: &CommonOptions,
) -> Result<(), astro_diagnostics::Error> {
    if let Some(html_path) = &options.html {
        write_file(html_path, astro_diagnostics::render_diff_html(report))?;
    }
    if let Some(json_target) = &options.json {
        write_json(json_target, astro_diagnostics::render_diff_json(report))?;
    }
    Ok(())
}

fn write_file(path: &Path, content: String) -> Result<(), astro_diagnostics::Error> {
    fs::write(path, content).map_err(|error| astro_diagnostics::Error::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

fn write_json(target: &JsonOutputTarget, json: String) -> Result<(), astro_diagnostics::Error> {
    match target {
        JsonOutputTarget::Stdout => {
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(json.as_bytes())
                .and_then(|()| stdout.write_all(b"\n"))
                .map_err(|error| astro_diagnostics::Error::Io {
                    path: PathBuf::from("-"),
                    message: error.to_string(),
                })
        }
        JsonOutputTarget::File(path) => {
            fs::write(path, json).map_err(|error| astro_diagnostics::Error::Io {
                path: path.clone(),
                message: error.to_string(),
            })
        }
    }
}

fn into_rule_filter(rules: Vec<RuleId>, disabled: &[RuleId]) -> RuleFilter {
    if !rules.is_empty() {
        RuleFilter::Only(rules)
    } else if !disabled.is_empty() {
        RuleFilter::AllExcept(disabled.to_vec())
    } else {
        RuleFilter::All
    }
}
