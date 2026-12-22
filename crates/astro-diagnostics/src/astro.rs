//! Astro and Markdown fact extraction.

mod anchors;
pub(crate) mod facts;
mod frontmatter;
mod headings;
mod images;
mod imports;
mod islands;
mod lexer;
mod links;
mod masking;
pub(crate) mod native;
mod offset;
pub(crate) mod props;
mod slug;
mod suppress;
pub(crate) mod tree;
mod warning;

use std::collections::{BTreeMap, BTreeSet};

use crate::profile::FileClock;
use crate::repo::{App, WorkspaceFile};

pub(crate) use anchors::{percent_decode, AnchorSet, AnchorVerdict};
pub(crate) use facts::{collect_facts, collect_source_facts, Facts, FactsStore};
pub(crate) use headings::HeadingFact;
pub(crate) use images::ComponentImageSrc;
pub(crate) use islands::ClientDirective;
pub(crate) use links::{LinkFact, LinkTarget};
pub(crate) use props::PropDeclarations;
pub(crate) use warning::ParseWarning;

use frontmatter::parse_markdown_like;
use headings::extract_html_headings;
use images::{extract_component_images, extract_image_tags};
use islands::extract_islands_from_tree;
use links::{extract_attribute_links, extract_markdown_links, extract_rendered_attribute_links};
use masking::{scan_markdown, splice_masked_body, MarkdownBody};

use slug::derive_slug;
use suppress::extract_suppressions;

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

