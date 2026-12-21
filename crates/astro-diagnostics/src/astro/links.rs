//! Link target classification and extraction from markdown and trees.

use std::{fmt, num::NonZeroU32};

use crate::span::Span;

use super::{offset::line_number, tree};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkFact {
    pub(crate) target: LinkTarget,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LinkTarget {
    /// Still carries any `#fragment` / `?query` suffix; stripping happens in the resolver.
    Relative(Box<str>),
    Absolute(Box<str>),
    Anchor(Box<str>),
    External(Box<str>),
}

impl LinkTarget {
    pub(crate) fn classify(raw: &str) -> Self {
        let mut trimmed = raw.trim();
        // CommonMark pointy-bracket destinations: `[text](<https://…>)`. Strip
        // the brackets so the URL scheme is detected instead of the leading `<`
        // making it look like a relative path.
        if let Some(inner) = trimmed.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            trimmed = inner.trim();
        }
        if trimmed.starts_with('#') {
            return Self::Anchor(trimmed.into());
        }
        // Targets with an interpolated/expression segment (`href="${url}"`,
        // `href="/p/{id}"`) are computed at build time; their final value isn't
        // statically known, so treat them as external rather than a broken path.
        if trimmed.contains('{') {
            return Self::External(trimmed.into());
        }
        // Vite/TypeScript import aliases (`~/…`, `@…` → configured in tsconfig
        // `paths` / astro config) are not filesystem-relative. Link checking has
        // no tsconfig in scope, so it treats them as external rather than
        // reporting false breaks; import resolution, which does read tsconfig
        // `paths`, resolves them instead (see `WorkspaceAnalysis::is_local_import`).
        if trimmed.starts_with('~') || trimmed.starts_with('@') {
            return Self::External(trimmed.into());
        }
        if trimmed.starts_with('/') {
            return Self::Absolute(trimmed.into());
        }
        if has_uri_scheme(trimmed) {
            return Self::External(trimmed.into());
        }
        Self::Relative(trimmed.into())
    }

    pub(crate) fn as_relative_path(&self) -> Option<&str> {
        match self {
            Self::Relative(s) => Some(s.as_ref()),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> &str {
        match self {
            Self::Relative(s) | Self::Absolute(s) | Self::Anchor(s) | Self::External(s) => {
                s.as_ref()
            }
        }
    }
}

impl fmt::Display for LinkTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// RFC 3986 scheme shape: ALPHA then ALPHA/DIGIT/`+`/`-`/`.`, ≥2 chars before the colon.
pub(crate) fn has_uri_scheme(target: &str) -> bool {
    let Some(colon_pos) = target.find(':') else {
        return false;
    };
    if colon_pos < 2 || colon_pos + 1 >= target.len() {
        return false;
    }
    let scheme = &target[..colon_pos];
    let mut chars = scheme.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '.' || c == '-')
}

pub(super) fn extract_markdown_links(body: &str, body_offset: usize) -> Vec<LinkFact> {
    let mut links = Vec::new();
    let mut cursor = 0;

    // Markdown links are in source order. Count each newline only once,
    // even on pages with thousands of links.
    let mut counted = 0;
    let mut line = 1;
    while let Some(open_bracket_offset) = body[cursor..].find('[') {
        let open_bracket = cursor + open_bracket_offset;
        let Some(close_bracket_offset) = body[open_bracket + 1..].find(']') else {
            break;
        };
        let close_bracket = open_bracket + 1 + close_bracket_offset;

        if !body[close_bracket + 1..].starts_with('(') {
            cursor = close_bracket + 1;
            continue;
        }

        let target_start = close_bracket + 2;
        let Some((target, close_paren)) = parse_link_destination(&body[target_start..]) else {
            // Not a valid CommonMark destination (`[.](zip\|mobi)$` regexes,
            // code-frame dumps in raw HTML, …) — this bracket pair is not a
            // link at all, so skip it rather than report a broken path.
            cursor = close_bracket + 1;
            continue;
        };
        let target_end = target_start + close_paren;
        let target = target.trim();

        if !target.is_empty() {
            line += body[counted..open_bracket]
                .bytes()
                .filter(|b| *b == b'\n')
                .count() as u32;
            counted = open_bracket;
            links.push(LinkFact {
                target: LinkTarget::classify(target),
                line: NonZeroU32::new(line),
                span: Span::new(body_offset + open_bracket, body_offset + target_end + 1),
            });
        }

        cursor = target_end + 1;
    }

    links
}

/// Parses a `CommonMark` link destination (with optional title) from the text
/// following `](`. Returns the destination and the offset of the closing `)`.
///
/// - `<…>`-bracketed destinations may contain parens and spaces.
/// - Bare destinations end at whitespace or an unbalanced `)`; balanced parens
///   are allowed (`wiki/E_(language)`).
/// - Characters that cannot appear in an unencoded destination (`|`, `"`, `<`,
///   `>`) mean this is not a link.
fn parse_link_destination(rest: &str) -> Option<(&str, usize)> {
    let bytes = rest.as_bytes();

    if bytes.first() == Some(&b'<') {
        let close_angle = rest.find('>')?;
        let close_paren = expect_optional_title_then_paren(rest, close_angle + 1)?;
        return Some((&rest[1..close_angle], close_paren));
    }

    let mut depth = 0_usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' => depth += 1,
            b')' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            b' ' | b'\t' | b'\n' | b'\r' => break,
            b'|' | b'"' | b'<' | b'>' => return None,
            _ => {}
        }
        i += 1;
    }
    let close_paren = expect_optional_title_then_paren(rest, i)?;
    Some((&rest[..i], close_paren))
}

