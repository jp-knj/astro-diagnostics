use std::path::Path;

use crate::{
    analysis, astro, diff as diff_report, repo, CheckOptions, CheckReport, CheckRequest,
    DiffReport, DiffRequest, Error,
};

pub(crate) fn check(request: &CheckRequest) -> Result<CheckReport, Error> {
    check_workspace(&request.root, &request.options)
}

pub(crate) fn diff(request: &DiffRequest) -> Result<DiffReport, Error> {
    let mut session = crate::WorkspaceSession::open(&request.base)?;
    let base = session.check(&request.options)?;
    session.refresh_from(repo::load_workspace(&request.head)?);
    let head = session.check(&request.options)?;
    Ok(diff_report::compare(&base, &head))
}

fn check_workspace(root: &Path, options: &CheckOptions) -> Result<CheckReport, Error> {
    let workspace = repo::load_workspace(root)?;
    let facts = astro::collect_facts(&workspace);
    check_facts(&workspace, &facts, options)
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
