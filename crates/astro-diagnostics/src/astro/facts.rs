//! Per-file fact records and the workspace-wide fact store.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::OnceLock,
};

use crate::profile::{FileClock, Recorder};
use crate::repo::{App, Workspace, WorkspaceFile, WorkspaceFileKind};

use super::{
    headings::HeadingFact,
    images::{ComponentImageFact, ImageTagFact},
    imports::ImportFact,
    islands::IslandUse,
    links::LinkFact,
    props::PropDeclarations,
    slug::Slug,
    suppress::Suppression,
    tree,
    warning::ParseWarning,
};

#[derive(Debug, Default)]
pub(crate) struct FactsStore {
    pub(crate) analysis: crate::WorkspaceAnalysis,
    pub(crate) components: OnceLock<crate::analysis::ComponentIndex>,
    pub(crate) by_path: HashMap<PathBuf, Facts>,
    pub(crate) sources: HashMap<PathBuf, Box<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) frontmatter: BTreeMap<Box<str>, Box<str>>,
    pub(crate) frontmatter_non_empty_lines: usize,
    pub(crate) imports: Vec<ImportFact>,
    /// These depend only on this page. Replacing it drops both caches.
    pub(crate) unused_imports: OnceLock<BTreeSet<Box<str>>>,
    pub(crate) anchors: OnceLock<Box<super::AnchorSet>>,
    pub(crate) headings: Vec<HeadingFact>,
    pub(crate) islands: Vec<IslandUse>,
    pub(crate) links: Vec<LinkFact>,
    pub(crate) images: Vec<ImageTagFact>,
    pub(crate) component_images: Vec<ComponentImageFact>,
    pub(crate) tree: Vec<tree::Node>,
    pub(crate) prop_declarations: PropDeclarations,
    pub(crate) slug: Slug,
    pub(crate) parse_warnings: Vec<ParseWarning>,
    pub(crate) suppressions: Vec<Suppression>,
}

pub(crate) fn collect_source_facts(workspace: &Workspace) -> crate::WorkspaceAnalysis {
    collect(workspace, Mode::Sources, &mut Recorder::default()).analysis
}

pub(crate) fn collect_facts(workspace: &Workspace, r: &mut Recorder<'_>) -> FactsStore {
    r.phase("facts", |r| collect(workspace, Mode::Check, r))
}

pub(crate) fn collect_session(workspace: &Workspace, r: &mut Recorder<'_>) -> FactsStore {
    r.phase("facts", |r| collect(workspace, Mode::Session, r))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Sources,
    Check,
    Session,
}

pub(crate) type Extracted = (Option<crate::FileFacts>, Option<Facts>, Box<str>);

fn decode_source(bytes: Vec<u8>) -> Result<String, std::string::FromUtf8Error> {
    // The SIMD validator borrows its input. Copy only for non-ASCII sources
    // large enough for vectorized validation to pay for that allocation.
    if bytes.len() >= 128 && !bytes.is_ascii() {
        if let Ok(source) = simdutf8::basic::from_utf8(&bytes) {
            return Ok(source.to_owned());
        }
    }
    // Reuse the read buffer and retain Rust's precise byte offsets on errors.
    String::from_utf8(bytes)
}

pub(crate) fn extract_file(
    app: &App,
    file: &WorkspaceFile,
    input: std::io::Result<Vec<u8>>,
    timer: &mut FileClock<'_>,
) -> Extracted {
    let path = &file.relative_path;
    let native = matches!(
        file.kind,
        WorkspaceFileKind::Astro | WorkspaceFileKind::Component
    );
    let source = timer.time(
        |t| &mut t.validate_ns,
        || {
            input
                .map_err(|error| error.to_string())
                .and_then(|bytes| decode_source(bytes).map_err(|error| error.to_string()))
        },
    );
    match source {
        Ok(source) => {
            let snapshot = native.then(|| {
                crate::facts::extract::file(path, &source, timer).expect("indexed source extension")
            });
            let page = match file.kind {
                WorkspaceFileKind::Markdown => {
                    Some(super::parse_markdown_file(app, file, &source, timer))
                }
                WorkspaceFileKind::Mdx => Some(super::parse_mdx_file(app, file, &source, timer)),
                _ => None,
            };
            (snapshot, page, source.into_boxed_str())
        }
        Err(message) => {
            if let Some(t) = &mut timer.0 {
                t.status = "unreadable";
            }
            let snapshot = native.then(|| {
                let mut f = crate::facts::extract::empty(path, "");
                f.lines.clear();
                f.issues.push(crate::facts::ParseIssue {
                    span: crate::Span::empty(0),
                    message: message.clone(),
                });
                f
            });
            let page = (file.kind != WorkspaceFileKind::Component)
                .then(|| super::unreadable_file_facts(app, file, &message));
            (snapshot, page, "".into())
        }
    }
}

