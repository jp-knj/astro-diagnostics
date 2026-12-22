//! One workspace per process. The input producer owns change detection.
use std::{
    io::{self, BufRead, Write},
    path::{Component, PathBuf},
    process::ExitCode,
};

use astro_diagnostics::{CheckReport, Error, WorkspaceSession, WorkspaceUpdate};
use serde::{Deserialize, Serialize};

use crate::{
    cli::SessionCommand,
    commands::{check_code, load_options, EXIT_INVOCATION_ERROR},
    profile::CommandTimer,
};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Refresh {},
    Update { paths: Vec<PathBuf> },
}

#[derive(Serialize)]
struct Reply<'a> {
    exit_code: u8,
    report: CheckReport<&'a serde_json::value::RawValue>,
    /// The first request opens a complete workspace.
    update: Option<Counts>,
}

#[derive(Serialize)]
struct Counts {
    reparsed: usize,
    evaluated: usize,
    rebuilt: bool,
}

impl From<WorkspaceUpdate> for Counts {
    fn from(update: WorkspaceUpdate) -> Self {
        Self {
            reparsed: update.parsed.len(),
            evaluated: update.evaluated.len(),
            rebuilt: update.rebuilt,
        }
    }
}

fn respond(
    command: &SessionCommand,
    session: &mut Option<WorkspaceSession>,
    input: &[u8],
) -> Result<Vec<u8>, Error> {
    let request: Request = serde_json::from_slice(input)
        .map_err(|error| Error::Analysis(format!("Invalid session request: {error}")))?;
    if let Request::Update { paths } = &request {
        for path in paths {
            if path.as_os_str().is_empty()
                || path
                    .components()
                    .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
            {
                return Err(Error::Analysis(format!(
                    "Expected a workspace-relative path without '..': {}",
                    path.display()
                )));
            }
        }
    }
    let mut timer = CommandTimer::new(&command.options, [])?;
    let options = timer.phase("configuration", || {
        load_options(&command.path, &command.options)
    })?;
    let (workspace, update) = match session {
        None => {
            let opened = timer.analyze(
                command.path.as_path(),
                WorkspaceSession::open,
                WorkspaceSession::open_profiled,
            )?;
            (session.insert(opened), None)
        }
        Some(workspace) => {
            let changes = match request {
                Request::Refresh {} => timer.analyze(
                    &mut *workspace,
                    WorkspaceSession::refresh,
                    WorkspaceSession::refresh_profiled,
                )?,
                Request::Update { paths } => timer.analyze(
                    &mut *workspace,
                    |ws| ws.update(&paths),
                    |ws| ws.update_profiled(&paths),
                )?,
            };
            (workspace, Some(Counts::from(changes)))
        }
    };
    let report = timer.analyze(
        workspace,
        |ws| ws.check_shared(&options),
        |ws| ws.check_shared_profiled(&options),
    )?;
    let bytes = timer
        .phase("report", || {
            let exit_code = check_code(&report, options.fail_on);
            let diagnostics = report
                .diagnostics
                .iter()
                .map(astro_diagnostics::SharedDiagnostic::compact_json)
                .collect::<Result<Vec<_>, _>>()?;
            serde_json::to_vec(&Reply {
                exit_code,
                report: CheckReport {
                    schema_version: report.schema_version,
                    workspace: report.workspace,
                    diagnostics,
                },
                update,
            })
        })
        .map_err(|error| Error::Analysis(error.to_string()))?;
    timer.finish(&command.options, "cli_session")?;
    Ok(bytes)
}

pub(crate) fn run(command: &SessionCommand) -> Result<ExitCode, Error> {
    let mut session = None;
    let mut stdout = io::stdout().lock();
    let stream_error = |error: io::Error| Error::Io {
        path: "-".into(),
        message: error.to_string(),
    };
    for line in io::stdin().lock().split(b'\n') {
        let input = line.map_err(stream_error)?;
        let bytes = match respond(command, &mut session, &input) {
            Ok(bytes) => bytes,
            Err(error) => {
                // The rejected request may have described an edit. Start from
                // disk on the next request, even if it reports no changes.
                session = None;
                serde_json::json!({"exit_code": EXIT_INVOCATION_ERROR, "error": error.to_string()})
                    .to_string()
                    .into_bytes()
            }
        };
        stdout
            .write_all(&bytes)
            .and_then(|()| stdout.write_all(b"\n"))
            .and_then(|()| stdout.flush())
            .map_err(stream_error)?;
    }
    Ok(ExitCode::SUCCESS)
}
