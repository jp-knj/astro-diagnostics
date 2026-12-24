//! Per-file fact records and the workspace-wide fact store.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::OnceLock,
};

use super::view::PageView;
use crate::facts::FileId;
use crate::profile::{FileClock, Recorder};
use crate::repo::{Workspace, WorkspaceFile, WorkspaceFileKind};

use super::{
    headings::HeadingFact,
    images::{ComponentImageFact, ImageTagFact},
    imports::ImportFact,
    islands::IslandUse,
    links::LinkFact,
    suppress::Suppression,
    warning::ParseWarning,
};

#[derive(Debug, Default)]
pub(crate) struct FactsStore {
    pub(crate) analysis: crate::WorkspaceAnalysis,
    pub(crate) components: OnceLock<crate::analysis::ComponentIndex>,
    pub(crate) records: Vec<FileRecord>,
}

/// One slot per inventory entry. Assets have no source, and JS modules
/// have no page. A missing source on reindex forces the first read.
#[derive(Debug, Default)]
pub(crate) struct FileRecord {
    pub(crate) position: (usize, usize),
    pub(crate) source: Option<Box<str>>,
    pub(crate) page: Option<Page>,
}

#[derive(Debug)]
pub(crate) enum Page {
    Markdown(Box<Facts>),
    Astro(super::native::Metadata),
}

impl Page {
    pub(crate) fn markdown(&self) -> Option<&Facts> {
        match self {
            Self::Markdown(page) => Some(page),
            Self::Astro(_) => None,
        }
    }
    pub(crate) fn suppressions(&self) -> &[Suppression] {
        match self {
            Self::Markdown(page) => &page.suppressions,
            Self::Astro(meta) => &meta.suppressions,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) frontmatter: BTreeMap<Box<str>, Box<str>>,
    pub(crate) frontmatter_non_empty_lines: usize,
    pub(crate) imports: Vec<ImportFact>,
    pub(super) exports: Vec<crate::Span>,
    pub(super) expressions: Vec<crate::Span>,
    /// These depend only on this page. Replacing it drops both caches.
    pub(crate) unused_imports: OnceLock<BTreeSet<crate::Span>>,
    pub(crate) anchors: OnceLock<Box<super::AnchorSet>>,
    pub(crate) headings: Vec<HeadingFact>,
    pub(crate) islands: Vec<IslandUse>,
    pub(crate) links: Vec<LinkFact>,
    pub(crate) images: Vec<ImageTagFact>,
    pub(crate) component_images: Vec<ComponentImageFact>,
    pub(crate) mdx_calls: Vec<super::MdxCall>,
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

// Every source has an ordered result slot. Only native modules need
// storage for a FileFacts, which is much larger than a Markdown record.
pub(crate) type Extracted = (Option<Box<crate::FileFacts>>, Option<Page>, Box<str>);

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
                WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx => Some(Page::Markdown(
                    Box::new(super::parse_markdown_file(file, &source, timer)),
                )),
                WorkspaceFileKind::Astro => Some(Page::Astro(super::native::metadata(
                    &source,
                    snapshot.as_ref().expect("Astro module"),
                ))),
                _ => None,
            };
            (snapshot.map(Box::new), page, source.into_boxed_str())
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
            let page = match file.kind {
                WorkspaceFileKind::Astro => Some(Page::Astro(super::native::Metadata {
                    warnings: vec![ParseWarning::UnreadableSource {
                        message: message.into(),
                    }],
                    ..Default::default()
                })),
                WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx => Some(Page::Markdown(
                    Box::new(super::unreadable_file_facts(&message)),
                )),
                _ => None,
            };
            (snapshot.map(Box::new), page, "".into())
        }
    }
}

