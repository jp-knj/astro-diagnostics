//! Astro and Markdown fact extraction.

mod anchors;
pub(crate) mod facts;
mod frontmatter;
mod headings;
mod images;
pub(crate) mod imports;
mod islands;
mod lexer;
mod links;
mod masking;
mod mdx;
pub(crate) mod native;
mod offset;
pub(crate) mod props;
#[cfg(test)]
mod slug;
mod suppress;
mod template;
pub(crate) mod view;
mod warning;

use std::collections::{BTreeMap, BTreeSet};

use crate::profile::FileClock;
use crate::repo::WorkspaceFile;

pub(crate) use anchors::{percent_decode, AnchorSet, AnchorVerdict};
pub(crate) use facts::{collect_facts, collect_source_facts, Facts, FactsStore};
pub(crate) use islands::ClientDirective;
pub(crate) use links::{LinkFact, LinkTarget};
pub(crate) use warning::ParseWarning;

use frontmatter::parse_markdown_like;
use headings::MdxHeadings;
use images::extract_image_tags;
use links::extract_markdown_links;
use masking::{scan_markdown, splice_masked_body, MarkdownBody};
use offset::LineCursor;
use suppress::extract_suppressions;

pub(crate) struct RenderedHtmlFacts {
    pub(crate) links: Vec<LinkFact>,
    pub(crate) ids: BTreeSet<Box<str>>,
}

/// Consume the same opening tags as MDX, including resource URLs that
/// only become concrete in the final HTML.
pub(crate) fn parse_rendered_html(source: &str) -> RenderedHtmlFacts {
    let mut links = Vec::new();
    let mut ids = BTreeSet::new();
    let mut cursor = LineCursor::new(source);
    template::scan_template(source, &mut vec![], |tag| {
        links::collect_link_attributes(
            tag,
            &mut cursor,
            &mut links,
            links::is_rendered_link_attribute_name,
        );
        for attr in &tag.attributes {
            let template::AttributeOrSpread::Attribute(attr) = attr else {
                continue;
            };
            if let template::AttrValue::StringLit { content, .. } = attr.value {
                if attr.name.eq_ignore_ascii_case("id") && !content.is_empty() {
                    ids.insert(content.into());
                }
            }
        }
    });
    RenderedHtmlFacts { links, ids }
}

/// Import targets are resolved after all pages are scanned. Keep only
/// the call-site evidence needed by the component index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MdxCall {
    pub(crate) name: Box<str>,
    pub(crate) binding: crate::Span,
    pub(crate) opening: crate::Span,
    pub(crate) props: Vec<Box<str>>,
    pub(crate) spread: bool,
}

impl MdxCall {
    /// Both markup and JSX expose named props and unknown spreads.
    fn new<'a>(
        name: &str,
        binding: crate::Span,
        opening: crate::Span,
        attributes: impl ExactSizeIterator<Item = Option<&'a str>>,
    ) -> Self {
        let mut props = Vec::with_capacity(attributes.len());
        let mut spread = false;
        for attr in attributes {
            match attr {
                Some(name) => props.push(name.into()),
                None => spread = true,
            }
        }
        Self {
            name: name.into(),
            binding,
            opening,
            props,
            spread,
        }
    }
}

