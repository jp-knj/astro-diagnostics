//! Path, link-target, and file-classification utilities shared across the
//! analysis layer.

use std::{
    ffi::OsStr,
    path::{Component, Path, PathBuf},
};

use crate::{
    astro::LinkTarget,
    repo::{WorkspaceFile, WorkspaceFileKind},
};

/// File extensions that denote a static asset rather than a doc route.
const ASSET_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "svg", "webp", "avif", "ico", "bmp", "pdf", "zip", "gz", "tar",
    "mp4", "webm", "mov", "mp3", "wav", "ogg", "woff", "woff2", "ttf", "otf", "eot", "csv", "json",
    "txt", "xml", "wasm",
];

pub(super) fn points_to_asset(target: &str) -> bool {
    let Some(path) = sanitize_link_path(target) else {
        return false;
    };
    Path::new(path)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|ext| {
            ASSET_EXTENSIONS
                .iter()
                .any(|known| ext.eq_ignore_ascii_case(known))
        })
}

pub(super) fn sanitize_link_path(path: &str) -> Option<&str> {
    let without_fragment = path.split('#').next().unwrap_or(path);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);

    (!without_query.is_empty()).then_some(without_query)
}

pub(super) fn sanitize_relative_link_target(target: &LinkTarget) -> Option<&str> {
    sanitize_link_path(target.as_relative_path()?)
}

pub(super) fn link_resolution_candidates(path: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![path.to_path_buf()];

    if path.extension().is_none() {
        candidates.push(path.with_extension("md"));
        candidates.push(path.with_extension("mdx"));
        candidates.push(path.with_extension("astro"));
        candidates.push(path.join("index.md"));
        candidates.push(path.join("index.mdx"));
        candidates.push(path.join("index.astro"));
    }

    candidates
}

pub(super) fn normalize_relative_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();

    for component in path.components() {
        match component {
            Component::CurDir | Component::Prefix(_) | Component::RootDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Normal(part) => normalized.push(part),
        }
    }

    normalized
}

pub(super) fn posix_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub(super) fn file_is_in_app(file: &Path, app_relative_root: &Path) -> bool {
    app_relative_root == Path::new(".") || file.starts_with(app_relative_root)
}

/// Whether a markdown file's location gives it a file-derived route: under
/// `src/pages/` (file-based routing) or `src/content/` (content collections,
/// whose directory tree conventionally mirrors the generated routes).
/// Markdown anywhere else under `src/` (e.g. `src/data/`) reaches the site
/// through `getStaticPaths` with arbitrary permalinks, so resolving its
/// relative links against the file tree proves nothing (sound-first: skip).
pub(crate) fn has_file_derived_route(file: &WorkspaceFile) -> bool {
    if !matches!(
        file.kind,
        WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
    ) {
        return false;
    }

    let mut previous_was_src = false;
    for component in file.relative_path.components() {
        let Some(name) = component.as_os_str().to_str() else {
            continue;
        };
        if previous_was_src && (name == "pages" || name == "content") {
            return true;
        }
        previous_was_src = name == "src";
    }

    false
}

/// Whether `text` contains `token` as a standalone identifier — not as a
/// substring of a longer identifier like `baseUrl` or `database`.
pub(crate) fn contains_identifier_token(text: &str, token: &str) -> bool {
    if token.is_empty() || text.len() < token.len() {
        return false;
    }

    memchr::memmem::find_iter(text.as_bytes(), token.as_bytes()).any(|start| {
        let end = start + token.len();
        let before = text[..start].chars().next_back();
        let after = text[end..].chars().next();
        !before.is_some_and(is_identifier_char) && !after.is_some_and(is_identifier_char)
    })
}

fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
}

