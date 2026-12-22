use crate::{
    analysis, astro, diff as diff_report, profile::Recorder, repo, CheckOptions, CheckReport,
    CheckRequest, DiffReport, DiffRequest, Error,
};

pub(crate) fn check(request: &CheckRequest, r: &mut Recorder<'_>) -> Result<CheckReport, Error> {
    let workspace = r.phase("discovery", |_| repo::load_workspace(&request.root))?;
    let facts = astro::collect_facts(&workspace, r);
    check_once(&workspace, facts, &request.options, r)
}

pub(crate) fn diff(request: &DiffRequest, r: &mut Recorder<'_>) -> Result<DiffReport, Error> {
    let (session, head_workspace) = r.phase("prepare", |r| {
        r.join(
            "base_open",
            |r| crate::WorkspaceSession::open_with(&request.base, r),
            "head_discovery",
            |_| repo::load_workspace(&request.head),
        )
    });
    // Preserve base error precedence even if head discovery failed first.
    let mut session = session?;
    let base = r.phase("base_check", |r| session.check_with(&request.options, r))?;
    let head_workspace = head_workspace?;
    r.phase("head_refresh", |r| {
        session.refresh_workspace(head_workspace, r)
    });
    let head = r.phase("head_check", |r| session.into_report(&request.options, r))?;
    Ok(r.phase("compare", |_| diff_report::compare(&base, &head)))
}

pub(crate) fn check_once(
    workspace: &repo::Workspace,
    facts: astro::FactsStore,
    options: &CheckOptions,
    r: &mut Recorder<'_>,
) -> Result<CheckReport, Error> {
    let report = r.phase("analysis", |r| {
        let context = r.phase("context", |r| {
            analysis::build_context(workspace, &facts, options, None, r)
        })?;
        let diagnostics = analysis::run(&context, r);
        r.count("diagnostics", diagnostics.len());
        Ok(CheckReport::new(context.workspace_summary(), diagnostics))
    });
    r.phase("cleanup", |_| facts.release());
    report
}

pub(crate) fn check_facts<T>(
    workspace: &repo::Workspace,
    facts: &astro::FactsStore,
    options: &CheckOptions,
    cache: &mut analysis::DiagnosticCache,
    r: &mut Recorder<'_>,
    project: fn(&crate::SharedDiagnostic) -> T,
) -> Result<CheckReport<T>, Error> {
    r.phase("analysis", |r| {
        let context = r.phase("context", |r| {
            analysis::build_context(workspace, facts, options, Some(cache), r)
        })?;
        let diagnostics = analysis::run_session(&context, cache, r, project);
        r.count("diagnostics", diagnostics.len());
        Ok(CheckReport {
            schema_version: crate::SchemaVersion::CURRENT,
            workspace: context.workspace_summary(),
            diagnostics,
        })
    })
}
