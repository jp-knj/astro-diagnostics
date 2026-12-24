//! Scan template tags and attributes without building a document tree.

use crate::astro::ParseWarning;
use crate::span::Span;

use super::tag::*;

/// Parses one element's open tag at `start` (must be `<`). For void or
/// non-self-closing tags, `self_closing` is false and the caller matches the close tag.
fn parse_element<'s>(
    source: &'s str,
    start: usize,
    mut attributes: Vec<AttributeOrSpread<'s>>,
) -> Option<(Element<'s>, usize)> {
    let bytes = source.as_bytes();
    if bytes.get(start)? != &b'<' {
        return None;
    }

    let name_start = start + 1;
    let name_end = read_tag_name_end(bytes, name_start);
    if name_end == name_start {
        return None;
    }
    let name = &source[name_start..name_end];

    let mut cursor = name_end;
    let mut self_closing = false;

    loop {
        cursor = skip_attr_whitespace(bytes, cursor);
        match bytes.get(cursor) {
            Some(&b'>') => {
                cursor += 1;
                break;
            }
            Some(&b'/') => {
                if bytes.get(cursor + 1) == Some(&b'>') {
                    self_closing = true;
                    cursor += 2;
                    break;
                }
                return None;
            }
            None => return None,
            _ => {}
        }

        let (attribute, next) = parse_attribute_or_spread(source, cursor)?;
        attributes.push(attribute);
        cursor = next;
    }

    Some((
        Element {
            name,
            kind: TagKind::classify(name),
            attributes,
            open_tag_span: Span::new(start, cursor),
            name_span: Span::new(name_start, name_end),
            self_closing,
        },
        cursor,
    ))
}

fn read_tag_name_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-' {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn skip_attr_whitespace(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn parse_attribute_or_spread(
    source: &str,
    cursor: usize,
) -> Option<(AttributeOrSpread<'_>, usize)> {
    let bytes = source.as_bytes();
    let first = *bytes.get(cursor)?;

    if first == b'{' {
        let (raw, span, next) = parse_brace_expression(source, cursor)?;
        let trimmed = raw.trim();
        if let Some(spread_inner) = trimmed.strip_prefix("...") {
            return Some((
                AttributeOrSpread::Spread(ExpressionSlot {
                    raw: spread_inner.trim(),
                    span,
                }),
                next,
            ));
        }
        return Some((
            AttributeOrSpread::Shorthand(ExpressionSlot { raw: trimmed, span }),
            next,
        ));
    }

    let name_start = cursor;
    let name_end = read_attr_name_end(bytes, cursor);
    if name_end == name_start {
        return None;
    }
    let name = &source[name_start..name_end];

    let after_name = skip_attr_whitespace(bytes, name_end);
    if bytes.get(after_name) == Some(&b'=') {
        let value_start = skip_attr_whitespace(bytes, after_name + 1);
        let (value, value_end) = parse_attribute_value(source, value_start)?;
        return Some((
            AttributeOrSpread::Attribute(Attribute {
                name,
                name_span: Span::new(name_start, name_end),
                value,
                span: Span::new(name_start, value_end),
            }),
            value_end,
        ));
    }

    Some((
        AttributeOrSpread::Attribute(Attribute {
            name,
            name_span: Span::new(name_start, name_end),
            value: AttrValue::None,
            span: Span::new(name_start, name_end),
        }),
        name_end,
    ))
}

fn read_attr_name_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || b == b':' {
            i += 1;
        } else {
            break;
        }
    }
    i
}