/// After a destination: optional whitespace, optional `"…"`/`'…'` title, then
/// the closing `)`. Anything else means the bracket pair is not a link.
fn expect_optional_title_then_paren(rest: &str, mut i: usize) -> Option<usize> {
    let bytes = rest.as_bytes();
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    match bytes.get(i)? {
        b')' => Some(i),
        quote @ (b'"' | b'\'') => {
            let close_quote = rest[i + 1..].find(char::from(*quote))? + i + 1;
            let mut j = close_quote + 1;
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r') {
                j += 1;
            }
            (bytes.get(j) == Some(&b')')).then_some(j)
        }
        _ => None,
    }
}

pub(super) fn extract_attribute_links(nodes: &[tree::Node], source: &str) -> Vec<LinkFact> {
    let mut links = Vec::new();
    collect_link_attributes(nodes, source, &mut links, is_source_link_attribute_name);
    links
}

/// Extracts concrete URL-bearing attributes from rendered HTML. Unlike source
/// extraction this includes resource URLs (`src`, `poster`) and form actions:
/// once Astro has rendered the page these are all plain internal links whose
/// targets can be checked against the build output.
pub(super) fn extract_rendered_attribute_links(
    nodes: &[tree::Node],
    source: &str,
) -> Vec<LinkFact> {
    let mut links = Vec::new();
    collect_link_attributes(nodes, source, &mut links, is_rendered_link_attribute_name);
    links
}

fn collect_link_attributes(
    nodes: &[tree::Node],
    source: &str,
    links: &mut Vec<LinkFact>,
    is_link_attribute: fn(&str) -> bool,
) {
    for node in nodes {
        let tree::Node::Element(element) = node else {
            continue;
        };

        for attr in &element.attributes {
            let tree::AttributeOrSpread::Attribute(attr) = attr else {
                continue;
            };
            if !is_link_attribute(attr.name.as_ref()) {
                continue;
            }
            let tree::AttrValue::StringLit { content, .. } = &attr.value else {
                continue;
            };
            let target = content.trim();
            if target.is_empty() {
                continue;
            }

            links.push(LinkFact {
                target: LinkTarget::classify(target),
                line: line_number(source, attr.span.start),
                span: attr.span,
            });
        }

        collect_link_attributes(&element.children, source, links, is_link_attribute);
    }
}

fn is_source_link_attribute_name(name: &str) -> bool {
    matches!(name, "href" | "link")
}