fn collect(workspace: &Workspace, mode: Mode, r: &mut Recorder<'_>) -> FactsStore {
    let include_pages = mode != Mode::Sources;

    let files = workspace
        .apps
        .iter()
        .flat_map(|app| &app.files)
        .filter(|file| match file.kind {
            WorkspaceFileKind::PublicAsset => false,
            WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx => include_pages,
            WorkspaceFileKind::Astro | WorkspaceFileKind::Component => true,
        })
        .collect::<Vec<_>>();
    let mut extracted = crate::sources::process(
        &files,
        r,
        crate::sources::Batch::Fresh,
        |file| file,
        |_, file, input, timer| {
            let (snapshot, page, source) = extract_file(file, input, timer);
            match mode {
                Mode::Sources => (snapshot, None, Box::default()),
                Mode::Check if file.kind == WorkspaceFileKind::Component => {
                    (snapshot, page, Box::default())
                }
                _ => (snapshot, page, source),
            }
        },
    );
    let mut store = r.phase("index", |r| {
        // Native modules get their sorted FileIds first. Leave the page
        // and source in input order for the inventory pass below.
        let snapshots: Vec<_> = extracted
            .iter_mut()
            .filter_map(|slot| slot.as_mut().expect("fresh source").0.take())
            .map(|snapshot| *snapshot)
            .collect();
        r.count("modules", snapshots.len());
        let mut store = FactsStore {
            analysis: crate::WorkspaceAnalysis::from_files(snapshots),
            ..FactsStore::default()
        };
        if include_pages {
            let mut sources = extracted.into_iter();
            store.records = inventory(workspace, &mut store.analysis.index, |_, record| {
                let (_, page, source) =
                    sources.next().flatten().expect("source in inventory order");
                record.page = page;
                record.source = Some(source);
            });
            debug_assert_eq!(sources.len(), 0);
        }
        store
    });
    let mdx = mdx_pages(
        workspace,
        &store.records,
        (0..store.records.len()).map(FileId),
    );
    store.analysis.link(workspace, mdx, r);
    if mode != Mode::Session {
        store.analysis.discard_update_state();
    }
    store
}

/// Include empty import lists so removing the last import clears its links.
pub(crate) fn mdx_pages<'a>(
    workspace: &'a Workspace,
    records: &'a [FileRecord],
    ids: impl IntoIterator<Item = FileId> + 'a,
) -> impl Iterator<Item = (FileId, &'a Path, &'a [ImportFact])> {
    ids.into_iter().filter_map(move |id| {
        let record = &records[id.0];
        let page = record.page.as_ref()?.markdown()?;
        let (a, i) = record.position;
        let file = &workspace.apps[a].files[i];
        (file.kind == WorkspaceFileKind::Mdx).then_some((
            id,
            file.relative_path.as_path(),
            page.imports.as_slice(),
        ))
    })
}

/// Initialize source records in workspace order as their IDs become known.
/// Public assets have an ID and position but never consume a source.
pub(crate) fn inventory(
    workspace: &Workspace,
    index: &mut crate::facts::FileIndex,
    mut init: impl FnMut(&WorkspaceFile, &mut FileRecord),
) -> Vec<FileRecord> {
    let count = workspace.file_count();
    index.reserve(count);
    let mut records = Vec::with_capacity(count);
    records.resize_with(count, FileRecord::default);
    for (a, app) in workspace.apps.iter().enumerate() {
        for (i, file) in app.files.iter().enumerate() {
            let id = match file.kind {
                WorkspaceFileKind::Component | WorkspaceFileKind::Astro => {
                    index.id(&file.relative_path).expect("indexed module")
                }
                _ => index.register(&file.relative_path),
            };
            let record = &mut records[id.0];
            record.position = (a, i);
            if file.kind != WorkspaceFileKind::PublicAsset {
                init(file, record);
            }
        }
    }
    records
}

impl Facts {
    /// Only a complete, nonempty title contributes to sibling collisions.
    pub(crate) fn known_title(&self) -> Option<&str> {
        if !self.title_known() {
            return None;
        }
        let title = self.frontmatter.get("title")?.trim();
        (!title.is_empty()).then_some(title)
    }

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
    /// Page facts own many small allocations. Reclaim large batches
    /// on the worker pool before returning a one-shot check or diff report.
    pub(crate) fn release(self) {
        use rayon::prelude::*;

        if crate::facts::parallel_batch(self.records.len()) {
            self.records.into_par_iter().for_each(drop);
            self.analysis.release();
        }
    }

    pub(crate) fn id(&self, path: &Path) -> Option<FileId> {
        self.analysis.index.id(path)
    }

    pub(crate) fn page(&self, id: FileId) -> Option<&Page> {
        self.records[id.0].page.as_ref()
    }

