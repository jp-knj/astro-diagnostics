//! Validation of links in final Astro build output.
//!
//! Source analysis cannot enumerate routes created by integrations,
//! `getStaticPaths`, redirects, or content collections. A fresh `dist/`
//! directory is different: it is the concrete site the browser will receive.
//! This module discovers that output automatically and validates rendered
//! links against rendered pages, assets, and element IDs.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

use crate::{
    astro::{self, LinkFact},
    fingerprint,
    repo::{App, Workspace},
    span::Span,
    Diagnostic, Error, Severity,
};

const BUILD_DIR_NAME: &str = "dist";
const ASTRO_CONFIG_NAMES: &[&str] = &[
    "astro.config.ts",
    "astro.config.js",
    "astro.config.mjs",
    "astro.config.cjs",
];

pub(crate) enum BuiltSiteCheck {
    Ready(BuiltSite),
    Stale { report_path: PathBuf },
}

pub(crate) struct BuiltSite {
    pages: Vec<BuiltPage>,
    page_targets: BTreeMap<String, usize>,
    asset_targets: BTreeSet<String>,
    /// `Some` when Astro's base is absent or a string literal. `None` means a
    /// dynamic base was detected; absolute links that cannot be matched
    /// directly are then skipped rather than falsely reported.
    base: Option<String>,
}

struct BuiltPage {
    report_path: PathBuf,
    document_url: String,
    canonical_target: String,
    source: Box<str>,
    links: Vec<LinkFact>,
    ids: BTreeSet<Box<str>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Page(usize),
    Asset,
}

impl BuiltSiteCheck {
    pub(crate) fn discover(workspace: &Workspace, app: &App) -> Result<Option<Self>, Error> {
        let build_root = app.root.join(BUILD_DIR_NAME);
        if !build_root.is_dir() {
            return Ok(None);
        }

        let output_files = collect_files_recursive(&build_root)?;
        if !output_files.iter().any(|path| is_html(path)) {
            return Ok(None);
        }

        let report_path = report_path(&workspace.root, &build_root);
        if !build_is_fresh(app, &output_files)? {
            return Ok(Some(Self::Stale { report_path }));
        }

        Ok(Some(Self::Ready(BuiltSite::load(
            workspace,
            app,
            &build_root,
            output_files,
        )?)))
    }

    pub(crate) fn diagnostics(&self, rule_id: &str) -> Vec<Diagnostic> {
        match self {
            Self::Ready(site) => site.diagnostics(rule_id),
            Self::Stale { report_path } => vec![Diagnostic {
                rule: rule_id.into(),
                severity: Severity::Info,
                path: Some(report_path.clone()),
                line: None,
                message: "Skipped rendered-link validation because `dist/` is older than the Astro source."
                    .into(),
                help: Some(
                    "Run `astro build` and then run `astro-diagnostics check` again."
                        .into(),
                ),
                fingerprint: fingerprint::compute(rule_id, report_path, "", Span::empty(0)),
            }],
        }
    }
}

impl BuiltSite {
    fn load(
        workspace: &Workspace,
        app: &App,
        build_root: &Path,
        output_files: Vec<PathBuf>,
    ) -> Result<Self, Error> {
        let mut pages = Vec::new();
        let mut asset_targets = BTreeSet::new();

        for path in output_files {
            let relative = path
                .strip_prefix(build_root)
                .expect("collected build file must live under build root");
            if !is_html(&path) {
                asset_targets.insert(url_path(relative));
                continue;
            }

            let source = read_utf8(&path)?;
            let rendered = astro::parse_rendered_html(&source);
            let (document_url, canonical_target) = html_urls(relative);
            pages.push(BuiltPage {
                report_path: report_path(&workspace.root, &path),
                document_url,
                canonical_target,
                source: source.into_boxed_str(),
                links: rendered.links,
                ids: rendered.ids,
            });
        }

        let mut page_targets = BTreeMap::new();
        for (index, page) in pages.iter().enumerate() {
            for alias in html_aliases(&page.document_url, &page.canonical_target) {
                page_targets.entry(alias).or_insert(index);
            }
        }

        Ok(Self {
            pages,
            page_targets,
            asset_targets,
            base: read_literal_base(&app.root)?,
        })
    }