fn parse_attribute_value(source: &str, cursor: usize) -> Option<(AttrValue<'_>, usize)> {
    let bytes = source.as_bytes();
    let first = *bytes.get(cursor)?;

    if first == b'"' || first == b'\'' {
        let close = first;
        let content_start = cursor + 1;
        let mut i = content_start;
        while i < bytes.len() && bytes[i] != close {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        return Some((
            AttrValue::StringLit {
                content: &source[content_start..i],
                span: Span::new(cursor, i + 1),
            },
            i + 1,
        ));
    }

    if first == b'{' {
        let (raw, span, next) = parse_brace_expression(source, cursor)?;
        return Some((AttrValue::Expression(ExpressionSlot { raw, span }), next));
    }

    // Astro template-literal attribute value: `attr=`…${expr}…``. The value is
    // computed at render time, so it is an Expression, not a StringLit.
    if first == b'`' {
        let end = skip_template(bytes, cursor);
        if end <= cursor + 1 || bytes.get(end - 1) != Some(&b'`') {
            return None;
        }
        return Some((
            AttrValue::Expression(ExpressionSlot {
                raw: &source[cursor + 1..end - 1],
                span: Span::new(cursor, end),
            }),
            end,
        ));
    }

    let mut i = cursor;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() || b == b'>' || b == b'/' {
            break;
        }
        i += 1;
    }
    if i == cursor {
        return None;
    }
    Some((
        AttrValue::StringLit {
            content: &source[cursor..i],
            span: Span::new(cursor, i),
        },
        i,
    ))
}

/// Consumers such as rendered HTML checks only need opening tags.
pub(crate) fn scan_template<'s>(
    source: &'s str,
    warnings: &mut Vec<ParseWarning>,
    mut visit: impl FnMut(&Element<'s>),
) {
    scan_markup(source, warnings, |_, event| {
        if let Markup::Open(tag) = event {
            visit(tag);
        }
    });
}

#[derive(Clone, Copy)]
pub(crate) enum Markup<'a, 's> {
    Open(&'a Element<'s>),
    /// Only emitted for a matching close, never for a stray tag or EOF.
    Close(&'s str),
    /// Comments, expressions and raw text cannot introduce headings or images.
    Opaque,
}

/// Ordered, disjoint spans leave the original text between events available
/// to consumers. Only unmatched names and the current attributes stay live.
pub(crate) fn scan_markup<'s>(
    source: &'s str,
    warnings: &mut Vec<ParseWarning>,
    mut visit: impl FnMut(Span, Markup<'_, 's>),
) {
    let mut stack: Vec<&str> = Vec::new();
    let mut attributes = Vec::new();
    let bytes = source.as_bytes();
    let mut cursor = 0;
    while let Some(offset) = memchr::memchr2(b'<', b'{', &bytes[cursor..]) {
        let start = cursor + offset;
        cursor = start + 1;
        if bytes.get(cursor) == Some(&b'/') && bytes[start] == b'<' {
            if let Some((name, end)) = detect_close_tag(source, start) {
                if stack.last() == Some(&name) {
                    stack.pop();
                    visit(Span::new(start, end), Markup::Close(name));
                } else {
                    warnings.push(ParseWarning::StrayCloseTag { name: name.into() });
                }
                cursor = end;
            }
            continue;
        }
        // MDX escapes such as Promise\<T> are prose.
        if start > 0 && bytes[start - 1] == b'\\' {
            continue;
        }
        if bytes[start] == b'{' {
            if let Some(end) = expression_end(source, start) {
                visit(Span::new(start, end), Markup::Opaque);
                cursor = end;
            }
            continue;
        }
        if source[start..].starts_with("<!--") {
            if let Some(end) = memchr::memmem::find(&bytes[start + 4..], b"-->") {
                cursor = start + 4 + end + 3;
                visit(Span::new(start, cursor), Markup::Opaque);
            }
            continue;
        }
        let Some((tag, end)) = parse_element(source, start, std::mem::take(&mut attributes)) else {
            continue;
        };
        visit(tag.open_tag_span, Markup::Open(&tag));
        cursor = end;
        if !tag.self_closing && !tag.kind.is_void() {
            if tag.kind.is_raw_text() {
                cursor = raw_text_end(source, end, tag.name, warnings);
                visit(Span::new(end, cursor), Markup::Opaque);
            } else {
                stack.push(tag.name);
            }
        }
        attributes = tag.attributes;
        attributes.clear();
    }
    for name in stack.into_iter().rev() {
        warnings.push(ParseWarning::UnclosedElement { name: name.into() });
    }
}