fn scan_mdx(source: &str, masked: &str, facts: &mut Facts) {
    let mut cursor = LineCursor::new(masked);
    let mut headings = MdxHeadings::new(source, std::mem::take(&mut facts.headings));
    let mut locals = BTreeMap::new();
    for import in &facts.imports {
        for b in import.bindings.iter().filter(|b| !b.type_only) {
            let asset = import.source.as_ref() == "astro:assets";
            // Retain image evidence even for duplicate names in invalid MDX.
            let entry = locals.entry(b.name.as_str()).or_insert((b.span, false));
            entry.1 |= asset;
        }
    }
    template::scan_markup(masked, &mut facts.parse_warnings, |span, event| {
        headings.visit(span, event, &mut cursor);
        if mdx::in_module(span.start, &facts.imports, &facts.exports) {
            return;
        }
        mdx::expressions(event, span, masked, &mut facts.expressions);
        let template::Markup::Open(tag) = event else {
            return;
        };
        if tag.name == "img" {
            facts.images.push(images::mdx_image_fact(tag, &mut cursor));
        }
        facts.islands.extend(islands::island(tag, &mut cursor));
        let (root, member) = tag
            .name
            .split_once('.')
            .map_or((tag.name, false), |(root, _)| (root, true));
        if let Some(&(binding, asset)) = locals.get(root) {
            if asset && !member {
                facts
                    .component_images
                    .push(images::component_image_fact(tag, &mut cursor));
            }
            facts.mdx_calls.push(MdxCall::new(
                tag.name,
                binding,
                tag.open_tag_span,
                tag.attributes.iter().map(|attr| match attr {
                    template::AttributeOrSpread::Attribute(a) => Some(a.name),
                    template::AttributeOrSpread::Shorthand(s) => Some(s.raw),
                    template::AttributeOrSpread::Spread(_) => None,
                }),
            ));
        }
        links::collect_link_attributes(
            tag,
            &mut cursor,
            &mut facts.links,
            links::is_source_link_attribute_name,
        );
    });
    facts.headings = headings.finish();
    facts.collect_mdx_jsx(source);
    for import in &mut facts.imports {
        import.collect_members(&facts.mdx_calls);
    }
}

/// Placeholder facts for a page file that could not be read (missing, IO
/// error, non-UTF-8). Every collection is empty so no content rule can fire;
/// the single `UnreadableSource` warning is what surfaces the problem.
fn unreadable_file_facts(message: &str) -> Facts {
    Facts {
        frontmatter: BTreeMap::new(),
        frontmatter_non_empty_lines: 0,
        imports: Vec::new(),
        exports: Vec::new(),
        expressions: Vec::new(),
        unused_imports: std::sync::OnceLock::new(),
        anchors: std::sync::OnceLock::new(),
        headings: Vec::new(),
        islands: Vec::new(),
        links: Vec::new(),
        images: Vec::new(),
        component_images: Vec::new(),
        mdx_calls: Vec::new(),
        parse_warnings: vec![ParseWarning::UnreadableSource {
            message: message.into(),
        }],
        suppressions: Vec::new(),
    }
}

fn parse_markdown_file(file: &WorkspaceFile, source: &str, timer: &mut FileClock<'_>) -> Facts {
    let mdx = file.kind == crate::repo::WorkspaceFileKind::Mdx;
    let parsed = parse_markdown_like(source);
    let MarkdownBody {
        masked,
        headings,
        imports,
        exports,
    } = timer.time(
        |t| &mut t.mask_ns,
        || scan_markdown(source, parsed.body, mdx),
    );

    let mut facts = Facts {
        frontmatter: parsed.frontmatter,
        frontmatter_non_empty_lines: parsed.frontmatter_non_empty_lines,
        imports,
        exports,
        expressions: Vec::new(),
        unused_imports: std::sync::OnceLock::new(),
        anchors: std::sync::OnceLock::new(),
        headings,
        islands: Vec::new(),
        links: extract_markdown_links(&masked, 0),
        images: Vec::new(),
        component_images: Vec::new(),
        mdx_calls: Vec::new(),
        parse_warnings: parsed.parse_warnings,
        suppressions: extract_suppressions(&masked),
    };
    if mdx {
        timer.time(
            |t| &mut t.template_ns,
            || scan_mdx(source, &masked, &mut facts),
        );
    } else {
        facts.images = extract_image_tags(&masked, 0);
    }
    facts
}

#[cfg(test)]
mod tests {
    use crate::profile::FileClock;
    use crate::repo::WorkspaceFileKind;
    use std::path::{Path, PathBuf};

    use super::*;

