//! Per-file fact records and the workspace-wide fact store.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use crate::repo::{Workspace, WorkspaceFileKind};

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct FactsStore {
    by_path: BTreeMap<PathBuf, Facts>,
    sources: BTreeMap<PathBuf, Box<str>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) frontmatter: BTreeMap<Box<str>, Box<str>>,
    pub(crate) frontmatter_non_empty_lines: usize,
    pub(crate) imports: Vec<ImportFact>,
    /// Absent for MDX or recovered syntax, where rules use the source scanner.
    pub(crate) unused_imports: Option<BTreeSet<Box<str>>>,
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

pub(crate) fn collect_facts(workspace: &Workspace) -> FactsStore {
    use rayon::prelude::*;

    let files = workspace
        .apps
        .iter()
        .flat_map(|app| app.files.iter().map(move |file| (app, file)))
        // Barrel modules are read on demand by the module graph.
        .filter(|(_, file)| {
            file.kind != WorkspaceFileKind::PublicAsset
                && (file.kind != WorkspaceFileKind::Component
                    || matches!(
                        file.relative_path.extension().and_then(|e| e.to_str()),
                        Some("jsx" | "tsx")
                    ))
        })
        .collect::<Vec<_>>();

    // Per-file extraction is independent (read + parse dominates wall clock);
    // collecting into BTreeMaps afterwards keeps the store order-deterministic
    // regardless of scheduling.
    let extracted = files
        .into_par_iter()
        .map(
            |(app, file)| match super::read_source_file(&file.absolute_path) {
                // Components aren't pages: keep the source in memory (island
                // interactivity parses it) but produce no page facts.
                Ok(source) if file.kind == WorkspaceFileKind::Component => {
                    (file.relative_path.clone(), None, source.into_boxed_str())
                }
                Ok(source) => {
                    let facts = super::collect_file_facts(app, file, &source);
                    (
                        file.relative_path.clone(),
                        Some(facts),
                        source.into_boxed_str(),
                    )
                }
                // An unreadable file (deleted mid-run, IO error, non-UTF-8) must
                // not abort the whole check. An unreadable component reads as
                // empty source, so island rules treat it as non-interactive; an
                // unreadable page carries an `UnreadableSource` warning instead
                // of facts.
                Err(error) => {
                    // Only the cause: the diagnostic already carries the path.
                    let message = match &error {
                        crate::Error::Io { message, .. } | crate::Error::Parse { message, .. } => {
                            message.clone()
                        }
                        other => other.to_string(),
                    };
                    let facts = (file.kind != WorkspaceFileKind::Component)
                        .then(|| super::unreadable_file_facts(app, file, &message));
                    (file.relative_path.clone(), facts, "".into())
                }
            },
        )
        .collect::<Vec<_>>();

    let mut by_path = BTreeMap::new();
    let mut sources = BTreeMap::new();
    for (path, facts, source) in extracted {
        if let Some(facts) = facts {
            by_path.insert(path.clone(), facts);
        }
        sources.insert(path, source);
    }

    FactsStore { by_path, sources }
}

impl Facts {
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
    fn collect_facts_extracts_expected_snapshot() {
        let workspace = load_workspace(&fixture_root("facts-app")).expect("workspace should load");
        let facts = collect_facts(&workspace);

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

        for (path, facts) in &store.by_path {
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