fn detect_close_tag(source: &str, cursor: usize) -> Option<(&str, usize)> {
    let bytes = source.as_bytes();
    if bytes.get(cursor)? != &b'<' {
        return None;
    }
    if bytes.get(cursor + 1)? != &b'/' {
        return None;
    }
    // Tolerate `</ Name>` (whitespace after the slash) — seen in real content.
    let name_start = skip_attr_whitespace(bytes, cursor + 2);
    let name_end = read_tag_name_end(bytes, name_start);
    if name_end == name_start {
        return None;
    }
    let after_name = skip_attr_whitespace(bytes, name_end);
    if bytes.get(after_name) == Some(&b'>') {
        Some((&source[name_start..name_end], after_name + 1))
    } else {
        None
    }
}

/// On an unclosed raw-text tag, resume scanning at the beginning of its body.
fn raw_text_end(
    source: &str,
    body_start: usize,
    name: &str,
    warnings: &mut Vec<ParseWarning>,
) -> usize {
    let mut search = body_start;
    while let Some(offset) = memchr::memmem::find(&source.as_bytes()[search..], b"</") {
        let start = search + offset;
        if let Some((close, end)) = detect_close_tag(source, start) {
            if close == name {
                return end;
            }
        }
        search = start + 2;
    }
    warnings.push(ParseWarning::UnclosedRawTextElement { name: name.into() });
    body_start
}

/// Matches a `{ … }` expression, skipping braces that appear inside strings,
/// template literals (with nested `${…}`), and comments — real JSX expressions
/// (`code={`...`}`) routinely contain unbalanced braces in string content, and a
/// naive depth count desyncs the whole parse. Returns inner text, the full span
/// including braces, and the position after the closing `}`.
fn parse_brace_expression(source: &str, cursor: usize) -> Option<(&str, Span, usize)> {
    let bytes = source.as_bytes();
    if bytes.get(cursor)? != &b'{' {
        return None;
    }
    let end = expression_end(source, cursor)?;
    let content = &source[cursor + 1..end - 1];
    Some((content, Span::new(cursor, end), end))
}

/// In JSX text, an apostrophe or URL can make a JS scanner skip the
/// closing brace as part of a string or comment. Only ask the TSX parser
/// for a boundary when an earlier brace might have closed a paired tag's
/// expression. It stops at the first token outside the expression.
fn expression_end(source: &str, open: usize) -> Option<usize> {
    use oxc_allocator::Allocator;
    use oxc_parser::Parser;
    use oxc_span::{GetSpan, SourceType};

    let bytes = source.as_bytes();
    let end = match_braced(bytes, open);
    let limit = end.map_or(source.len(), |i| i - 1);
    let inner = &source[open + 1..limit];
    if !inner
        .split_once("</")
        .is_some_and(|(_, tail)| tail.contains('}'))
    {
        return end;
    }
    let expr = inner.trim_start();
    let expr = expr.strip_prefix("...").unwrap_or(expr);
    let arena = Allocator::default();
    let Ok(parsed) = Parser::new(&arena, expr, SourceType::tsx()).parse_expression() else {
        return end;
    };
    let mut cursor = limit - expr.len() + parsed.span().end as usize;
    loop {
        cursor = skip_attr_whitespace(bytes, cursor);
        match &bytes[cursor..] {
            [b'}', ..] => return Some(cursor + 1),
            [b'/', b'/', ..] => cursor = skip_line_comment(bytes, cursor),
            [b'/', b'*', ..] => cursor = skip_block_comment(bytes, cursor),
            _ => return end,
        }
    }
}

/// `open` points at `{`; returns the index just past the matching `}`.
fn match_braced(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0_u32;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            b'\'' | b'"' => i = skip_quoted(bytes, i) - 1,
            b'`' => i = skip_template(bytes, i) - 1,
            b'/' if bytes.get(i + 1) == Some(&b'/') => i = skip_line_comment(bytes, i) - 1,
            b'/' if bytes.get(i + 1) == Some(&b'*') => i = skip_block_comment(bytes, i) - 1,
            _ => {}
        }
        i += 1;
    }
    None
}

