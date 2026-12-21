//! Source selection, path lookup and summary counts for one workspace check.

use std::{collections::HashSet, path::Path};

use glob::Pattern;

use crate::{
    astro::{Facts, FactsStore},
    repo::{App, Workspace, WorkspaceFile, WorkspaceFileKind},
};

use super::paths::posix_path;

pub(super) struct AnalysisFiles<'a> {
    pub(super) pages: Vec<AnalyzedFile<'a>>,
    pub(super) paths: HashSet<&'a Path>,
    pub(super) app_counts: Vec<(&'a App, usize)>,
}

/// A borrowed view of a page, including its eligibility for reporting.
#[derive(Clone, Copy)]
pub(crate) struct AnalyzedFile<'a> {
    pub(super) app_root: &'a Path,
    pub file: &'a WorkspaceFile,
    pub facts: &'a Facts,
    pub source: &'a str,
    pub(super) included: bool,
}

impl<'a> AnalysisFiles<'a> {
    pub(super) fn new(
        workspace: &'a Workspace,
        facts: &'a FactsStore,
        include: &[Pattern],
        exclude: &[Pattern],
    ) -> Self {
        let mut pages = Vec::new();
        let mut paths = HashSet::with_capacity(workspace.file_count());
        let mut app_counts = Vec::new();

        for app in &workspace.apps {
            let mut file_count = 0;
            for file in &app.files {
                let path = file.relative_path.as_path();
                // Resolution must still find excluded files and JSX/TSX components.
                paths.insert(path);
                if file.kind == WorkspaceFileKind::Component {
                    continue;
                }

                let included = matches_filters(path, include, exclude);
                file_count += usize::from(included);
                // Public assets count towards the summary but have no page facts.
                if file.kind == WorkspaceFileKind::PublicAsset {
                    continue;
                }

                pages.push(AnalyzedFile {
                    app_root: &app.relative_root,
                    file,
                    included,
                    facts: facts.get(path).expect("every page has facts"),
                    source: facts.source(path).expect("every page has a source"),
                });
            }

            if file_count > 0 {
                app_counts.push((app, file_count));
            }
        }

        Self {
            pages,
            paths,
            app_counts,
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