    pub(crate) fn view(&self, id: FileId) -> PageView<'_> {
        match self.page(id).expect("page facts") {
            Page::Markdown(f) => PageView::Markdown(f),
            Page::Astro(meta) => PageView::Astro(&self.analysis.files[id.0], meta),
        }
    }

    pub(crate) fn markdown(&self, id: FileId) -> Option<&Facts> {
        self.page(id)?.markdown()
    }

    pub(crate) fn source(&self, id: FileId) -> Option<&str> {
        self.records[id.0].source.as_deref()
    }

    pub(crate) fn sources(&self, workspace: &Workspace) -> Vec<FileId> {
        self.records
            .iter()
            .enumerate()
            .filter_map(|(id, record)| {
                let (a, i) = record.position;
                (workspace.apps[a].files[i].kind != WorkspaceFileKind::PublicAsset)
                    .then_some(FileId(id))
            })
            .collect()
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

        assert_eq!(facts.records.iter().filter(|r| r.page.is_some()).count(), 4);
        assert_eq!(render_snapshot(&workspace, &facts), expected_snapshot());
    }

    #[test]
    fn session_keeps_sources_with_their_paths_across_apps_and_assets() {
        let root = fixture_root("monorepo-two-apps");
        let mut workspace = load_workspace(&root).unwrap();
        // Force inventory order to differ from the sorted module IDs.
        workspace.apps.reverse();
        let asset = Path::new("apps/web/public/unread.svg");
        workspace.apps[0].files.insert(
            1,
            WorkspaceFile {
                absolute_path: root.join(asset),
                relative_path: asset.into(),
                kind: WorkspaceFileKind::PublicAsset,
            },
        );
        let store = collect_session(&workspace, &mut Recorder::default());
        for file in workspace.apps.iter().flat_map(|app| &app.files) {
            let id = store.id(&file.relative_path).unwrap();
            if file.relative_path == asset {
                assert!(store.source(id).is_none());
                assert!(store.page(id).is_none());
            } else {
                let expected = std::fs::read_to_string(&file.absolute_path).unwrap();
                assert_eq!(store.source(id), Some(expected.as_str()));
            }
        }
    }

    fn fixture_root(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures")
            .join(name)
    }

    fn render_snapshot(workspace: &Workspace, store: &FactsStore) -> String {
        let mut lines = Vec::new();

        let mut pages = store
            .records
            .iter()
            .enumerate()
            .filter_map(|(id, record)| {
                let (a, i) = record.position;
                let app = &workspace.apps[a];
                let file = &app.files[i];
                Some((&file.relative_path, app, file, id, record.page.as_ref()?))
            })
            .collect::<Vec<_>>();
        pages.sort_unstable_by_key(|&(path, ..)| path);
        for (path, app, file, id, page) in pages {
            let view = store.view(FileId(id));
            lines.push(format!("FILE {}", unix_path(path)));
            lines.push(format!(
                "  slug: {}",
                crate::astro::slug::derive_slug(app, file)
            ));
            match page {
                Page::Markdown(facts) => {
                    lines.push(format!("  frontmatter: {}", render_frontmatter(facts)));
                    lines.push(format!("  imports: {}", render_imports(facts)));
                    lines.push(format!("  headings: {}", render_headings(facts)));
                }
                Page::Astro(_) => {
                    let f = view.native().unwrap();
                    let imports = f
                        .module
                        .imports
                        .iter()
                        .map(|i| {
                            let names = i
                                .bindings
                                .iter()
                                .map(|b| b.name.as_str())
                                .collect::<Vec<_>>();
                            format!("{} <- [{}]", i.source, names.join(", "))
                        })
                        .collect::<Vec<_>>();
                    let headings = f
                        .astro
                        .as_ref()
                        .unwrap()
                        .headings
                        .iter()
                        .map(|h| format!("h{}:{}", h.level, h.text.as_deref().unwrap_or_default()))
                        .collect::<Vec<_>>();
                    lines.push("  frontmatter: []".into());
                    lines.push(format!("  imports: [{}]", imports.join(", ")));
                    lines.push(format!("  headings: [{}]", headings.join(", ")));
                }
            }
            lines.push(format!("  islands: {}", render_islands(view)));
            lines.push(format!("  links: {}", render_links(view)));
            lines.push(format!("  warnings: {}", render_warnings(view)));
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
                        .bindings
                        .iter()
                        .map(|b| b.name.as_str())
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

    fn render_islands(view: PageView<'_>) -> String {
        let entries = view
            .islands()
            .map(|island| match island.directive {
                Some(directive) => format!("{}@client:{}", island.component_name, directive),
                None => island.component_name.to_string(),
            })
            .collect::<Vec<_>>();
        format!("[{}]", entries.join(", "))
    }

    fn render_links(view: PageView<'_>) -> String {
        let entries = match view {
            PageView::Markdown(f) => f
                .links
                .iter()
                .map(|link| link.target.to_string())
                .collect::<Vec<_>>(),
            PageView::Astro(f, _) => f
                .astro
                .as_ref()
                .unwrap()
                .links
                .iter()
                .flat_map(|&id| {
                    ["href", "link"].into_iter().filter_map(move |key| {
                        match f.elements[id].value(key) {
                            Some(crate::facts::StaticValue::String(s)) => Some(s.clone()),
                            _ => None,
                        }
                    })
                })
                .collect(),
        };
        format!("[{}]", entries.join(", "))
    }

    fn render_warnings(view: PageView<'_>) -> String {
        let entries = view
            .warnings()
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