fn collect(workspace: &Workspace, mode: Mode, r: &mut Recorder<'_>) -> FactsStore {
    use rayon::prelude::*;
    let include_pages = mode != Mode::Sources;

    let files = workspace
        .apps
        .iter()
        .flat_map(|app| app.files.iter().map(move |f| (app, f)))
        .filter(|(_, file)| match file.kind {
            WorkspaceFileKind::PublicAsset => false,
            WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx => include_pages,
            WorkspaceFileKind::Astro | WorkspaceFileKind::Component => true,
        })
        .collect::<Vec<_>>();
    let extract = |&(app, file): &(&App, &WorkspaceFile),
                   timing: Option<&mut crate::profile::FileTiming>| {
        FileClock::read(file, timing, |input, timer| {
            let (snapshot, page, source) = extract_file(app, file, input, timer);
            match mode {
                Mode::Sources => (snapshot, None, Box::default()),
                Mode::Check if file.kind == WorkspaceFileKind::Component => {
                    (snapshot, page, Box::default())
                }
                _ => (snapshot, page, source),
            }
        })
    };
    let extracted: Vec<_> = r.files(files.len(), |timings| match timings {
        Some(slots) => files
            .par_iter()
            .zip(slots)
            .map(|(file, t)| extract(file, Some(t)))
            .collect(),
        None => files.par_iter().map(|file| extract(file, None)).collect(),
    });
    let (mut store, mdx) = r.phase("index", |r| {
        let mut store = FactsStore::default();
        if include_pages {
            let pages = files
                .iter()
                .filter(|(_, f)| f.kind != WorkspaceFileKind::Component)
                .count();
            store.by_path.reserve(pages);
            store.sources.reserve(pages);
        }
        let mut mdx = vec![];
        let mut snapshots = Vec::new();
        for ((_, file), (snapshot, page, source)) in files.iter().zip(extracted) {
            let path = &file.relative_path;
            if let Some(snapshot) = snapshot {
                snapshots.push(snapshot);
            }
            if let Some(page) = page {
                mdx.extend(
                    page.imports
                        .iter()
                        .map(|i| (path.clone(), i.source.to_string())),
                );
                store.by_path.insert(path.clone(), page);
            }
            if mode == Mode::Session || (include_pages && file.kind != WorkspaceFileKind::Component)
            {
                store.sources.insert(path.clone(), source);
            }
        }
        r.count("modules", snapshots.len());
        store.analysis = crate::WorkspaceAnalysis::from_files(snapshots);
        (store, mdx)
    });
    store.analysis.link(workspace, mdx, r);
    if mode != Mode::Session {
        store.analysis.discard_recipes();
    }
    if !include_pages {
        return store;
    }
    r.phase("projection", |_| {
        for (app, file) in files {
            let path = &file.relative_path;
            if file.kind == WorkspaceFileKind::Astro && !store.by_path.contains_key(path) {
                let page = super::native::project(
                    app,
                    file,
                    &store.sources[path],
                    store.analysis.file(path).expect("indexed Astro file"),
                );
                store.by_path.insert(path.clone(), page);
            }
        }
    });
    store
}

impl Facts {
    pub(crate) fn title_known(&self) -> bool {
        !self.is_unreadable()
            && !self.parse_warnings.iter().any(|w| {
                matches!(
                    w,
                    ParseWarning::UnterminatedFrontmatter
                        | ParseWarning::InvalidFrontmatterEntry { .. }
                )
            })
    }
    /// Whether these are placeholder facts for a file that could not be read.
    /// Rules that fire on the *absence* of facts (e.g. a missing frontmatter
    /// title) must skip such files: nothing was extracted, so absence proves
    /// nothing.
    pub(crate) fn is_unreadable(&self) -> bool {
        self.parse_warnings
            .iter()
            .any(|warning| matches!(warning, ParseWarning::UnreadableSource { .. }))
    }
}

impl FactsStore {
    /// Each page owns a tree and many small allocations. Reclaim large batches
    /// on the worker pool before returning a one-shot check or diff report.
    pub(crate) fn release(self) {
        use rayon::prelude::*;

        if self.by_path.len() >= 128 && rayon::current_num_threads() > 1 {
            self.by_path.into_par_iter().for_each(drop);
        }
    }

    pub(crate) fn get(&self, path: &Path) -> Option<&Facts> {
        self.by_path.get(path)
    }

