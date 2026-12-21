use crate::{
    analysis, astro, diff as diff_report, repo, CheckOptions, CheckReport, CheckRequest,
    DiffReport, DiffRequest, Error,
};

pub(crate) fn check(request: &CheckRequest) -> Result<CheckReport, Error> {
    let workspace = repo::load_workspace(&request.root)?;
    let facts = astro::collect_facts(&workspace);
    check_once(&workspace, facts, &request.options)
}

pub(crate) fn diff(request: &DiffRequest) -> Result<DiffReport, Error> {
    let mut session = crate::WorkspaceSession::open(&request.base)?;
    let base = session.check(&request.options)?;
    session.refresh_from(repo::load_workspace(&request.head)?);
    let head = session.into_report(&request.options)?;
    Ok(diff_report::compare(&base, &head))
}

pub(crate) fn check_once(
    workspace: &repo::Workspace,
    facts: astro::FactsStore,
    options: &CheckOptions,
) -> Result<CheckReport, Error> {
    let report = check_facts(workspace, &facts, options);
    facts.release();
    report
}

pub(crate) fn check_facts(
    workspace: &repo::Workspace,
    facts: &astro::FactsStore,
    options: &CheckOptions,
) -> Result<CheckReport, Error> {
    let context = analysis::build_context(workspace, facts, options)?;
    let diagnostics = analysis::run(&context);
    Ok(CheckReport::new(context.workspace_summary(), diagnostics))
}