fn is_rendered_link_attribute_name(name: &str) -> bool {
    ["href", "src", "poster", "action", "formaction"]
        .iter()
        .any(|candidate| name.eq_ignore_ascii_case(candidate))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_links_keep_line_numbers_across_skipped_and_multiline_text() {
        let source = "あ\r\n[a](a) [b](b)\n[skip]\n[multi\nline](c)\r\n[d](d)";
        let links = extract_markdown_links(source, 0);
        let numbers = links
            .iter()
            .map(|l| l.line.unwrap().get())
            .collect::<Vec<_>>();
        assert_eq!(numbers, [2, 2, 4, 6]);
    }

    #[test]
    fn markdown_link_span_covers_brackets_and_target() {
        let source = "see [docs](./guide.md) for more";
        let links = extract_markdown_links(source, 0);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target.as_str(), "./guide.md");
        assert!(matches!(&links[0].target, LinkTarget::Relative(_)));
        assert_eq!(links[0].span.slice(source), "[docs](./guide.md)");
    }

    #[test]
    fn markdown_link_span_shifts_by_body_offset() {
        let frontmatter = "---\ntitle: x\n---\n";
        let body = "see [docs](./guide.md) here";
        let source = format!("{frontmatter}{body}");
        let links = extract_markdown_links(body, frontmatter.len());
        assert_eq!(links[0].span.slice(&source), "[docs](./guide.md)");
    }

    #[test]
    fn pointy_bracket_destination_may_contain_parens_and_fragment() {
        // Regression: wikipedia-style URLs `<https://…/E_(language)>` used to be
        // cut at the first `)` and then reported as broken relative links.
        let source = "[E](<https://en.wikipedia.org/wiki/E_(programming_language)>)";
        let links = extract_markdown_links(source, 0);
        assert_eq!(links.len(), 1);
        assert_eq!(
            links[0].target.as_str(),
            "https://en.wikipedia.org/wiki/E_(programming_language)"
        );
        assert!(matches!(&links[0].target, LinkTarget::External(_)));
    }

    #[test]
    fn bare_destination_allows_balanced_parens() {
        let source = "[x](./guide_(v2).md)";
        let links = extract_markdown_links(source, 0);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target.as_str(), "./guide_(v2).md");
    }

    #[test]
    fn regex_and_code_dump_bracket_pairs_are_not_links() {
        // `[.](zip\|mobi)$` in an inline-code-less context (table cell reached
        // the extractor on real repos) and prose after the destination both
        // fail CommonMark's destination grammar — no link fact, no false break.
        for source in [
            r"[.](zip|mobi)$",
            "[42](el =&gt; &#123;<br /> more)",
            "[x](./a.md unexpected-prose)",
        ] {
            assert!(
                extract_markdown_links(source, 0).is_empty(),
                "{source} must not produce a link fact"
            );
        }
    }

    #[test]
    fn destination_with_quoted_title_is_extracted() {
        let source = "[x](./guide.md \"The guide\")";
        let links = extract_markdown_links(source, 0);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].target.as_str(), "./guide.md");
    }

    #[test]
    fn link_target_classifies_relative_paths_as_relative() {
        for raw in ["./foo.md", "../bar/x.mdx", "guide.html", "deep/path/file"] {
            assert!(matches!(LinkTarget::classify(raw), LinkTarget::Relative(_)));
        }
    }

    #[test]
    fn link_target_classifies_root_paths_as_absolute() {
        assert!(matches!(
            LinkTarget::classify("/about"),
            LinkTarget::Absolute(_)
        ));
        assert!(matches!(LinkTarget::classify("/"), LinkTarget::Absolute(_)));
    }

    #[test]
    fn link_target_treats_import_aliases_as_external() {
        for raw in ["~/assets/x.png", "@assets/about/diagram.svg"] {
            assert!(matches!(LinkTarget::classify(raw), LinkTarget::External(_)));
        }
    }

    #[test]
    fn link_target_treats_interpolated_targets_as_external() {
        for raw in ["${props.cfTunnelURL}", "/products/{id}", "../${slug}/index"] {
            assert!(
                matches!(LinkTarget::classify(raw), LinkTarget::External(_)),
                "{raw} should be external (dynamic), not a relative path"
            );
        }
    }

    #[test]
    fn link_target_unwraps_pointy_bracket_autolinks() {
        assert!(matches!(
            LinkTarget::classify("<https://en.wikipedia.org/wiki/Markdown>"),
            LinkTarget::External(_)
        ));
    }

    #[test]
    fn link_target_classifies_fragment_only_as_anchor() {
        assert!(matches!(
            LinkTarget::classify("#section"),
            LinkTarget::Anchor(_)
        ));
        assert!(matches!(LinkTarget::classify("#"), LinkTarget::Anchor(_)));
    }

    #[test]
    fn link_target_classifies_known_and_unknown_schemes_as_external() {
        for raw in [
            "http://example.com",
            "https://example.com",
            "mailto:hi@example.com",
            "vscode:extension/foo",
            "git+https://github.com/x/y",
        ] {
            assert!(
                matches!(LinkTarget::classify(raw), LinkTarget::External(_)),
                "expected External for {raw}",
            );
        }
    }

    #[test]
    fn link_target_classify_trims_surrounding_whitespace() {
        let target = LinkTarget::classify("  ./guide.md  ");
        assert_eq!(target.as_str(), "./guide.md");
    }

    #[test]
    fn link_target_display_round_trips_through_classify() {
        for raw in ["./foo.md", "/about", "#x", "http://example.com"] {
            assert_eq!(LinkTarget::classify(raw).to_string(), raw);
        }
    }

    #[test]
    fn link_target_as_relative_path_returns_some_only_for_relative() {
        assert_eq!(
            LinkTarget::classify("./guide.md").as_relative_path(),
            Some("./guide.md")
        );
        assert_eq!(LinkTarget::classify("/about").as_relative_path(), None);
        assert_eq!(LinkTarget::classify("#x").as_relative_path(), None);
        assert_eq!(LinkTarget::classify("http://x").as_relative_path(), None);
    }
}