    fn diagnostics(&self, rule_id: &str) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for page in &self.pages {
            for link in &page.links {
                let raw = link.target.as_str().trim();
                let Some(problem) = self.validate_link(page, raw) else {
                    continue;
                };

                diagnostics.push(Diagnostic {
                    rule: rule_id.into(),
                    severity: Severity::Error,
                    path: Some(page.report_path.clone()),
                    line: link.line,
                    message: problem,
                    help: Some(
                        "Fix the source link, rebuild the Astro site, and run the check again."
                            .into(),
                    ),
                    fingerprint: fingerprint::compute(
                        rule_id,
                        &page.report_path,
                        &page.source,
                        link.span,
                    ),
                });
            }
        }

        diagnostics
    }

    fn validate_link(&self, page: &BuiltPage, raw: &str) -> Option<String> {
        if raw.is_empty() || raw.starts_with("//") || has_uri_scheme(raw) {
            return None;
        }

        let (before_fragment, fragment) = raw
            .split_once('#')
            .map_or((raw, None), |(path, hash)| (path, Some(hash)));
        let link_path = before_fragment.split('?').next().unwrap_or(before_fragment);

        let target_path = if link_path.is_empty() {
            page.canonical_target.clone()
        } else if link_path.starts_with('/') {
            self.resolve_absolute_path(link_path)?
        } else {
            resolve_relative_url(&page.document_url, link_path)
        };

        match self.target(&target_path) {
            Some(Target::Asset) => None,
            Some(Target::Page(index)) => {
                let fragment = fragment.filter(|fragment| !fragment.is_empty())?;
                let decoded = percent_decode(fragment);
                if is_placeholder_fragment(&decoded)
                    || decoded.eq_ignore_ascii_case("top")
                    || self.pages[index].ids.contains(decoded.as_str())
                {
                    None
                } else {
                    Some(format!(
                        "Rendered link `{raw}` points to missing fragment `#{fragment}` in `{target_path}`."
                    ))
                }
            }
            None => Some(format!(
                "Rendered link `{raw}` points to missing build output `{target_path}`."
            )),
        }
    }

    fn resolve_absolute_path(&self, path: &str) -> Option<String> {
        let direct = normalize_url_path(&percent_decode(path));
        if self.target(&direct).is_some() {
            return Some(direct);
        }

        let base = self.base.as_deref()?;
        if base == "/" {
            return Some(direct);
        }
        if direct == base {
            return Some("/".into());
        }
        direct
            .strip_prefix(base)
            .filter(|rest| rest.starts_with('/'))
            .map(normalize_url_path)
    }

    fn target(&self, path: &str) -> Option<Target> {
        let normalized = normalize_url_path(path);
        if let Some(index) = self.page_targets.get(&normalized) {
            return Some(Target::Page(*index));
        }
        self.asset_targets
            .contains(&normalized)
            .then_some(Target::Asset)
    }
}

fn build_is_fresh(app: &App, output_files: &[PathBuf]) -> Result<bool, Error> {
    let newest_output = newest_modified(output_files)?;
    let input_files = collect_build_inputs(app)?;
    let newest_input = newest_modified(&input_files)?;
    Ok(newest_input <= newest_output)
}

fn collect_build_inputs(app: &App) -> Result<Vec<PathBuf>, Error> {
    let mut paths = Vec::new();
    for directory in [app.root.join("src"), app.root.join("public")] {
        if directory.is_dir() {
            paths.extend(collect_files_recursive(&directory)?);
        }
    }
    for name in ASTRO_CONFIG_NAMES.iter().copied().chain([
        "package.json",
        "pnpm-lock.yaml",
        "package-lock.json",
        "yarn.lock",
        "bun.lock",
        "bun.lockb",
    ]) {
        let path = app.root.join(name);
        if path.is_file() {
            paths.push(path);
        }
    }
    Ok(paths)
}

