//! Source selection, path lookup and summary counts for one workspace check.

use std::path::Path;

use glob::Pattern;

use crate::{
    astro::{view::PageView, FactsStore},
    facts::FileId,
    repo::{App, Workspace, WorkspaceFile, WorkspaceFileKind},
};

use super::paths::posix_path;

pub(super) struct AnalysisFiles<'a> {
    /// In ascending `FileId` order, including gaps for filters and non-pages.
    pub(super) pages: Vec<AnalyzedFile<'a>>,
    pub(super) app_counts: Vec<(&'a App, usize)>,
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

impl<'a> AnalysisFiles<'a> {
    pub(super) fn page(&self, id: FileId) -> Option<AnalyzedFile<'a>> {
        let index = self
            .pages
            .binary_search_by_key(&id, |entry| entry.id)
            .ok()?;
        Some(self.pages[index])
    }

    pub(super) fn new(
        workspace: &'a Workspace,
        facts: &'a FactsStore,
        include: &[Pattern],
        exclude: &[Pattern],
    ) -> Self {
        let mut pages = Vec::with_capacity(facts.records.len());
        let mut app_counts: Vec<_> = workspace.apps.iter().map(|app| (app, 0)).collect();
        for (n, record) in facts.records.iter().enumerate() {
            let (a, i) = record.position;
            let app = &workspace.apps[a];
            let file = &app.files[i];
            if file.kind == WorkspaceFileKind::Component
                || !matches_filters(&file.relative_path, include, exclude)
            {
                continue;
            }
            app_counts[a].1 += 1;
            // Public assets count towards the summary but have no page facts.
            if file.kind != WorkspaceFileKind::PublicAsset {
                let id = FileId(n);
                pages.push(AnalyzedFile {
                    app_root: &app.relative_root,
                    file,
                    id,
                    facts: facts.view(id),
                    source: facts.source(id).expect("every page has a source"),
                });
            }
        }
        app_counts.retain(|(_, count)| *count > 0);
        Self { pages, app_counts }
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
