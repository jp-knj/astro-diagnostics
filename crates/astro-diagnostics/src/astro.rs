//! Astro and Markdown fact extraction.

mod anchors;
mod facts;
mod frontmatter;
mod headings;
mod images;
mod imports;
mod islands;
mod lexer;
mod links;
mod masking;
mod native;
mod offset;
mod props;
mod slug;
mod suppress;
pub(crate) mod tree;
mod warning;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use crate::{
    repo::{App, WorkspaceFile, WorkspaceFileKind},
    Error,
};

pub(crate) use anchors::{percent_decode, AnchorSet, AnchorVerdict};
pub(crate) use facts::{collect_facts, Facts, FactsStore};
pub(crate) use headings::HeadingFact;
pub(crate) use images::ComponentImageSrc;
pub(crate) use islands::ClientDirective;
pub(crate) use links::{LinkFact, LinkTarget};
pub(crate) use props::PropDeclarations;
pub(crate) use warning::ParseWarning;

use frontmatter::{parse_markdown_like, split_astro_frontmatter};
use headings::{extract_html_headings, extract_markdown_headings};
use images::{extract_component_images, extract_image_tags};
use imports::{extract_imports, ImportFact};
use islands::extract_islands_from_tree;
use links::{extract_attribute_links, extract_markdown_links, extract_rendered_attribute_links};
use masking::{mask_fenced_code_blocks, splice_masked_body};

use slug::derive_slug;
use suppress::extract_suppressions;

use crate::span::Span;

pub(crate) struct RenderedHtmlFacts {
    pub(crate) links: Vec<LinkFact>,
    pub(crate) ids: BTreeSet<Box<str>>,
}

/// Parses final HTML emitted by Astro. This deliberately uses the same
/// recovery-capable tree as source analysis, but collects only facts that are
/// meaningful after rendering: concrete URL attributes and element IDs.
pub(crate) fn parse_rendered_html(source: &str) -> RenderedHtmlFacts {
    let (tree, _) = tree::parse_template(source);
    let links = extract_rendered_attribute_links(&tree, source);
    let mut ids = BTreeSet::new();
    collect_rendered_ids(&tree, &mut ids);
    RenderedHtmlFacts { links, ids }
}

fn collect_rendered_ids(nodes: &[tree::Node], ids: &mut BTreeSet<Box<str>>) {
    for node in nodes {
        let tree::Node::Element(element) = node else {
            continue;
        };
        for attribute in &element.attributes {
            let tree::AttributeOrSpread::Attribute(attribute) = attribute else {
                continue;
            };
            if !attribute.name.eq_ignore_ascii_case("id") {
                continue;
            }
            let tree::AttrValue::StringLit { content, .. } = &attribute.value else {
                continue;
            };
            if !content.is_empty() {
                ids.insert(content.clone());
            }
        }
        collect_rendered_ids(&element.children, ids);
    }
}

fn collect_file_facts(app: &App, file: &WorkspaceFile, source: &str) -> Facts {
    match file.kind {
        WorkspaceFileKind::Astro => parse_astro_file(app, file, source),
        WorkspaceFileKind::Markdown => parse_markdown_file(app, file, source),
        WorkspaceFileKind::Mdx => parse_mdx_file(app, file, source),
        WorkspaceFileKind::PublicAsset | WorkspaceFileKind::Component => {
            unreachable!("assets and framework components do not produce page facts")
        }
    }
}

/// Placeholder facts for a page file that could not be read (missing, IO
/// error, non-UTF-8). Every collection is empty so no content rule can fire;
/// the single `UnreadableSource` warning is what surfaces the problem.
fn unreadable_file_facts(app: &App, file: &WorkspaceFile, message: &str) -> Facts {
    Facts {
        frontmatter: BTreeMap::new(),
        frontmatter_non_empty_lines: 0,
        imports: Vec::new(),
        unused_imports: None,
        headings: Vec::new(),
        islands: Vec::new(),
        links: Vec::new(),
        images: Vec::new(),
        component_images: Vec::new(),
        tree: Vec::new(),
        prop_declarations: PropDeclarations::default(),
        slug: derive_slug(app, file),
        parse_warnings: vec![ParseWarning::UnreadableSource {
            message: message.into(),
        }],
        suppressions: Vec::new(),
    }
}

fn read_source_file(path: &Path) -> Result<String, Error> {
    let bytes = fs::read(path).map_err(|error| Error::Io {
        path: path.to_path_buf(),
        message: error.to_string(),
    })?;

    String::from_utf8(bytes).map_err(|error| Error::Parse {
        path: path.to_path_buf(),
        message: error.to_string(),
    })
}