/// Placeholder facts for a page file that could not be read (missing, IO
/// error, non-UTF-8). Every collection is empty so no content rule can fire;
/// the single `UnreadableSource` warning is what surfaces the problem.
fn unreadable_file_facts(app: &App, file: &WorkspaceFile, message: &str) -> Facts {
    Facts {
        frontmatter: BTreeMap::new(),
        frontmatter_non_empty_lines: 0,
        imports: Vec::new(),
        unused_imports: std::sync::OnceLock::new(),
        anchors: std::sync::OnceLock::new(),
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

#[cfg(test)]
fn parse_astro_file(app: &App, file: &WorkspaceFile, source: &str) -> Facts {
    let snapshot = crate::analyze_file(&file.relative_path, source).unwrap();
    native::project(app, file, source, &snapshot)
}

fn parse_markdown_file(
    app: &App,
    file: &WorkspaceFile,
    source: &str,
    timer: &mut FileClock<'_>,
) -> Facts {
    let parsed = parse_markdown_like(source);
    let MarkdownBody {
        masked,
        headings,
        imports,
    } = timer.time(
        |t| &mut t.mask_ns,
        || scan_markdown(source, parsed.body, false),
    );

    Facts {
        frontmatter: parsed.frontmatter,
        frontmatter_non_empty_lines: parsed.frontmatter_non_empty_lines,
        imports,
        unused_imports: std::sync::OnceLock::new(),
        anchors: std::sync::OnceLock::new(),
        headings,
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

fn parse_mdx_file(
    app: &App,
    file: &WorkspaceFile,
    source: &str,
    timer: &mut FileClock<'_>,
) -> Facts {
    let parsed = parse_markdown_like(source);
    let MarkdownBody {
        masked,
        mut headings,
        imports,
    } = timer.time(
        |t| &mut t.mask_ns,
        || scan_markdown(source, parsed.body, true),
    );
    headings.extend(extract_html_headings(&masked, source));

    let mut parse_warnings = parsed.parse_warnings;
    let (tree, tree_warnings) =
        timer.time(|t| &mut t.template_ns, || tree::parse_template(&masked));
    parse_warnings.extend(tree_warnings);

    let mut links = extract_markdown_links(&masked, 0);
    links.extend(extract_attribute_links(&tree, source));
    let component_images = extract_component_images(&tree, &imports, source);

    Facts {
        frontmatter: parsed.frontmatter,
        frontmatter_non_empty_lines: parsed.frontmatter_non_empty_lines,
        imports,
        unused_imports: std::sync::OnceLock::new(),
        anchors: std::sync::OnceLock::new(),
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
    use crate::profile::FileClock;
    use crate::repo::WorkspaceFileKind;
    use std::path::{Path, PathBuf};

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
        assert_eq!(facts.images.len(), 2);
        assert!(facts
            .images
            .iter()
            .all(|img| matches!(img.nonempty_alt, crate::facts::Presence::Unknown(_))));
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
        let source = "---\nconst x = 1;\n---\n<Counter client:load />";
        let facts = crate::analyze_file(Path::new("index.astro"), source).unwrap();
        let counter = &facts.elements[0];
        assert_eq!(counter.name, "Counter");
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
        let facts = parse_markdown_file(&app, &file, source, &mut FileClock::default());
        assert!(
            facts.tree.is_empty(),
            "markdown files skip the tree parser in v1"
        );
        assert!(!facts.links.is_empty(), "links must still be extracted");
    }

    #[test]
    fn mdx_collects_original_heading_text_and_import_spans_in_one_pass() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = concat!(
            "\r\n---\r\ntitle: 日本語\r\n---\r\n",
            "~~~mdx\r\n# Hidden\r\nimport Hidden from './hidden';\r\n~~~\r\n",
            "　## 使い方 `<Inline />`\r\n",
            "  import {\r\n\r\n    A as B,\r\n    C\r\n  } from './ui';  \r\n",
            "import './theme.css';\r\n",
            "<B /><C />",
        );
        let facts = parse_mdx_file(&app, &file, source, &mut FileClock::default());
        assert_eq!(facts.headings.len(), 1);
        let heading = &facts.headings[0];
        assert_eq!(heading.line.unwrap().get(), 9);
        assert_eq!(heading.text.as_ref(), "使い方 `<Inline />`");
        assert_eq!(facts.imports.len(), 2);
        let import = &facts.imports[0];
        assert_eq!(import.line.unwrap().get(), 10);
        assert_eq!(import.local_names, [Box::from("B"), Box::from("C")]);
        assert_eq!(
            import.span.slice(source),
            "import {\r\n\r\n    A as B,\r\n    C\r\n  } from './ui';  \r\n"
        );
        assert_eq!(facts.imports[1].line.unwrap().get(), 15);
        assert!(facts.imports[1].local_names.is_empty());
        assert_eq!(facts.islands.len(), 2);
        assert!(facts.islands.iter().all(|i| i.line.unwrap().get() == 16));
    }

    #[test]
    fn markdown_skips_imports_and_preserves_fenced_and_inline_code_boundaries() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Markdown);
        let source =
            "import X from './x';\n```\n# Hidden\n```\n\n  # リンク `<img />`\n[次](./next)";
        let facts = parse_markdown_file(&app, &file, source, &mut FileClock::default());
        assert!(facts.imports.is_empty());
        assert!(facts.images.is_empty());
        assert_eq!(facts.headings.len(), 1);
        assert_eq!(facts.headings[0].line.unwrap().get(), 6);
        assert_eq!(facts.headings[0].text.as_ref(), "リンク `<img />`");
        assert_eq!(facts.links[0].line.unwrap().get(), 7);
        assert_eq!(facts.links[0].span.slice(source), "[次](./next)");
    }

    #[test]
    fn mdx_rejects_tag_prefixes_and_keeps_offsets_after_inline_code() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = concat!(
            "<header><h2x>skip</h2x></header>\n",
            "`<h1>skip</h1>`<h2>使い方 `code`</h2>\r\n",
            "<img-icon />`<img />`<img alt='例'/>[次](./next)\n",
            "<img",
        );
        let facts = parse_mdx_file(&app, &file, source, &mut FileClock::default());
        assert_eq!(facts.headings.len(), 1);
        assert_eq!(facts.headings[0].text.as_ref(), "使い方 `code`");
        assert_eq!(facts.headings[0].line.unwrap().get(), 2);
        assert_eq!(facts.images.len(), 1);
        assert_eq!(facts.images[0].span.slice(source), "<img alt='例'/>");
        assert_eq!(facts.images[0].line.unwrap().get(), 3);
        assert_eq!(facts.links.len(), 1);
        assert_eq!(facts.links[0].span.slice(source), "[次](./next)");
    }

    #[test]
    fn nested_mdx_elements_keep_source_lines_across_siblings_and_attributes() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = concat!(
            "import { Image } from 'astro:assets';\n",
            "<Outer\n  href='/a'>\n",
            "あ<Inner link='/b'><Image src='/one.png' /></Inner>\r\n",
            "<img src='/two.png' />\n",
            "</Outer>\n",
            "<Next href='/c' />\n<Image src='/three.png' />",
        );
        let facts = parse_mdx_file(&app, &file, source, &mut FileClock::default());
        assert_eq!(
            facts
                .islands
                .iter()
                .map(|i| i.line.unwrap().get())
                .collect::<Vec<_>>(),
            [2, 4, 4, 7, 8]
        );
        assert_eq!(
            facts
                .links
                .iter()
                .map(|l| l.line.unwrap().get())
                .collect::<Vec<_>>(),
            [3, 4, 7]
        );
        assert_eq!(
            facts
                .component_images
                .iter()
                .map(|i| i.line.unwrap().get())
                .collect::<Vec<_>>(),
            [4, 8]
        );
        assert_eq!(facts.images[0].line.unwrap().get(), 5);
    }

    #[test]
    fn parse_mdx_file_populates_tree() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = "---\ntitle: Hi\n---\n\n# Heading\n\n<Counter client:load />";
        let facts = parse_mdx_file(&app, &file, source, &mut FileClock::default());
        assert!(
            !facts.tree.is_empty(),
            "mdx body should be tree-parsed in v1"
        );
    }

    #[test]
    fn parse_mdx_file_extracts_string_href_like_props_as_link_facts() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = "---\ntitle: Hi\n---\n\n<LinkCard href=\"/guides/install/\" />\n<Card link=\"./intro/\" />";
        let facts = parse_mdx_file(&app, &file, source, &mut FileClock::default());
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
        let facts = parse_mdx_file(&app, &file, source, &mut FileClock::default());

        assert!(facts.links.is_empty());
    }

    #[test]
    fn parse_markdown_file_records_frontmatter_non_empty_line_count() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Markdown);
        let source = "---\ntitle: Hi\n\n# comment\nsidebar:\n---\n\nBody";
        let facts = parse_markdown_file(&app, &file, source, &mut FileClock::default());

        assert_eq!(facts.frontmatter_non_empty_lines, 3);
    }

    #[test]
    fn mask_inline_code_image_inline_span_no_longer_reaches_extractor() {
        let (app, file) = stub_app_and_file(WorkspaceFileKind::Mdx);
        let source = "---\ntitle: x\n---\n\nUse `<img />` for raw HTML.\n";
        let facts = parse_mdx_file(&app, &file, source, &mut FileClock::default());
        assert!(
            facts.images.is_empty(),
            "<img> inside an inline-code span must not reach the image extractor; got: {:?}",
            facts.images
        );
    }
}
