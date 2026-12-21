use std::path::Path;

use crate::{
    analysis, astro, diff as diff_report, repo, CheckOptions, CheckReport, CheckRequest,
    DiffReport, DiffRequest, Error,
};

pub(crate) fn check(request: &CheckRequest) -> Result<CheckReport, Error> {
    check_workspace(&request.root, &request.options)
}

pub(crate) fn diff(request: &DiffRequest) -> Result<DiffReport, Error> {
    let base = check_workspace(&request.base, &request.options)?;
    let head = check_workspace(&request.head, &request.options)?;
    Ok(diff_report::compare(&base, &head))
}

fn check_workspace(root: &Path, options: &CheckOptions) -> Result<CheckReport, Error> {
    let selection = analysis::select(&options.rules)?;
    let workspace = repo::load_workspace(root)?;
    let facts = astro::collect_facts(&workspace, &selection.needs);
    let context = analysis::build_context(&workspace, &facts, options, selection)?;
    let diagnostics = analysis::run(&context);
    Ok(CheckReport::new(context.workspace_summary(), diagnostics))
}
