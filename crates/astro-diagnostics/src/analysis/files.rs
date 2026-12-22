//! Source selection, path lookup and summary counts for one workspace check.

use std::path::Path;

use glob::Pattern;

use crate::{
    astro::{view::PageView, FactsStore},
    facts::FileId,
    repo::{Workspace, WorkspaceFile, WorkspaceFileKind},
};

use super::{
    paths::posix_path,
    routes::{build_route_index, RouteIndex},
};

/// Selected file IDs, summary counts and relative routes are stable across
/// edits. Bind these to the current workspace when reading page data.
pub(super) struct AnalysisFiles {
    /// Ascending IDs, with gaps for filters and non-pages.
    pub(super) pages: Vec<FileId>,
    pub(super) app_counts: Vec<(usize, usize)>,
    pub(super) routes: Vec<Option<RouteIndex>>,
}

/// A borrowed view of a page, selected for reporting.
#[derive(Clone, Copy)]
pub(crate) struct AnalyzedFile<'a> {
    pub(super) app_root: &'a Path,
    pub file: &'a WorkspaceFile,
    pub id: FileId,
    pub facts: PageView<'a>,
    pub source: &'a str,
}

impl AnalysisFiles {
    pub(super) fn new(
        workspace: &Workspace,
        facts: &FactsStore,
        include: &[Pattern],
        exclude: &[Pattern],
        check_routes: bool,
    ) -> Self {
        let mut pages = Vec::with_capacity(facts.records.len());
        let mut counts = vec![0; workspace.apps.len()];
        let mut markdown = vec![false; workspace.apps.len()];
        for (n, record) in facts.records.iter().enumerate() {
            let (a, i) = record.position;
            let file = &workspace.apps[a].files[i];
            if file.kind == WorkspaceFileKind::Component
                || !matches_filters(&file.relative_path, include, exclude)
            {
                continue;
            }
            counts[a] += 1;
            // Public assets count towards the summary but have no page facts.
            if file.kind != WorkspaceFileKind::PublicAsset {
                pages.push(FileId(n));
                markdown[a] |= matches!(
                    file.kind,
                    WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
                );
            }
        }
        let app_counts = counts
            .into_iter()
            .enumerate()
            .filter(|(_, count)| *count > 0)
            .collect();
        let routes = workspace
            .apps
            .iter()
            .zip(markdown)
            .map(|(app, has_sources)| {
                if check_routes && has_sources {
                    build_route_index(app)
                } else {
                    None
                }
            })
            .collect();
        Self {
            pages,
            app_counts,
            routes,
        }
    }
}

/// Build output uses the same filters, even though its paths are outside the source index.
pub(super) fn matches_filters(path: &Path, include: &[Pattern], exclude: &[Pattern]) -> bool {
    if include.is_empty() && exclude.is_empty() {
        return true;
    }
    let path = posix_path(path);
    (include.is_empty() || include.iter().any(|pattern| pattern.matches(&path)))
        && !exclude.iter().any(|pattern| pattern.matches(&path))
}
