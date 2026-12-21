//! Statically-known route enumeration and absolute-link verification.

use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};

use crate::repo::{App, Workspace, WorkspaceFileKind};

use super::paths::{contains_identifier_token, points_to_asset, posix_path, sanitize_link_path};

/// Only apps whose entire route set is visible to static analysis get an index.
#[derive(Debug)]
pub(super) struct RouteIndex {
    /// Extension-stripped page routes (`/guides/setup`) plus `public/` files
    /// verbatim (`/robots.txt`). No trailing slashes except the root `/`.
    static_routes: BTreeSet<String>,
    /// Route prefixes owned by dynamic pages (`[slug]`, `[...rest]`), with a
    /// trailing `/` (`/blog/`); `/` when the dynamic segment is top-level.
    dynamic_prefixes: Vec<String>,
}

pub(super) fn build_route_indexes(workspace: &Workspace) -> HashMap<&Path, RouteIndex> {
    workspace
        .apps
        .iter()
        .filter_map(|app| Some((app.relative_root.as_path(), build_route_index(app)?)))
        .collect()
}

fn build_route_index(app: &App) -> Option<RouteIndex> {
    let mut static_routes = BTreeSet::new();
    let mut dynamic_prefixes = Vec::new();

    for file in &app.files {
        let app_relative = if app.relative_root == Path::new(".") {
            file.relative_path.as_path()
        } else {
            file.relative_path
                .strip_prefix(&app.relative_root)
                .unwrap_or(&file.relative_path)
        };

        match file.kind {
            WorkspaceFileKind::PublicAsset => {
                if let Ok(public_path) = app_relative.strip_prefix("public") {
                    static_routes.insert(format!("/{}", posix_path(public_path)));
                }
            }
            WorkspaceFileKind::Astro | WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx => {
                if app_relative.starts_with("src/content") {
                    return None;
                }
                let Ok(page_path) = app_relative.strip_prefix("src/pages") else {
                    continue;
                };
                match route_for_page(page_path) {
                    PageRoute::Static(route) => {
                        static_routes.insert(route);
                    }
                    PageRoute::Dynamic(prefix) => dynamic_prefixes.push(prefix),
                }
            }
            WorkspaceFileKind::Component => {}
        }
    }

    config_permits_route_enumeration(&app.root).then_some(RouteIndex {
        static_routes,
        dynamic_prefixes,
    })
}

enum PageRoute {
    Static(String),
    Dynamic(String),
}

fn route_for_page(page_path: &Path) -> PageRoute {
    let mut segments = Vec::new();
    for component in page_path.components() {
        let text = component.as_os_str().to_string_lossy();
        if text.contains('[') {
            let prefix = if segments.is_empty() {
                "/".to_owned()
            } else {
                format!("/{}/", segments.join("/"))
            };
            return PageRoute::Dynamic(prefix);
        }
        segments.push(text.into_owned());
    }

    if let Some(last) = segments.last_mut() {
        for extension in [".astro", ".mdx", ".md"] {
            if let Some(stripped) = last.strip_suffix(extension) {
                *last = stripped.to_owned();
                break;
            }
        }
    }
    if segments.last().is_some_and(|segment| segment == "index") {
        segments.pop();
    }

    PageRoute::Static(if segments.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", segments.join("/"))
    })
}

/// Whether the app's `astro.config.*` is free of features that create or
/// reshape routes invisibly to static analysis. Keyword presence anywhere in
/// the config counts, but only as a standalone identifier token (sound-first:
/// a comment mentioning `redirects` still closes the gate rather than risking
/// false positives, while `baseUrl`/`database` no longer close it over the
/// substring `base`).
fn config_permits_route_enumeration(app_root: &Path) -> bool {
    const ROUTE_SHAPING_KEYWORDS: &[&str] = &["redirects", "integrations", "i18n", "base"];
    for name in crate::repo::ASTRO_CONFIG_NAMES {
        if let Ok(text) = std::fs::read_to_string(app_root.join(name)) {
            return !ROUTE_SHAPING_KEYWORDS
                .iter()
                .any(|keyword| contains_identifier_token(&text, keyword));
        }
    }
    false
}

/// Route form used for matching: leading `/`, no trailing slash (except `/`).
fn normalize_route(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

impl RouteIndex {
    pub(super) fn resolves(&self, target: &str) -> bool {
        if points_to_asset(target) {
            return true;
        }
        let Some(clean) = sanitize_link_path(target) else {
            return true;
        };

        let normalized = normalize_route(clean);
        self.static_routes.contains(&normalized)
            || self.dynamic_prefixes.iter().any(|prefix| {
                normalized.starts_with(prefix.as_str()) || format!("{normalized}/") == *prefix
            })
    }
}