/// `i` points at the opening quote; returns the index just past the closing one.
fn skip_quoted(bytes: &[u8], i: usize) -> usize {
    let quote = bytes[i];
    let mut j = i + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b if b == quote => return j + 1,
            _ => j += 1,
        }
    }
    bytes.len()
}

/// `i` points at the opening backtick; returns the index just past the closing one,
/// recursing through `${ … }` interpolations (which may nest templates/braces).
fn skip_template(bytes: &[u8], i: usize) -> usize {
    let mut j = i + 1;
    while j < bytes.len() {
        match bytes[j] {
            b'\\' => j += 2,
            b'`' => return j + 1,
            b'$' if bytes.get(j + 1) == Some(&b'{') => {
                j = match_braced(bytes, j + 1).unwrap_or(bytes.len());
            }
            _ => j += 1,
        }
    }
    bytes.len()
}

fn skip_line_comment(bytes: &[u8], i: usize) -> usize {
    let mut j = i + 2;
    while j < bytes.len() && bytes[j] != b'\n' {
        j += 1;
    }
    j
}

fn skip_block_comment(bytes: &[u8], i: usize) -> usize {
    let mut j = i + 2;
    while j + 1 < bytes.len() {
        if bytes[j] == b'*' && bytes[j + 1] == b'/' {
            return j + 2;
        }
        j += 1;
    }
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_element_self_closing_with_no_attributes() {
        let src = "<Counter />";
        let (element, next) = parse_element(src, 0, Vec::new()).expect("should parse");
        assert_eq!(element.name, "Counter");
        assert_eq!(element.kind, TagKind::ComponentCandidate);
        assert!(element.self_closing);
        assert!(element.attributes.is_empty());
        assert_eq!(element.open_tag_span.slice(src), "<Counter />");
        assert_eq!(element.name_span.slice(src), "Counter");
        assert_eq!(next, src.len());
    }

    #[test]
    fn parse_element_open_tag_without_close_marks_not_self_closing() {
        let src = "<div>";
        let (element, next) = parse_element(src, 0, Vec::new()).expect("should parse");
        assert_eq!(element.name, "div");
        assert_eq!(element.kind, TagKind::Html(HtmlElementShape::Normal));
        assert!(!element.self_closing);
        assert_eq!(next, src.len());
    }

    #[test]
    fn parse_element_string_lit_attribute() {
        let src = r#"<img src="/x.png" alt="hi" />"#;
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        assert_eq!(element.attributes.len(), 2);
        let AttributeOrSpread::Attribute(src_attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        assert_eq!(src_attr.name, "src");
        assert!(
            matches!(&src_attr.value, AttrValue::StringLit { content, .. } if *content == "/x.png")
        );
    }

    #[test]
    fn parse_element_presence_only_attribute() {
        let src = "<Counter client:load />";
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        let AttributeOrSpread::Attribute(attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        assert_eq!(attr.name, "client:load");
        assert_eq!(attr.value, AttrValue::None);
    }

    #[test]
    fn parse_element_brace_expression_attribute() {
        let src = "<Foo prop={value} />";
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        let AttributeOrSpread::Attribute(attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        let AttrValue::Expression(slot) = &attr.value else {
            panic!("expected expression value");
        };
        assert_eq!(slot.raw, "value");
        assert_eq!(slot.span.slice(src), "{value}");
    }

    #[test]
    fn parse_element_brace_expression_with_nested_braces() {
        let src = "<Foo prop={ { a: 1, b: 2 } } />";
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        let AttributeOrSpread::Attribute(attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        let AttrValue::Expression(slot) = &attr.value else {
            panic!("expected expression value");
        };
        assert_eq!(slot.raw, " { a: 1, b: 2 } ");
    }

    #[test]
    fn parse_element_brace_expression_ignores_braces_in_strings() {
        // Unbalanced braces inside string/template content must not desync the
        // expression matcher (regression: real `code={...}` props lost siblings).
        let src = "<Foo code={\"a } b { c\"} /><Bar />";
        let (tags, _) = scan(src);
        assert_eq!(
            tags.iter().map(|t| t.name).collect::<Vec<_>>(),
            ["Foo", "Bar"]
        );
    }

    #[test]
    fn parse_element_brace_expression_handles_template_interpolation() {
        let src = "<Foo code={`x ${ obj.f({k: 1}) } y`} /><Bar />";
        assert_eq!(openings(src).len(), 2);
    }

    #[test]
    fn parse_element_shorthand_attribute() {
        let src = "<Foo {title} />";
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        let AttributeOrSpread::Shorthand(slot) = &element.attributes[0] else {
            panic!("expected shorthand");
        };
        assert_eq!(slot.raw, "title");
    }

    #[test]
    fn parse_element_spread_attribute() {
        let src = "<Foo {...rest} />";
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        let AttributeOrSpread::Spread(slot) = &element.attributes[0] else {
            panic!("expected spread");
        };
        assert_eq!(slot.raw, "rest");
    }

    #[test]
    fn parse_element_template_literal_attribute_value_is_expression() {
        // Real-world shape (withastro/docs SourcePR.astro): the URL contains
        // `/` and `${…}`, which must not terminate the value early.
        let src = "<a href=`https://github.com/withastro/astro/pull/${number}`\n\t>x</a\n>";
        let (nodes, warnings) = scan(src);
        assert!(warnings.is_empty(), "got: {warnings:?}");
        assert_eq!(nodes.len(), 1);
        let a = &nodes[0];
        let AttributeOrSpread::Attribute(href) = &a.attributes[0] else {
            panic!("expected href attribute");
        };
        let AttrValue::Expression(slot) = &href.value else {
            panic!("template literal value must be an expression, got {href:?}");
        };
        assert_eq!(
            slot.raw,
            "https://github.com/withastro/astro/pull/${number}"
        );
    }

    #[test]
    fn parse_element_unterminated_template_literal_value_rejects_tag() {
        assert!(parse_element("<a href=`https://x", 0, Vec::new()).is_none());
    }

    #[test]
    fn parse_element_unquoted_attribute_value() {
        let src = "<img width=100 height=200>";
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        assert_eq!(element.attributes.len(), 2);
        let AttributeOrSpread::Attribute(w) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        assert!(matches!(&w.value, AttrValue::StringLit { content, .. } if *content == "100"));
    }

    #[test]
    fn parse_element_slot_is_astro_builtin() {
        let src = "<slot name=\"header\" />";
        let (element, _) = parse_element(src, 0, Vec::new()).expect("should parse");
        assert_eq!(element.kind, TagKind::AstroBuiltin(AstroBuiltinKind::Slot));
    }

    #[test]
    fn parse_element_rejects_unterminated_tag() {
        assert!(parse_element("<Foo", 0, Vec::new()).is_none());
        assert!(parse_element("<Foo prop=\"x", 0, Vec::new()).is_none());
    }

    #[test]
    fn parse_element_returns_position_after_close() {
        let src = "<Foo /><bar />";
        let (_, next) = parse_element(src, 0, Vec::new()).expect("should parse");
        assert_eq!(&src[next..], "<bar />");
    }

    fn scan(source: &str) -> (Vec<Element<'_>>, Vec<ParseWarning>) {
        let mut tags = vec![];
        let mut warnings = vec![];
        scan_template(source, &mut warnings, |tag| tags.push(tag.clone()));
        (tags, warnings)
    }

    fn openings(source: &str) -> Vec<&str> {
        let (tags, warnings) = scan(source);
        assert!(warnings.is_empty(), "{warnings:?}");
        tags.into_iter()
            .map(|tag| tag.open_tag_span.slice(source))
            .collect()
    }

    #[test]
    fn visits_nested_tags_and_siblings_in_source_order() {
        let src = "<section><h1>Title</h1><p>body</p></section><Footer />";
        assert_eq!(openings(src), ["<section>", "<h1>", "<p>", "<Footer />"]);
    }

    #[test]
    fn jsx_text_does_not_hide_the_end_of_a_braced_expression() {
        let src = concat!(
            "{xs.map(Card => <Card>I'm here</Card>)}",
            "<Next />",
            "<Box slot={xs.map(Card => <Card>It's fine</Card>)} />",
            "{xs.map(Card => <Card>https://example.com</Card>) /* end */ }",
            "<Last />",
        );
        assert_eq!(
            openings(src),
            [
                "<Next />",
                "<Box slot={xs.map(Card => <Card>It's fine</Card>)} />",
                "<Last />"
            ]
        );
    }

    #[test]
    fn skips_prose_comments_and_braced_expressions() {
        let src = r#"<p>日本語 <!-- <Aside /> --> before {fn("<False />")} after</p><Next />"#;
        assert_eq!(openings(src), ["<p>", "<Next />"]);
    }

    #[test]
    fn escapes_and_malformed_openers_do_not_hide_following_tags() {
        assert_eq!(
            openings(r"\<Ignored /> \{foo <x broken @ <Ok />"),
            ["<Ok />"]
        );
        assert_eq!(openings("<!-- unclosed <Ok />"), ["<Ok />"]);
    }

    #[test]
    fn paired_and_self_closing_components_keep_opening_spans() {
        let src = r#"<Counter code={"a > b"} client:load><span>child</span></Counter><Counter />"#;
        assert_eq!(
            openings(src),
            [
                r#"<Counter code={"a > b"} client:load>"#,
                "<span>",
                "<Counter />"
            ]
        );
    }

    #[test]
    fn whitespace_in_close_tags_is_accepted() {
        assert_eq!(openings("<p>x</ p >"), ["<p>"]);
    }

    #[test]
    fn html_void_tags_do_not_consume_following_content() {
        for name in [
            "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
            "track", "wbr",
        ] {
            let src = format!("<p>one<{name}>two<br>three</p><span>follow</span>");
            let tags = openings(&src);
            assert_eq!(tags, ["<p>", &format!("<{name}>"), "<br>", "<span>"]);
        }
    }

    #[test]
    fn uppercase_img_is_a_paired_component() {
        assert_eq!(openings("<Img>inside</Img>"), ["<Img>"]);
        let (tags, warnings) = scan("<Img>");
        assert_eq!(tags[0].kind, TagKind::ComponentCandidate);
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn script_and_style_skip_markup_and_braces() {
        let src = r#"<script>const x = "<Fake>"; const y = { a: 1 };</script><style>.x { content: "<p>"; }</style><p>next</p>"#;
        assert_eq!(openings(src), ["<script>", "<style>", "<p>"]);
        assert_eq!(
            openings("<script></script><style></style>"),
            ["<script>", "<style>"]
        );
    }

    #[test]
    fn unterminated_raw_text_recovers_at_body_start() {
        let (tags, warnings) = scan("<script>let x = 1; <Next/>");
        assert_eq!(tags[1].name, "Next");
        assert!(
            matches!(&warnings[..], [ParseWarning::UnclosedRawTextElement { name }] if name.as_ref()=="script")
        );
    }

    #[test]
    fn stray_closing_tag_keeps_the_stack_and_eof_unwinds_in_reverse() {
        let (_, warnings) = scan("<section><p>hello</section>");
        assert!(matches!(&warnings[..], [
            ParseWarning::StrayCloseTag { name: a },
            ParseWarning::UnclosedElement { name: b },
            ParseWarning::UnclosedElement { name: c }
        ] if a.as_ref()=="section" && b.as_ref()=="p" && c.as_ref()=="section"));
    }

    #[test]
    fn matching_closes_resume_after_stray_close() {
        let (tags, warnings) = scan("<p>hello</bogus></p><Ok />");
        assert_eq!(tags.len(), 2);
        assert!(
            matches!(&warnings[..], [ParseWarning::StrayCloseTag { name }] if name.as_ref()=="bogus")
        );
    }

    #[test]
    fn nesting_does_not_consume_call_stack() {
        let source = format!("{}{}", "<p>".repeat(50_000), "</p>".repeat(50_000));
        let mut warnings = Vec::new();
        let mut count = 0;
        scan_template(&source, &mut warnings, |_| count += 1);
        assert_eq!(count, 50_000);
        assert!(warnings.is_empty());
    }
}
