//! Page slug derivation from a workspace file's path.

use crate::repo::{App, WorkspaceFile};

pub(super) fn derive_slug(app: &App, file: &WorkspaceFile) -> String {
    let app_relative = file
        .absolute_path
        .strip_prefix(&app.root)
        .expect("workspace file must live under app root");

    let mut segments = app_relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>();

    if segments.first().is_some_and(|segment| segment == "src") {
        segments.remove(0);
    }

    if segments
        .first()
        .is_some_and(|segment| segment == "pages" || segment == "content")
    {
        segments.remove(0);
    }

    if let Some(last) = segments.last_mut() {
        if let Some(stripped) = strip_known_extension(last) {
            *last = stripped.to_owned();
        }
    }

    if segments.last().is_some_and(|segment| segment == "index") && segments.len() > 1 {
        segments.pop();
    }

    if segments.is_empty() {
        "index".to_owned()
    } else {
        segments.join("/")
    }
}

fn strip_known_extension(file_name: &str) -> Option<&str> {
    file_name
        .strip_suffix(".astro")
        .or_else(|| file_name.strip_suffix(".mdx"))
        .or_else(|| file_name.strip_suffix(".md"))
}