    pub(crate) fn source(&self, path: &Path) -> Option<&str> {
        self.sources.get(path).map(Box::as_ref)
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use crate::repo::load_workspace;

    use super::*;

    #[test]
    fn decode_source_preserves_multibyte_text_and_utf8_errors() {
        let text = format!("{}🌙{}", "a".repeat(127), "日本語".repeat(64));
        assert_eq!(decode_source(text.as_bytes().to_vec()).unwrap(), text);
        for tail in [&[0xff][..], &[0xe3, 0x81], &[0xe3, 0x81, b'!']] {
            let mut bytes = text.as_bytes().to_vec();
            bytes.extend_from_slice(tail);
            assert_eq!(decode_source(bytes.clone()), String::from_utf8(bytes));
        }
    }

    #[test]
    fn collect_facts_extracts_expected_snapshot() {
        let workspace = load_workspace(&fixture_root("facts-app")).expect("workspace should load");
        let facts = collect_facts(&workspace, &mut Recorder::default());

        assert_eq!(facts.by_path.len(), 4);
        assert_eq!(render_snapshot(&facts), expected_snapshot());
    }

    fn fixture_root(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name)
    }

    fn render_snapshot(store: &FactsStore) -> String {
        let mut lines = Vec::new();

        let mut pages = store.by_path.iter().collect::<Vec<_>>();
        pages.sort_unstable_by_key(|&(path, _)| path);
        for (path, facts) in pages {
            lines.push(format!("FILE {}", unix_path(path)));
            lines.push(format!("  slug: {}", facts.slug.as_str()));
            lines.push(format!("  frontmatter: {}", render_frontmatter(facts)));
            lines.push(format!("  imports: {}", render_imports(facts)));
            lines.push(format!("  headings: {}", render_headings(facts)));
            lines.push(format!("  islands: {}", render_islands(facts)));
            lines.push(format!("  links: {}", render_links(facts)));
            lines.push(format!("  warnings: {}", render_warnings(facts)));
        }

        lines.join("\n")
    }

    fn render_frontmatter(facts: &Facts) -> String {
        let entries = facts
            .frontmatter
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>();

        format!("[{}]", entries.join(", "))
    }

    fn render_imports(facts: &Facts) -> String {
        let entries = facts
            .imports
            .iter()
            .map(|import| {
                format!(
                    "{} <- [{}]",
                    import.source,
                    import
                        .local_names
                        .iter()
                        .map(Box::as_ref)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
            .collect::<Vec<_>>();

        format!("[{}]", entries.join(", "))
    }

    fn render_headings(facts: &Facts) -> String {
        let entries = facts
            .headings
            .iter()
            .map(|heading| format!("h{}:{}", heading.level, heading.text))
            .collect::<Vec<_>>();

        format!("[{}]", entries.join(", "))
    }

    fn render_islands(facts: &Facts) -> String {
        let entries = facts
            .islands
            .iter()
            .map(|island| match &island.client_directive {
                Some(directive) => format!("{}@{}", island.component_name, directive),
                None => island.component_name.to_string(),
            })
            .collect::<Vec<_>>();

        format!("[{}]", entries.join(", "))
    }

    fn render_links(facts: &Facts) -> String {
        let entries = facts
            .links
            .iter()
            .map(|link| link.target.to_string())
            .collect::<Vec<_>>();

        format!("[{}]", entries.join(", "))
    }

    fn render_warnings(facts: &Facts) -> String {
        let entries = facts
            .parse_warnings
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>();

        format!("[{}]", entries.join(", "))
    }

    fn unix_path(path: &Path) -> String {
        path.to_string_lossy().replace('\\', "/")
    }

    fn expected_snapshot() -> String {
        [
            "FILE src/content/docs/broken-frontmatter.mdx",
            "  slug: docs/broken-frontmatter",
            "  frontmatter: []",
            "  imports: []",
            "  headings: [h1:Broken Page]",
            "  islands: []",
            "  links: []",
            "  warnings: [Unterminated frontmatter block.]",
            "FILE src/content/docs/getting-started.mdx",
            "  slug: docs/getting-started",
            "  frontmatter: [sidebar_label=Start Here, title=Getting Started]",
            "  imports: [../../components/ExampleIsland.jsx <- [ExampleIsland]]",
            "  headings: [h1:Getting Started, h3:Next Steps]",
            "  islands: [ExampleIsland@client:visible]",
            "  links: []",
            "  warnings: []",
            "FILE src/pages/index.astro",
            "  slug: index",
            "  frontmatter: []",
            "  imports: [../components/DocsLayout.astro <- [DocsLayout], ../components/HeroIsland.tsx <- [HeroIsland]]",
            "  headings: [h1:Welcome Home, h2:Launch Checklist]",
            "  islands: [HeroIsland@client:load, DocsLayout, PromoCard]",
            "  links: []",
            "  warnings: []",
            "FILE src/pages/reference.md",
            "  slug: reference",
            "  frontmatter: [summary=API overview, title=Reference]",
            "  imports: []",
            "  headings: [h1:API Reference, h2:Install]",
            "  islands: []",
            "  links: []",
            "  warnings: []",
        ]
        .join("\n")
    }
}