pub(super) fn is_content_markdown_file(file: &WorkspaceFile) -> bool {
    if !matches!(
        file.kind,
        WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
    ) {
        return false;
    }

    let mut in_content = false;
    for component in file.relative_path.components() {
        let Some(name) = component.as_os_str().to_str() else {
            continue;
        };
        if name == "content" {
            in_content = true;
        }
        // Non-page fragments: `partials/` (Starlight `<Render>` snippets) and
        // `_`-prefixed files/dirs (Astro's non-routed convention) aren't pages,
        // so page rules like missing/duplicate title must not apply to them.
        if name == "partials" || name.starts_with('_') {
            return false;
        }
    }

    in_content
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sanitize(raw: &str) -> Option<String> {
        sanitize_relative_link_target(&LinkTarget::classify(raw)).map(str::to_owned)
    }

    fn content_file(relative: &str) -> WorkspaceFile {
        WorkspaceFile {
            absolute_path: PathBuf::from("/repo").join(relative),
            relative_path: PathBuf::from(relative),
            kind: WorkspaceFileKind::Mdx,
        }
    }

    #[test]
    fn asset_targets_are_not_validated_as_doc_routes() {
        for raw in ["./images/header.png", "/assets/logo.svg", "docs/data.json"] {
            assert!(points_to_asset(raw), "{raw} should be treated as an asset");
        }
        for raw in ["./guide", "/reference/config/", "page.md"] {
            assert!(!points_to_asset(raw), "{raw} should be a doc route");
        }
    }

    #[test]
    fn non_page_fragments_are_excluded_from_page_rules() {
        assert!(is_content_markdown_file(&content_file(
            "src/content/docs/guide.mdx"
        )));
        assert!(!is_content_markdown_file(&content_file(
            "src/content/partials/card.mdx"
        )));
        assert!(!is_content_markdown_file(&content_file(
            "src/content/docs/_fragment.mdx"
        )));
    }

    #[test]
    fn file_derived_routes_require_src_pages_or_src_content() {
        for path in [
            "src/pages/guide.md",
            "src/content/docs/guide.mdx",
            "apps/web/src/pages/index.md",
        ] {
            assert!(
                has_file_derived_route(&content_file(path)),
                "{path} should have a file-derived route"
            );
        }
        for path in [
            "src/data/post/landing.md",
            "src/snippets/note.mdx",
            "content/outside-src.md",
            "docs/src-less/pages/x.md",
        ] {
            assert!(
                !has_file_derived_route(&content_file(path)),
                "{path} must not have a file-derived route"
            );
        }
    }

    #[test]
    fn identifier_token_matching_requires_word_boundaries() {
        // Route-shaping keywords must close the gate…
        for text in [
            "base: '/docs'",
            "'base': x",
            "// mentions base here",
            "i18n: {}",
        ] {
            let keyword = if text.contains("i18n") {
                "i18n"
            } else {
                "base"
            };
            assert!(
                contains_identifier_token(text, keyword),
                "`{text}` should match `{keyword}` as a token"
            );
        }
        // …but longer identifiers that merely contain them must not.
        for text in [
            "baseUrl: '/'",
            "basePath",
            "database",
            "my_base",
            "rebase",
            "$base2",
        ] {
            assert!(
                !contains_identifier_token(text, "base"),
                "`{text}` must not match `base`"
            );
        }
        assert!(!contains_identifier_token("anything", ""));
        assert!(!contains_identifier_token("A", "AB"));
        assert!(!contains_identifier_token(
            "$Card <Card2 /> _Card Card$",
            "Card"
        ));
        assert!(contains_identifier_token("CardList 例 <Card />", "Card"));
        assert!(contains_identifier_token("例 <挨拶 />", "挨拶"));
    }

    #[test]
    fn relative_paths_pass_through_sanitize() {
        assert_eq!(sanitize("./guide.md"), Some("./guide.md".to_owned()));
        assert_eq!(
            sanitize("../shared/x.mdx"),
            Some("../shared/x.mdx".to_owned())
        );
        assert_eq!(sanitize("section.html"), Some("section.html".to_owned()));
    }

    #[test]
    fn external_uri_schemes_are_rejected() {
        for raw in [
            "http://example.com",
            "https://example.com",
            "mailto:hi@example.com",
            "tel:+15555550100",
            "vscode:extension/eliostruyf.foo",
            "file:///etc/hosts",
            "sms:+15555550100",
            "ssh://git@github.com",
            "git+https://x",
        ] {
            assert_eq!(sanitize(raw), None, "expected None for {raw}");
        }
    }

    #[test]
    fn absolute_paths_and_anchors_are_rejected() {
        assert_eq!(sanitize("/absolute"), None);
        assert_eq!(sanitize("#section"), None);
        assert_eq!(sanitize(""), None);
    }

    #[test]
    fn colon_in_filename_is_not_a_scheme() {
        assert_eq!(sanitize("a:foo"), Some("a:foo".to_owned()));
        assert_eq!(sanitize("ab:"), Some("ab:".to_owned()));
    }

    #[test]
    fn fragment_and_query_are_stripped() {
        assert_eq!(sanitize("guide.md#section"), Some("guide.md".to_owned()));
        assert_eq!(sanitize("guide.md?v=1"), Some("guide.md".to_owned()));
        assert_eq!(
            sanitize("guide.md?v=1#section"),
            Some("guide.md".to_owned())
        );
    }
}