    fn stub_file(kind: WorkspaceFileKind) -> WorkspaceFile {
        WorkspaceFile {
            absolute_path: PathBuf::from("/tmp/astro-diagnostics-test/src/pages/index.astro"),
            relative_path: PathBuf::from("src/pages/index.astro"),
            kind,
        }
    }

    pub(super) fn mdx(source: &str) -> Facts {
        let file = stub_file(WorkspaceFileKind::Mdx);
        parse_markdown_file(&file, source, &mut FileClock::default())
    }

    #[test]
    fn astro_without_frontmatter_visits_nested_tags_and_real_comments_only() {
        let source = r"<script>const fake = '<img><!-- astro-diagnostics-ignore-file -->'</script>
<!-- astro-diagnostics-ignore image-missing-alt-text -->
{rows.map(x => <><img src={x} {alt} /><img {...attrs} /><h2>Title</h2><a href={'/docs'} /></>)}";
        let file = crate::analyze_file(Path::new("index.astro"), source).unwrap();
        let meta = native::metadata(source, &file);
        let facts = view::PageView::Astro(&file, &meta);
        assert_eq!(meta.suppressions.len(), 1);
        assert_eq!(facts.images().count(), 2);
        assert!(facts
            .images()
            .all(|img| matches!(img.nonempty_alt, crate::facts::Presence::Unknown(_))));
        let astro = file.astro.as_ref().unwrap();
        assert_eq!(astro.links.len(), 1);
        assert_eq!(
            file.elements[astro.links[0]].value("href"),
            Some(&crate::facts::StaticValue::String("/docs".into()))
        );
        assert_eq!(astro.headings[0].text.as_deref(), Some("Title"));
    }