fn parse_astro_file(app: &App, file: &WorkspaceFile, source: &str) -> Facts {
    let (
        tree,
        imports,
        unused_imports,
        prop_declarations,
        headings,
        images,
        suppressions,
        parse_warnings,
    ) = match native::parse(source) {
        Ok(module) => {
            let headings = headings::native_headings(&module.elements, source);
            let images = images::native_images(&module.elements, source);
            (
                module.elements,
                module.imports,
                Some(module.unused),
                module.props,
                headings,
                images,
                module.suppressions,
                Vec::new(),
            )
        }
        Err(warning) => {
            let (script, offset, body, mut warnings) = split_astro_frontmatter(source);
            let masked = splice_masked_body(source, &mask_fenced_code_blocks(body));
            let (tree, recovered) = tree::parse_template(&masked);
            warnings.extend(recovered);
            if warnings.is_empty() {
                warnings.push(warning);
            }
            (
                tree,
                shift_import_facts(extract_imports(script), offset, source),
                None,
                PropDeclarations::default(),
                extract_html_headings(&masked, source),
                extract_image_tags(&masked, 0),
                extract_suppressions(&masked),
                warnings,
            )
        }
    };
    let links = extract_attribute_links(&tree, source);
    let component_images = extract_component_images(&tree, &imports, source);

    Facts {
        frontmatter: BTreeMap::new(),
        frontmatter_non_empty_lines: 0,
        imports,
        unused_imports,
        headings,
        islands: extract_islands_from_tree(&tree, source),
        links,
        images,
        component_images,
        tree,
        prop_declarations,
        slug: derive_slug(app, file),
        parse_warnings,
        suppressions,
    }
}

fn shift_import_facts(
    mut imports: Vec<ImportFact>,
    offset: usize,
    source: &str,
) -> Vec<ImportFact> {
    for import in &mut imports {
        import.span = Span::new(import.span.start + offset, import.span.end + offset);
        import.line = offset::line_number(source, import.span.start);
    }
    imports
}

fn parse_markdown_file(app: &App, file: &WorkspaceFile, source: &str) -> Facts {
    let parsed = parse_markdown_like(source);
    let body_masked = mask_fenced_code_blocks(parsed.body);
    let masked = splice_masked_body(source, &body_masked);

    Facts {
        frontmatter: parsed.frontmatter,
        frontmatter_non_empty_lines: parsed.frontmatter_non_empty_lines,
        imports: Vec::new(),
        unused_imports: None,
        headings: extract_markdown_headings(&masked, source),
        islands: Vec::new(),
        links: extract_markdown_links(&masked, 0),
        images: extract_image_tags(&masked, 0),
        component_images: Vec::new(),
        tree: Vec::new(),
        prop_declarations: PropDeclarations::default(),
        slug: derive_slug(app, file),
        parse_warnings: parsed.parse_warnings,
        suppressions: extract_suppressions(&masked),
    }
}