fn newest_modified(paths: &[PathBuf]) -> Result<SystemTime, Error> {
    let mut newest = SystemTime::UNIX_EPOCH;
    for path in paths {
        let modified = fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .map_err(|error| Error::Io {
                path: path.clone(),
                message: error.to_string(),
            })?;
        newest = newest.max(modified);
    }
    Ok(newest)
}

fn collect_files_recursive(root: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut files = Vec::new();
    visit_files(root, &mut files)?;
    files.sort();
    Ok(files)
}

fn visit_files(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), Error> {
    let mut entries = fs::read_dir(directory)
        .map_err(|error| Error::Io {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Error::Io {
            path: directory.to_path_buf(),
            message: error.to_string(),
        })?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| Error::Io {
            path: path.clone(),
            message: error.to_string(),
        })?;
        if file_type.is_dir() {
            visit_files(&path, files)?;
        } else if file_type.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn read_utf8(path: &Path) -> Result<String, Error> {
    let bytes = fs::read(path).map_err(|error| Error::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;
    String::from_utf8(bytes).map_err(|error| Error::Parse {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

fn is_html(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("html"))
}

fn report_path(workspace_root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(workspace_root)
        .unwrap_or(path)
        .to_path_buf()
}

fn url_path(relative: &Path) -> String {
    normalize_url_path(&format!("/{}", posix_path(relative)))
}

fn html_urls(relative: &Path) -> (String, String) {
    let relative_text = posix_path(relative);
    if relative_text == "index.html" {
        return ("/".into(), "/".into());
    }
    if let Some(parent) = relative_text.strip_suffix("/index.html") {
        let canonical = normalize_url_path(&format!("/{parent}"));
        return (format!("{canonical}/"), canonical);
    }

    let document_url = normalize_url_path(&format!("/{relative_text}"));
    let canonical = document_url
        .strip_suffix(".html")
        .unwrap_or(&document_url)
        .to_owned();
    (document_url, canonical)
}

fn html_aliases(document_url: &str, canonical: &str) -> Vec<String> {
    let mut aliases = vec![
        normalize_url_path(document_url),
        normalize_url_path(canonical),
    ];
    if canonical == "/" {
        aliases.push("/index.html".into());
    } else if document_url.ends_with('/') {
        aliases.push(format!("{canonical}/index.html"));
    }
    aliases.sort();
    aliases.dedup();
    aliases
}

fn resolve_relative_url(document_url: &str, target: &str) -> String {
    let base = if document_url.ends_with('/') {
        PathBuf::from(document_url.trim_start_matches('/'))
    } else {
        Path::new(document_url.trim_start_matches('/'))
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf()
    };
    let decoded = percent_decode(target);
    normalize_url_path(&format!("/{}", posix_path(&base.join(decoded))))
}

fn normalize_url_path(path: &str) -> String {
    let mut segments = Vec::new();
    for component in Path::new(path).components() {
        match component {
            Component::CurDir | Component::Prefix(_) | Component::RootDir => {}
            Component::ParentDir => {
                segments.pop();
            }
            Component::Normal(segment) => segments.push(segment.to_string_lossy().into_owned()),
        }
    }
    if segments.is_empty() {
        "/".into()
    } else {
        format!("/{}", segments.join("/"))
    }
}

fn read_literal_base(app_root: &Path) -> Result<Option<String>, Error> {
    for name in ASTRO_CONFIG_NAMES {
        let path = app_root.join(name);
        if !path.is_file() {
            continue;
        }
        let source = read_utf8(&path)?;
        if !contains_base_property(&source) {
            return Ok(Some("/".into()));
        }
        return Ok(extract_quoted_property(&source, "base").map(|base| {
            let normalized = normalize_url_path(&base);
            if normalized == "/" {
                normalized
            } else {
                normalized.trim_end_matches('/').to_owned()
            }
        }));
    }
    Ok(Some("/".into()))
}

fn contains_base_property(source: &str) -> bool {
    source
        .match_indices("base")
        .any(|(index, _)| property_colon(source, index + "base".len()).is_some())
}

fn extract_quoted_property(source: &str, name: &str) -> Option<String> {
    for (index, _) in source.match_indices(name) {
        let Some(colon) = property_colon(source, index + name.len()) else {
            continue;
        };
        let rest = source[colon + 1..].trim_start();
        let quote = rest.as_bytes().first().copied()?;
        if !matches!(quote, b'\'' | b'"') {
            continue;
        }
        let end = rest[1..].find(char::from(quote))? + 1;
        return Some(rest[1..end].to_owned());
    }
    None
}

fn property_colon(source: &str, after_name: usize) -> Option<usize> {
    let before = source[..after_name - "base".len()].chars().next_back();
    if before.is_some_and(|character| character.is_alphanumeric() || character == '_') {
        return None;
    }
    let whitespace = source[after_name..]
        .chars()
        .take_while(|character| character.is_whitespace())
        .map(char::len_utf8)
        .sum::<usize>();
    let colon = after_name + whitespace;
    (source.as_bytes().get(colon) == Some(&b':')).then_some(colon)
}

/// Fragments that are conventional no-op placeholders rather than real anchors.
///
/// `href="#_"` is an idiomatic "do nothing / handled by JavaScript" link and is
/// emitted by interactive and demo components (e.g. Starlight's sidebar
/// preview). It never resolves to an element with `id="_"`, so validating it as
/// a real fragment floods healthy sites with false positives. Bare `#` links
/// carry an empty fragment and are already skipped before this check.
fn is_placeholder_fragment(fragment: &str) -> bool {
    fragment == "_"
}

fn has_uri_scheme(target: &str) -> bool {
    let Some(colon) = target.find(':') else {
        return false;
    };
    let mut chars = target[..colon].chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && chars.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
        })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            if let (Some(high), Some(low)) =
                (hex_value(bytes[index + 1]), hex_value(bytes[index + 2]))
            {
                decoded.push((high << 4) | low);
                index += 3;
                continue;
            }
        }
        decoded.push(bytes[index]);
        index += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| value.to_owned())
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn posix_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_output_paths_have_route_aliases() {
        let (document, canonical) = html_urls(Path::new("guides/setup/index.html"));
        assert_eq!(document, "/guides/setup/");
        assert_eq!(canonical, "/guides/setup");
        assert_eq!(
            html_aliases(&document, &canonical),
            vec!["/guides/setup", "/guides/setup/index.html"]
        );

        let (document, canonical) = html_urls(Path::new("404.html"));
        assert_eq!(document, "/404.html");
        assert_eq!(canonical, "/404");
        assert_eq!(
            html_aliases(&document, &canonical),
            vec!["/404", "/404.html"]
        );
    }

    #[test]
    fn relative_urls_resolve_from_the_rendered_document_url() {
        assert_eq!(
            resolve_relative_url("/guides/setup/", "../install/"),
            "/guides/install"
        );
        assert_eq!(
            resolve_relative_url("/404.html", "assets/x.css"),
            "/assets/x.css"
        );
    }

    #[test]
    fn placeholder_fragments_are_not_real_anchors() {
        assert!(is_placeholder_fragment("_"));
        assert!(!is_placeholder_fragment("section"));
        assert!(!is_placeholder_fragment("top"));
        assert!(!is_placeholder_fragment(""));
    }

    #[test]
    fn percent_encoded_fragments_decode_as_utf8() {
        assert_eq!(percent_decode("caf%C3%A9"), "café");
        assert_eq!(percent_decode("plain"), "plain");
        assert_eq!(resolve_relative_url("/", "caf%C3%A9/"), "/café");
    }
}