    #[test]
    fn syntax_recovery_keeps_useful_markup_and_the_original_line() {
        let source = "---\nconst x = ;\n---\n<img />";
        let file = crate::analyze_file(Path::new("index.astro"), source).unwrap();
        let meta = native::metadata(source, &file);
        let result = view::PageView::Astro(&file, &meta);
        assert_eq!(result.images().count(), 1);
        assert!(
            matches!(result.warnings(),[ParseWarning::AstroSyntax{line:Some(n)}] if n.get()==2)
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
        let source = "---\nimport Counter from '../components/Counter.tsx';\n---\n<Counter><span>child</span></Counter>";
        let file = crate::analyze_file(Path::new("index.astro"), source).unwrap();
        let meta = native::metadata(source, &file);
        let facts = view::PageView::Astro(&file, &meta);

        let islands = facts.islands().collect::<Vec<_>>();
        assert_eq!(islands.len(), 1);
        assert_eq!(islands[0].component_name, "Counter");
        assert_eq!(islands[0].span.slice(source), "<Counter>");
    }

    #[test]
    fn parse_astro_file_tree_warnings_merge_with_frontmatter_warnings() {
        let source = "---\nconst x = 1;\n---\n<section>unclosed";
        let file = crate::analyze_file(Path::new("index.astro"), source).unwrap();
        let meta = native::metadata(source, &file);
        let facts = view::PageView::Astro(&file, &meta);
        assert!(facts
            .warnings()
            .iter()
            .any(|w| w.to_string().contains("Unclosed `<section>`")));
    }

    #[test]
    fn markdown_skips_template_facts() {
        let file = stub_file(WorkspaceFileKind::Markdown);
        let source = "---\ntitle: Hi\n---\n\n# Heading\n\n[link](./elsewhere)";
        let facts = parse_markdown_file(&file, source, &mut FileClock::default());
        assert!(facts.mdx_calls.is_empty());
        assert!(facts.islands.is_empty());
        assert!(!facts.links.is_empty(), "links must still be extracted");
    }

    #[test]
    fn mdx_collects_original_heading_text_and_import_spans_in_one_pass() {
        let source = concat!(
            "\r\n---\r\ntitle: 日本語\r\n---\r\n",
            "~~~mdx\r\n# Hidden\r\nimport Hidden from './hidden';\r\n~~~\r\n",
            "　## 使い方 `<Inline />`\r\n",
            "  import {\r\n\r\n    A as B,\r\n    C\r\n  } from './ui';  \r\n",
            "import './theme.css';\r\n",
            "<B /><C />",
        );
        let facts = mdx(source);
        assert_eq!(facts.headings.len(), 1);
        let heading = &facts.headings[0];
        assert_eq!(heading.line.unwrap().get(), 9);
        assert_eq!(heading.text.as_ref(), "使い方 `<Inline />`");
        assert_eq!(facts.imports.len(), 2);
        let import = &facts.imports[0];
        assert_eq!(import.line.unwrap().get(), 10);
        assert_eq!(
            import
                .bindings
                .iter()
                .map(|b| b.name.as_str())
                .collect::<Vec<_>>(),
            ["B", "C"]
        );
        assert_eq!(
            import.span.slice(source),
            "import {\r\n\r\n    A as B,\r\n    C\r\n  } from './ui';  \r\n"
        );
        assert_eq!(facts.imports[1].line.unwrap().get(), 15);
        assert!(facts.imports[1].bindings.is_empty());
        assert_eq!(facts.islands.len(), 2);
        assert!(facts.islands.iter().all(|i| i.line.unwrap().get() == 16));
    }

    #[test]
    fn markdown_skips_imports_and_preserves_fenced_and_inline_code_boundaries() {
        let file = stub_file(WorkspaceFileKind::Markdown);
        let source =
            "import X from './x';\n```\n# Hidden\n```\n\n  # リンク `<img />`\n[次](./next)";
        let facts = parse_markdown_file(&file, source, &mut FileClock::default());
        assert!(facts.imports.is_empty());
        assert!(facts.images.is_empty());
        assert_eq!(facts.headings.len(), 1);
        assert_eq!(facts.headings[0].line.unwrap().get(), 6);
        assert_eq!(facts.headings[0].text.as_ref(), "リンク `<img />`");
        assert_eq!(facts.links[0].line.unwrap().get(), 7);
        assert_eq!(facts.links[0].span.slice(source), "[次](./next)");
    }

    #[test]
    fn mdx_calls_only_retain_imported_tags_and_their_props_in_source_order() {
        let source = concat!(
            "import Card from './Card.astro';\r\n",
            "import Badge from './Badge.astro';\n",
            "日<Card {title} {...rest}><div><Badge label='Hi' /></div>",
            "<!-- <Badge/> -->{\"<Card/>\"}<Other hidden/></Card><Card/>",
        );
        let facts = mdx(source);
        let calls = &facts.mdx_calls;
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].opening.slice(source), "<Card {title} {...rest}>");
        assert_eq!(calls[0].props, [Box::from("title")]);
        assert!(calls[0].spread);
        assert_eq!(calls[1].name.as_ref(), "Badge");
        assert_eq!(calls[1].props, [Box::from("label")]);
        assert!(!calls[1].spread);
        assert_eq!(calls[2].opening.slice(source), "<Card/>");
        assert!(calls[2].props.is_empty());
        assert_eq!(facts.islands.len(), 4);
    }

    #[test]
    fn mdx_expression_calls_keep_source_spans_props_and_order() {
        let source = concat!(
            "import Card from './Card.astro';\r\n",
            "import * as UI from './ui';\r\n",
            "export const example = <Card example />;\r\n\r\n",
            "<Card />\r\n",
            "日本語 {items.map(x => <><UI.Badge label={x} {...rest} client:idle />",
            "<Card title={x}>text</Card></>)}\r\n",
            "<Panel slot={<Card highlighted />} />\r\n",
            "{items.map(Card => <Card shadowed />)}\r\n",
            "{\"<Card inString />\"}\r\n",
            "<Card last />",
        );
        let facts = mdx(source);
        let calls = &facts.mdx_calls;
        assert_eq!(
            calls
                .iter()
                .map(|c| c.opening.slice(source))
                .collect::<Vec<_>>(),
            [
                "<Card />",
                "<UI.Badge label={x} {...rest} client:idle />",
                "<Card title={x}>",
                "<Card highlighted />",
                "<Card last />",
            ]
        );
        assert_eq!(calls[1].binding.slice(source), "UI");
        assert_eq!(
            calls[1].props,
            [Box::from("label"), Box::from("client:idle")]
        );
        assert!(calls[1].spread);
        assert_eq!(calls[2].binding, calls[0].binding);
        assert!(!calls[2].spread);
        assert_eq!(facts.islands[1].span, calls[1].opening);
        assert_eq!(
            facts.islands[1].client_directive,
            Some(ClientDirective::Idle)
        );
        assert_eq!(facts.islands[1].line.unwrap().get(), 6);
        assert_eq!(facts.islands[4].span, calls[3].opening);
    }

    #[test]
    fn rendered_ids_and_links_ignore_raw_text_comments_and_expressions() {
        let html = concat!(
            "<script>const s = '<a id=hidden href=bad>';</script>",
            "<!-- <a href='skip'> -->{foo('<img src=bad>')}",
            "<section ID='first'>\r\n<a HREF='/ok'><img id='second' src='/pic'/></a></section>",
        );
        let facts = parse_rendered_html(html);
        assert_eq!(
            facts.ids,
            BTreeSet::from([Box::from("first"), Box::from("second")])
        );
        assert_eq!(facts.links.len(), 2);
        assert_eq!(facts.links[0].span.slice(html), "HREF='/ok'");
        assert_eq!(facts.links[1].span.slice(html), "src='/pic'");
        assert_eq!(facts.links[1].line.unwrap().get(), 2);
    }

    #[test]
    fn mdx_interleaves_headings_by_opening_position_and_keeps_original_text() {
        let source = concat!(
            "---\r\ntitle: 案内\r\n---\r\n",
            "## Build\r\n",
            "<h3 title='a > b'>設定 <em title='>'>概要</em>\r\n `code`</h3><h4>Next</h4>\r\n",
            "#### Output\r\n",
            "<h2>End</h2>",
        );
        let facts = mdx(source);
        let starts = facts.headings.iter().map(|h| h.start).collect::<Vec<_>>();
        assert_eq!(
            starts,
            ["## Build", "<h3 ", "<h4>", "#### Output", "<h2>"].map(|s| source.find(s).unwrap())
        );
        let headings: Vec<_> = facts
            .headings
            .iter()
            .map(|h| (h.level, h.text.as_ref(), h.line.unwrap().get()))
            .collect();
        assert_eq!(
            headings,
            [
                (2, "Build", 4),
                (3, "設定 概要 `code`", 5),
                (4, "Next", 6),
                (4, "Output", 7),
                (2, "End", 8),
            ]
        );
    }

    #[test]
    fn mdx_ignores_examples_and_opaque_markup_for_headings_and_images() {
        let source = concat!(
            "<!-- <h3>Note</h3><img/>\n# Hidden\n-->\n",
            "<script>const example = '<h2>Hi</h2><img/>';\n# Hidden\n</script>\n",
            "<style>div::after { content: '<img/>' }</style>\n",
            "{/* <h1>String</h1><img/>\n# Hidden\n*/}\n",
            "<Card example='<h4>Example</h4><img/>\n# Hidden' />\n",
            "`<img/><h3>Inline</h3>`\n~~~mdx\n<img/><h1>Fence</h1>\n~~~\n",
            "<h2>Unclosed<img alt='a > b' width={w} height='20'/>",
        );
        let facts = mdx(source);
        assert!(facts.headings.is_empty(), "{:?}", facts.headings);
        assert_eq!(facts.images.len(), 1);
        assert_eq!(
            facts.images[0].span.slice(source),
            "<img alt='a > b' width={w} height='20'/>"
        );
        assert!(
            matches!(&facts.parse_warnings[..], [ParseWarning::UnclosedElement { name }] if name.as_ref() == "h2")
        );
    }

    #[test]
    fn mdx_dynamic_headings_keep_levels_without_proving_fragments_missing() {
        for markup in [
            "<h2>{title}</h2>",
            "<h2><Title /></h2>",
            "<h2>See {link}</h2>",
            "<h2 id={slug}>Options</h2>",
            "<h2 {...attrs}>Options</h2>",
        ] {
            let source = format!("# Start\n{markup}\n### End");
            let facts = mdx(&source);
            assert_eq!(facts.headings.len(), 3);
            assert_eq!(facts.headings[1].level, 2);
            let set = AnchorSet::build(&facts.headings, &source);
            assert_eq!(set.verdict("end"), AnchorVerdict::Found);
            assert_eq!(set.verdict("runtime"), AnchorVerdict::Unverifiable);
        }
    }

    #[test]
    fn mdx_nested_headings_keep_opening_order_after_stray_close() {
        let source = "<h2>Outer</h4><h3>Inner</h3></h2>\n## After";
        let facts = mdx(source);
        assert_eq!(
            facts.headings.iter().map(|h| h.level).collect::<Vec<_>>(),
            [2, 3, 2]
        );
        assert!(
            matches!(&facts.parse_warnings[..], [ParseWarning::StrayCloseTag { name }] if name.as_ref() == "h4")
        );
    }

    #[test]
    fn mdx_rejects_tag_prefixes_and_keeps_offsets_after_inline_code() {
        let source = concat!(
            "<header><h2x>skip</h2x></header>\n",
            "`<h1>skip</h1>`<h2>使い方 `code`</h2>\r\n",
            "<img-icon />`<img />`<img alt='例'/>[次](./next)\n",
            "<img",
        );
        let facts = mdx(source);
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
        let source = concat!(
            "import { Image } from 'astro:assets';\n",
            "<Outer\n  href='/a'>\n",
            "あ<Inner link='/b'><Image src='/one.png' /></Inner>\r\n",
            "<img src='/two.png' />\n",
            "</Outer>\n",
            "<Next href='/c' />\n<Image src='/three.png' />",
        );
        let facts = mdx(source);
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
    fn mdx_extracts_islands_without_requiring_an_import() {
        let source = "---\ntitle: Hi\n---\n\n# Heading\n\n<Counter client:load />\n{ok && <Badge client:visible />}";
        let facts = mdx(source);
        assert!(facts.mdx_calls.is_empty());
        assert_eq!(facts.islands[0].component_name.as_ref(), "Counter");
        assert_eq!(
            facts.islands[1].client_directive,
            Some(ClientDirective::Visible)
        );
    }

    #[test]
    fn mdx_extracts_string_href_like_props_as_link_facts() {
        let source = "---\ntitle: Hi\n---\n\n<LinkCard href=\"/guides/install/\" />\n<Card link=\"./intro/\" />";
        let facts = mdx(source);
        let targets = facts
            .links
            .iter()
            .map(|link| link.target.as_str())
            .collect::<Vec<_>>();

        assert_eq!(targets, vec!["/guides/install/", "./intro/"]);
    }

    #[test]
    fn mdx_ignores_expression_href_props_for_v1() {
        let source = "---\ntitle: Hi\n---\n\n<LinkCard href={route} />";
        let facts = mdx(source);

        assert!(facts.links.is_empty());
    }

    #[test]
    fn parse_markdown_file_records_frontmatter_non_empty_line_count() {
        let file = stub_file(WorkspaceFileKind::Markdown);
        let source = "---\ntitle: Hi\n\n# comment\nsidebar:\n---\n\nBody";
        let facts = parse_markdown_file(&file, source, &mut FileClock::default());

        assert_eq!(facts.frontmatter_non_empty_lines, 3);
    }

    #[test]
    fn mask_inline_code_image_inline_span_no_longer_reaches_extractor() {
        let source = "---\ntitle: x\n---\n\nUse `<img />` for raw HTML.\n";
        let facts = mdx(source);
        assert!(
            facts.images.is_empty(),
            "<img> inside an inline-code span must not reach the image extractor; got: {:?}",
            facts.images
        );
    }
}