fn parse_mdx_file(app: &App, file: &WorkspaceFile, source: &str) -> Facts {
    let parsed = parse_markdown_like(source);
    let body_masked = mask_fenced_code_blocks(parsed.body);
    let masked = splice_masked_body(source, &body_masked);

    let mut headings = extract_markdown_headings(&masked, source);
    headings.extend(extract_html_headings(&masked, source));

    let mut parse_warnings = parsed.parse_warnings;
    let (tree, tree_warnings) = tree::parse_template(&masked);
    parse_warnings.extend(tree_warnings);

    let mut links = extract_markdown_links(&masked, 0);
    links.extend(extract_attribute_links(&tree, source));
    let imports = extract_imports(&masked);
    let component_images = extract_component_images(&tree, &imports, source);

    Facts {
        frontmatter: parsed.frontmatter,
        frontmatter_non_empty_lines: parsed.frontmatter_non_empty_lines,
        imports,
        unused_imports: None,
        headings,
        islands: extract_islands_from_tree(&tree, source),
        links,
        images: extract_image_tags(&masked, 0),
        component_images,
        tree,
        prop_declarations: PropDeclarations::default(),
        slug: derive_slug(app, file),
        parse_warnings,
        suppressions: extract_suppressions(&masked),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn stub_app_and_file(kind: WorkspaceFileKind) -> (App, WorkspaceFile) {
        let app = App {
            root: PathBuf::from("/tmp/astro-diagnostics-test"),
            relative_root: PathBuf::from("."),
            files: Vec::new(),
        };
        let file = WorkspaceFile {
            absolute_path: PathBuf::from("/tmp/astro-diagnostics-test/src/pages/index.astro"),
            relative_path: PathBuf::from("src/pages/index.astro"),
            kind,
        };
        (app, file)
    }

    #[test]
    fn astro_without_frontmatter_visits_nested_tags_and_real_comments_only() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Astro);
        let source = r"<script>const fake = '<img><!-- astro-diagnostics-ignore-file -->'</script>
<!-- astro-diagnostics-ignore image-missing-alt-text -->
{rows.map(x => <><img src={x} {alt} /><img {...attrs} /><h2>Title</h2><a href={'/docs'} /></>)}";
        let facts = parse_astro_file(&app, &file, source);
        assert_eq!(facts.suppressions.len(), 1);
        assert_eq!(facts.images.len(), 1);
        assert_eq!(facts.images[0].alt.as_deref(), Some("alt"));
        assert_eq!(facts.links.len(), 1);
        assert_eq!(facts.headings[0].text.as_ref(), "Title");
    }

    #[test]
    fn syntax_recovery_keeps_useful_markup_and_the_original_line() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Astro);
        let result = parse_astro_file(&app, &file, "---\nconst x = ;\n---\n<img />");
        assert_eq!(result.images.len(), 1);
        assert!(
            matches!(&result.parse_warnings[..],[ParseWarning::AstroSyntax{line:Some(n)}] if n.get()==2)
        );
    }

    #[test]
    fn parse_astro_file_populates_tree_with_source_relative_spans() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Astro);
        let source = "---\nconst x = 1;\n---\n<Counter client:load />";
        let facts = parse_astro_file(&app, &file, source);
        // The blanked frontmatter region parses as whitespace text nodes; the
        // component element must still carry source-absolute spans.
        let counter = facts
            .tree
            .iter()
            .find_map(|node| match node {
                tree::Node::Element(element) => Some(element),
                _ => None,
            })
            .expect("expected element");
        assert_eq!(counter.name.as_ref(), "Counter");
        assert_eq!(counter.span.slice(source), "<Counter client:load />");
    }

    #[test]
    fn parse_astro_file_island_span_covers_paired_component_opening_tag_only() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Astro);
        let source = "---\nimport Counter from '../components/Counter.tsx';\n---\n<Counter><span>child</span></Counter>";
        let facts = parse_astro_file(&app, &file, source);

        assert_eq!(facts.islands.len(), 1);
        assert_eq!(facts.islands[0].component_name.as_ref(), "Counter");
        assert_eq!(facts.islands[0].span.slice(source), "<Counter>");
    }

    #[test]
    fn parse_astro_file_tree_warnings_merge_with_frontmatter_warnings() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Astro);
        let source = "---\nconst x = 1;\n---\n<section>unclosed";
        let facts = parse_astro_file(&app, &file, source);
        assert!(facts
            .parse_warnings
            .iter()
            .any(|w| w.to_string().contains("Unclosed `<section>`")));
    }

    #[test]
    fn parse_markdown_file_leaves_tree_empty() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Markdown);
        let source = "---\ntitle: Hi\n---\n\n# Heading\n\n[link](./elsewhere)";
        let facts = parse_markdown_file(&app, &file, source);
        assert!(
            facts.tree.is_empty(),
            "markdown files skip the tree parser in v1"
        );
        assert!(!facts.links.is_empty(), "links must still be extracted");
    }

    #[test]
    fn parse_mdx_file_populates_tree() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = "---\ntitle: Hi\n---\n\n# Heading\n\n<Counter client:load />";
        let facts = parse_mdx_file(&app, &file, source);
        assert!(
            !facts.tree.is_empty(),
            "mdx body should be tree-parsed in v1"
        );
    }

    #[test]
    fn parse_mdx_file_extracts_string_href_like_props_as_link_facts() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = "---\ntitle: Hi\n---\n\n<LinkCard href=\"/guides/install/\" />\n<Card link=\"./intro/\" />";
        let facts = parse_mdx_file(&app, &file, source);
        let targets = facts
            .links
            .iter()
            .map(|link| link.target.as_str())
            .collect::<Vec<_>>();

        assert_eq!(targets, vec!["/guides/install/", "./intro/"]);
    }

    #[test]
    fn parse_mdx_file_ignores_expression_href_props_for_v1() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = "---\ntitle: Hi\n---\n\n<LinkCard href={route} />";
        let facts = parse_mdx_file(&app, &file, source);

        assert!(facts.links.is_empty());
    }

    #[test]
    fn parse_markdown_file_records_frontmatter_non_empty_line_count() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Markdown);
        let source = "---\ntitle: Hi\n\n# comment\nsidebar:\n---\n\nBody";
        let facts = parse_markdown_file(&app, &file, source);

        assert_eq!(facts.frontmatter_non_empty_lines, 3);
    }

    #[test]
    fn mask_inline_code_image_inline_span_no_longer_reaches_extractor() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = "---\ntitle: x\n---\n\nUse `<img />` for raw HTML.\n";
        let facts = parse_mdx_file(&app, &file, source);
        assert!(
            facts.images.is_empty(),
            "<img> inside an inline-code span must not reach the image extractor; got: {:?}",
            facts.images
        );
    }
}
