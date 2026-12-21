//! Recursive-descent parser producing the Astro template node tree.

use crate::astro::ParseWarning;
use crate::span::Span;

use super::node::*;

/// Parses one element's open tag at `start` (must be `<`). For void or
/// non-self-closing tags, `self_closing` is false and the caller matches the close tag.
pub(crate) fn parse_element(source: &str, start: usize) -> Option<(Element, usize)> {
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
    let mut attributes = Vec::new();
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
            name: name.into(),
            kind: TagKind::classify(name),
            shadowed: false,
            attributes,
            children: Vec::new(),
            span: Span::new(start, cursor),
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

fn parse_attribute_or_spread(source: &str, cursor: usize) -> Option<(AttributeOrSpread, usize)> {
    let bytes = source.as_bytes();
    let first = *bytes.get(cursor)?;

    if first == b'{' {
        let (raw, span, next) = parse_brace_expression(source, cursor)?;
        let trimmed = raw.trim();
        if let Some(spread_inner) = trimmed.strip_prefix("...") {
            return Some((
                AttributeOrSpread::Spread(ExpressionSlot {
                    raw: spread_inner.trim().into(),
                    span,
                }),
                next,
            ));
        }
        return Some((
            AttributeOrSpread::Shorthand(ExpressionSlot {
                raw: trimmed.into(),
                span,
            }),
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
                name: name.into(),
                name_span: Span::new(name_start, name_end),
                value,
                span: Span::new(name_start, value_end),
            }),
            value_end,
        ));
    }

    Some((
        AttributeOrSpread::Attribute(Attribute {
            name: name.into(),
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

fn parse_attribute_value(source: &str, cursor: usize) -> Option<(AttrValue, usize)> {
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
                content: source[content_start..i].into(),
                span: Span::new(cursor, i + 1),
            },
            i + 1,
        ));
    }

    if first == b'{' {
        let (raw, span, next) = parse_brace_expression(source, cursor)?;
        return Some((
            AttrValue::Expression(ExpressionSlot {
                raw: raw.into(),
                span,
            }),
            next,
        ));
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
                raw: source[cursor + 1..end - 1].into(),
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
            content: source[cursor..i].into(),
            span: Span::new(cursor, i),
        },
        i,
    ))
}

/// Parses the body into top-level nodes, recovering from unclosed elements,
/// unclosed raw-text bodies, and stray close tags (each emits a `ParseWarning`).
pub(crate) fn parse_template(source: &str) -> (Vec<Node>, Vec<ParseWarning>) {
    let mut warnings = Vec::new();
    let (nodes, _) = parse_nodes(source, 0, None, &mut warnings);
    (nodes, warnings)
}

fn parse_nodes(
    source: &str,
    mut cursor: usize,
    close_tag_name: Option<&str>,
    warnings: &mut Vec<ParseWarning>,
) -> (Vec<Node>, usize) {
    let mut nodes = Vec::new();
    let bytes = source.as_bytes();

    while cursor < bytes.len() {
        if let Some(name) = close_tag_name {
            if let Some(after_close) = match_close_tag(source, cursor, name) {
                return (nodes, after_close);
            }
        }

        if let Some((bad_name, after_close)) = detect_close_tag(source, cursor) {
            warnings.push(ParseWarning::StrayCloseTag {
                name: bad_name.into(),
            });
            cursor = after_close;
            continue;
        }

        match parse_node(source, cursor, warnings) {
            Some((node, next)) => {
                nodes.push(node);
                cursor = next;
            }
            None => {
                cursor += 1;
            }
        }
    }

    if let Some(name) = close_tag_name {
        warnings.push(ParseWarning::UnclosedElement { name: name.into() });
    }

    (nodes, cursor)
}

fn parse_node(
    source: &str,
    cursor: usize,
    warnings: &mut Vec<ParseWarning>,
) -> Option<(Node, usize)> {
    let bytes = source.as_bytes();
    let first = *bytes.get(cursor)?;

    // Markdown/MDX escapes: `\<` and `\{` are literal text (`Promise\<T>` in
    // API prose), not tag or expression openers.
    if (first == b'<' || first == b'{') && cursor > 0 && bytes[cursor - 1] == b'\\' {
        return Some((
            Node::Text(TextNode {
                content: source[cursor..=cursor].into(),
                span: Span::new(cursor, cursor + 1),
            }),
            cursor + 1,
        ));
    }

    if first == b'<' {
        if source[cursor..].starts_with("<!--") {
            return parse_comment(source, cursor)
                .map(|(comment, next)| (Node::Comment(comment), next));
        }
        if bytes.get(cursor + 1) == Some(&b'/') {
            return None;
        }
        let (mut element, after_open) = parse_element(source, cursor)?;
        let next = if element.self_closing || element.kind.is_void() {
            after_open
        } else if element.kind.is_raw_text() {
            let (children, after_close) =
                parse_raw_text_body(source, after_open, &element.name, warnings);
            element.children = children;
            element.span = Span::new(element.span.start, after_close);
            after_close
        } else {
            let (children, after_close) =
                parse_nodes(source, after_open, Some(element.name.as_ref()), warnings);
            element.children = children;
            element.span = Span::new(element.span.start, after_close);
            after_close
        };
        return Some((Node::Element(element), next));
    }

    if first == b'{' {
        let (raw, span, next) = parse_brace_expression(source, cursor)?;
        return Some((
            Node::Expression(ExpressionSlot {
                raw: raw.into(),
                span,
            }),
            next,
        ));
    }

    let mut i = cursor;
    while i < bytes.len() && bytes[i] != b'<' && bytes[i] != b'{' {
        i += 1;
    }
    if i == cursor {
        return None;
    }
    Some((
        Node::Text(TextNode {
            content: source[cursor..i].into(),
            span: Span::new(cursor, i),
        }),
        i,
    ))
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

fn parse_comment(source: &str, cursor: usize) -> Option<(CommentNode, usize)> {
    let body_start = cursor + "<!--".len();
    let close_offset = source[body_start..].find("-->")?;
    let body_end = body_start + close_offset;
    let after = body_end + "-->".len();
    Some((
        CommentNode {
            content: source[body_start..body_end].into(),
            span: Span::new(cursor, after),
        },
        after,
    ))
}

/// Matches `</{name}>` (whitespace allowed after `/` and before `>`);
/// returns the offset after `>`.
fn match_close_tag(source: &str, cursor: usize, name: &str) -> Option<usize> {
    let bytes = source.as_bytes();
    if bytes.get(cursor)? != &b'<' {
        return None;
    }
    if bytes.get(cursor + 1)? != &b'/' {
        return None;
    }
    let name_start = skip_attr_whitespace(bytes, cursor + 2);
    let name_end = read_tag_name_end(bytes, name_start);
    if &source[name_start..name_end] != name {
        return None;
    }
    let after_name = skip_attr_whitespace(bytes, name_end);
    if bytes.get(after_name) == Some(&b'>') {
        Some(after_name + 1)
    } else {
        None
    }
}

/// Reads a raw-text body (`<script>`/`<style>`) as one Text child up to `</name>`.
/// If unterminated, emits a warning and leaves the cursor at `body_start`.
fn parse_raw_text_body(
    source: &str,
    body_start: usize,
    name: &str,
    warnings: &mut Vec<ParseWarning>,
) -> (Vec<Node>, usize) {
    let mut search = body_start;
    while let Some(close_offset) = source[search..].find("</") {
        let close_candidate = search + close_offset;
        if let Some(after_close) = match_close_tag(source, close_candidate, name) {
            let raw = &source[body_start..close_candidate];
            let children = if raw.is_empty() {
                Vec::new()
            } else {
                vec![Node::Text(TextNode {
                    content: raw.into(),
                    span: Span::new(body_start, close_candidate),
                })]
            };
            return (children, after_close);
        }
        search = close_candidate + 2;
    }
    warnings.push(ParseWarning::UnclosedRawTextElement { name: name.into() });
    (Vec::new(), body_start)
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
    let end = match_braced(bytes, cursor)?;
    let content = &source[cursor + 1..end - 1];
    Some((content, Span::new(cursor, end), end))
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
        let (element, next) = parse_element(src, 0).expect("should parse");
        assert_eq!(element.name.as_ref(), "Counter");
        assert_eq!(element.kind, TagKind::ComponentCandidate);
        assert!(element.self_closing);
        assert!(element.attributes.is_empty());
        assert!(element.children.is_empty());
        assert_eq!(element.span.slice(src), "<Counter />");
        assert_eq!(element.name_span.slice(src), "Counter");
        assert_eq!(next, src.len());
    }

    #[test]
    fn parse_element_open_tag_without_close_marks_not_self_closing() {
        let src = "<div>";
        let (element, next) = parse_element(src, 0).expect("should parse");
        assert_eq!(element.name.as_ref(), "div");
        assert_eq!(element.kind, TagKind::Html(HtmlElementShape::Normal));
        assert!(!element.self_closing);
        assert_eq!(next, src.len());
    }

    #[test]
    fn parse_element_string_lit_attribute() {
        let src = r#"<img src="/x.png" alt="hi" />"#;
        let (element, _) = parse_element(src, 0).expect("should parse");
        assert_eq!(element.attributes.len(), 2);
        let AttributeOrSpread::Attribute(src_attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        assert_eq!(src_attr.name.as_ref(), "src");
        assert!(
            matches!(&src_attr.value, AttrValue::StringLit { content, .. } if content.as_ref() == "/x.png")
        );
    }

    #[test]
    fn parse_element_presence_only_attribute() {
        let src = "<Counter client:load />";
        let (element, _) = parse_element(src, 0).expect("should parse");
        let AttributeOrSpread::Attribute(attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        assert_eq!(attr.name.as_ref(), "client:load");
        assert_eq!(attr.value, AttrValue::None);
    }

    #[test]
    fn parse_element_brace_expression_attribute() {
        let src = "<Foo prop={value} />";
        let (element, _) = parse_element(src, 0).expect("should parse");
        let AttributeOrSpread::Attribute(attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        let AttrValue::Expression(slot) = &attr.value else {
            panic!("expected expression value");
        };
        assert_eq!(slot.raw.as_ref(), "value");
        assert_eq!(slot.span.slice(src), "{value}");
    }

    #[test]
    fn parse_element_brace_expression_with_nested_braces() {
        let src = "<Foo prop={ { a: 1, b: 2 } } />";
        let (element, _) = parse_element(src, 0).expect("should parse");
        let AttributeOrSpread::Attribute(attr) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        let AttrValue::Expression(slot) = &attr.value else {
            panic!("expected expression value");
        };
        assert_eq!(slot.raw.as_ref(), " { a: 1, b: 2 } ");
    }

    #[test]
    fn parse_element_brace_expression_ignores_braces_in_strings() {
        // Unbalanced braces inside string/template content must not desync the
        // expression matcher (regression: real `code={...}` props lost siblings).
        let src = "<Foo code={\"a } b { c\"} /><Bar />";
        let (nodes, _) = parse_template(src);
        let names: Vec<&str> = nodes
            .iter()
            .filter_map(|n| match n {
                Node::Element(e) => Some(e.name.as_ref()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["Foo", "Bar"]);
    }

    #[test]
    fn parse_element_brace_expression_handles_template_interpolation() {
        let src = "<Foo code={`x ${ obj.f({k: 1}) } y`} /><Bar />";
        let (nodes, _) = parse_template(src);
        let count = nodes
            .iter()
            .filter(|n| matches!(n, Node::Element(_)))
            .count();
        assert_eq!(count, 2);
    }

    #[test]
    fn parse_element_shorthand_attribute() {
        let src = "<Foo {title} />";
        let (element, _) = parse_element(src, 0).expect("should parse");
        let AttributeOrSpread::Shorthand(slot) = &element.attributes[0] else {
            panic!("expected shorthand");
        };
        assert_eq!(slot.raw.as_ref(), "title");
    }

    #[test]
    fn parse_element_spread_attribute() {
        let src = "<Foo {...rest} />";
        let (element, _) = parse_element(src, 0).expect("should parse");
        let AttributeOrSpread::Spread(slot) = &element.attributes[0] else {
            panic!("expected spread");
        };
        assert_eq!(slot.raw.as_ref(), "rest");
    }

    #[test]
    fn parse_element_template_literal_attribute_value_is_expression() {
        // Real-world shape (withastro/docs SourcePR.astro): the URL contains
        // `/` and `${…}`, which must not terminate the value early.
        let src = "<a href=`https://github.com/withastro/astro/pull/${number}`\n\t>x</a\n>";
        let (nodes, warnings) = parse_template(src);
        assert!(warnings.is_empty(), "got: {warnings:?}");
        assert_eq!(nodes.len(), 1);
        let Node::Element(a) = &nodes[0] else {
            panic!("expected <a> element");
        };
        let AttributeOrSpread::Attribute(href) = &a.attributes[0] else {
            panic!("expected href attribute");
        };
        let AttrValue::Expression(slot) = &href.value else {
            panic!("template literal value must be an expression, got {href:?}");
        };
        assert_eq!(
            slot.raw.as_ref(),
            "https://github.com/withastro/astro/pull/${number}"
        );
    }

    #[test]
    fn parse_element_unterminated_template_literal_value_rejects_tag() {
        assert!(parse_element("<a href=`https://x", 0).is_none());
    }

    #[test]
    fn parse_element_unquoted_attribute_value() {
        let src = "<img width=100 height=200>";
        let (element, _) = parse_element(src, 0).expect("should parse");
        assert_eq!(element.attributes.len(), 2);
        let AttributeOrSpread::Attribute(w) = &element.attributes[0] else {
            panic!("expected attribute");
        };
        assert!(
            matches!(&w.value, AttrValue::StringLit { content, .. } if content.as_ref() == "100")
        );
    }

    #[test]
    fn parse_element_slot_is_astro_builtin() {
        let src = "<slot name=\"header\" />";
        let (element, _) = parse_element(src, 0).expect("should parse");
        assert_eq!(element.kind, TagKind::AstroBuiltin(AstroBuiltinKind::Slot));
    }

    #[test]
    fn parse_element_rejects_unterminated_tag() {
        assert!(parse_element("<Foo", 0).is_none());
        assert!(parse_element("<Foo prop=\"x", 0).is_none());
    }

    #[test]
    fn parse_element_returns_position_after_close() {
        let src = "<Foo /><bar />";
        let (_, next) = parse_element(src, 0).expect("should parse");
        assert_eq!(&src[next..], "<bar />");
    }

    #[test]
    fn parse_template_collects_top_level_siblings() {
        let src = "<Foo /><Bar />";
        let (nodes, _) = parse_template(src);
        assert_eq!(nodes.len(), 2);
        match (&nodes[0], &nodes[1]) {
            (Node::Element(a), Node::Element(b)) => {
                assert_eq!(a.name.as_ref(), "Foo");
                assert_eq!(b.name.as_ref(), "Bar");
            }
            other => panic!("expected two elements, got {other:?}"),
        }
    }

    #[test]
    fn parse_template_text_between_tags_becomes_text_node() {
        let src = "<p>hello world</p>";
        let (nodes, _) = parse_template(src);
        assert_eq!(nodes.len(), 1);
        let Node::Element(p) = &nodes[0] else {
            panic!("expected element");
        };
        assert_eq!(p.name.as_ref(), "p");
        assert_eq!(p.children.len(), 1);
        let Node::Text(text) = &p.children[0] else {
            panic!("expected text child");
        };
        assert_eq!(text.content.as_ref(), "hello world");
    }

    #[test]
    fn parse_template_nested_elements_attach_to_correct_parent() {
        let src = "<section><h1>Title</h1><p>body</p></section>";
        let (nodes, _) = parse_template(src);
        assert_eq!(nodes.len(), 1);
        let Node::Element(section) = &nodes[0] else {
            panic!("expected section");
        };
        assert_eq!(section.children.len(), 2);
        let Node::Element(h1) = &section.children[0] else {
            panic!("expected h1");
        };
        assert_eq!(h1.name.as_ref(), "h1");
        let Node::Text(title) = &h1.children[0] else {
            panic!("expected h1 text");
        };
        assert_eq!(title.content.as_ref(), "Title");
    }

    #[test]
    fn parse_template_expression_node() {
        let src = "<h1>{title}</h1>";
        let (nodes, _) = parse_template(src);
        let Node::Element(h1) = &nodes[0] else {
            panic!("expected h1");
        };
        let Node::Expression(slot) = &h1.children[0] else {
            panic!("expected expression");
        };
        assert_eq!(slot.raw.as_ref(), "title");
        assert_eq!(slot.span.slice(src), "{title}");
    }

    #[test]
    fn parse_template_comment_node() {
        let src = "<!-- aside --><p>x</p>";
        let (nodes, _) = parse_template(src);
        assert_eq!(nodes.len(), 2);
        let Node::Comment(comment) = &nodes[0] else {
            panic!("expected comment");
        };
        assert_eq!(comment.content.as_ref(), " aside ");
        assert_eq!(comment.span.slice(src), "<!-- aside -->");
    }

    #[test]
    fn parse_template_element_span_covers_open_through_close() {
        let src = "<p>hello</p>";
        let (nodes, _) = parse_template(src);
        let Node::Element(p) = &nodes[0] else {
            panic!("expected p");
        };
        assert_eq!(p.span.slice(src), "<p>hello</p>");
    }

    #[test]
    fn parse_template_self_closing_keeps_open_only_span() {
        let src = "<Counter client:load />";
        let (nodes, _) = parse_template(src);
        let Node::Element(counter) = &nodes[0] else {
            panic!("expected counter");
        };
        assert_eq!(counter.span.slice(src), "<Counter client:load />");
        assert_eq!(counter.open_tag_span.slice(src), "<Counter client:load />");
        assert!(counter.self_closing);
        assert!(counter.children.is_empty());
    }

    #[test]
    fn parse_template_paired_component_tracks_opening_tag_span() {
        let src = "<Counter client:load><span>child</span></Counter>";
        let (nodes, _) = parse_template(src);
        let Node::Element(counter) = &nodes[0] else {
            panic!("expected counter");
        };
        assert_eq!(counter.open_tag_span.slice(src), "<Counter client:load>");
        assert_eq!(
            counter.span.slice(src),
            "<Counter client:load><span>child</span></Counter>"
        );
    }

    #[test]
    fn parse_template_opening_tag_span_ignores_gt_inside_brace_expression_strings() {
        let src = "<Counter code={\"a > b\"} client:load><span>child</span></Counter>";
        let (nodes, _) = parse_template(src);
        let Node::Element(counter) = &nodes[0] else {
            panic!("expected counter");
        };
        assert_eq!(
            counter.open_tag_span.slice(src),
            "<Counter code={\"a > b\"} client:load>"
        );
    }

    #[test]
    fn parse_template_mixed_text_expression_text() {
        let src = "<p>before {value} after</p>";
        let (nodes, _) = parse_template(src);
        let Node::Element(p) = &nodes[0] else {
            panic!("expected p");
        };
        assert_eq!(p.children.len(), 3);
        let Node::Text(t1) = &p.children[0] else {
            panic!();
        };
        assert_eq!(t1.content.as_ref(), "before ");
        let Node::Expression(e) = &p.children[1] else {
            panic!();
        };
        assert_eq!(e.raw.as_ref(), "value");
        let Node::Text(t2) = &p.children[2] else {
            panic!();
        };
        assert_eq!(t2.content.as_ref(), " after");
    }

    #[test]
    fn parse_template_skips_close_tag_with_internal_whitespace() {
        let src = "<p>x</p >";
        let (nodes, _) = parse_template(src);
        assert_eq!(nodes.len(), 1);
    }

    #[test]
    fn parse_template_void_img_has_no_children_without_self_closing() {
        let src = "<img src=\"x\"><p>next</p>";
        let (nodes, _) = parse_template(src);
        assert_eq!(nodes.len(), 2);
        let Node::Element(img) = &nodes[0] else {
            panic!("expected img");
        };
        assert_eq!(img.name.as_ref(), "img");
        assert!(img.children.is_empty());
        assert!(!img.self_closing, "void HTML element has no explicit `/`");
        let Node::Element(p) = &nodes[1] else {
            panic!("expected p");
        };
        assert_eq!(p.name.as_ref(), "p");
    }

    #[test]
    fn parse_template_void_br_does_not_swallow_following_content() {
        let src = "<p>one<br>two<br>three</p>";
        let (nodes, _) = parse_template(src);
        let Node::Element(p) = &nodes[0] else {
            panic!("expected p");
        };
        // Expect: text, br, text, br, text (5 children).
        assert_eq!(p.children.len(), 5, "got: {:?}", p.children);
    }

    #[test]
    fn parse_template_all_void_html_elements_recognised() {
        for name in [
            "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
            "track", "wbr",
        ] {
            let src = format!("<{name}><span>follow</span>");
            let (nodes, _) = parse_template(&src);
            assert_eq!(nodes.len(), 2, "{name} should be void");
            let Node::Element(void_el) = &nodes[0] else {
                panic!("{name}: expected element");
            };
            assert!(void_el.children.is_empty(), "{name} children empty");
            let Node::Element(span) = &nodes[1] else {
                panic!("{name}: expected following span");
            };
            assert_eq!(span.name.as_ref(), "span");
        }
    }

    #[test]
    fn parse_template_uppercase_img_is_not_void() {
        // `<Img>` (uppercase) is a Component, not the HTML void `img`.
        // It should recurse for children.
        let src = "<Img>inside</Img>";
        let (nodes, _) = parse_template(src);
        let Node::Element(img) = &nodes[0] else {
            panic!();
        };
        assert_eq!(img.kind, TagKind::ComponentCandidate);
        assert_eq!(img.children.len(), 1);
    }

    #[test]
    #[allow(clippy::literal_string_with_formatting_args)] // JS in test data, not a format string
    fn parse_template_script_body_is_single_text_child() {
        let src = "<script>const x = \"<div>\"; const y = {a:1};</script>";
        let (nodes, _) = parse_template(src);
        let Node::Element(script) = &nodes[0] else {
            panic!("expected script");
        };
        assert_eq!(script.kind, TagKind::AstroBuiltin(AstroBuiltinKind::Script));
        assert_eq!(script.children.len(), 1);
        let Node::Text(text) = &script.children[0] else {
            panic!("script child should be raw text, not parsed");
        };
        assert_eq!(
            text.content.as_ref(),
            "const x = \"<div>\"; const y = {a:1};"
        );
    }

    #[test]
    fn parse_template_style_body_is_single_text_child() {
        let src = "<style>p { color: red; }</style>";
        let (nodes, _) = parse_template(src);
        let Node::Element(style) = &nodes[0] else {
            panic!("expected style");
        };
        assert_eq!(style.kind, TagKind::AstroBuiltin(AstroBuiltinKind::Style));
        let Node::Text(text) = &style.children[0] else {
            panic!("style child should be raw text");
        };
        assert_eq!(text.content.as_ref(), "p { color: red; }");
    }

    #[test]
    fn parse_template_script_brace_expression_not_descended_into() {
        let src = "<script>const a = {nested: {b: 1}};</script>";
        let (nodes, _) = parse_template(src);
        let Node::Element(script) = &nodes[0] else {
            panic!();
        };
        assert_eq!(script.children.len(), 1);
        match &script.children[0] {
            Node::Text(text) => {
                assert_eq!(text.content.as_ref(), "const a = {nested: {b: 1}};");
            }
            other => panic!("expected text, got {other:?}"),
        }
    }

    #[test]
    fn parse_template_empty_script_has_no_children() {
        let src = "<script></script>";
        let (nodes, _) = parse_template(src);
        let Node::Element(script) = &nodes[0] else {
            panic!();
        };
        assert!(script.children.is_empty());
    }

    #[test]
    fn parse_template_script_with_following_element() {
        let src = "<script>let x = 1;</script><p>next</p>";
        let (nodes, _) = parse_template(src);
        assert_eq!(nodes.len(), 2);
        let Node::Element(script) = &nodes[0] else {
            panic!();
        };
        let Node::Element(p) = &nodes[1] else {
            panic!();
        };
        assert_eq!(p.name.as_ref(), "p");
        assert_eq!(script.span.slice(src), "<script>let x = 1;</script>");
    }

    #[test]
    fn parse_template_unterminated_script_emits_warning() {
        let src = "<script>let x = 1;";
        let (nodes, warnings) = parse_template(src);
        let Node::Element(script) = &nodes[0] else {
            panic!();
        };
        assert!(script.children.is_empty());
        assert_eq!(warnings.len(), 1);
        let message = warnings[0].to_string();
        assert!(
            message.contains("Unclosed `<script>`"),
            "warning was: {message}",
        );
    }

    #[test]
    fn parse_template_unclosed_element_emits_warning() {
        let src = "<section><p>hello";
        let (_, warnings) = parse_template(src);
        let messages: Vec<String> = warnings.iter().map(ToString::to_string).collect();
        assert!(
            messages.iter().any(|m| m.contains("Unclosed `<p>`")),
            "expected `<p>` unclosed warning, got: {messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains("Unclosed `<section>`")),
            "expected `<section>` unclosed warning, got: {messages:?}"
        );
    }

    #[test]
    fn parse_template_stray_close_tag_is_dropped_with_warning() {
        let src = "<p>hello</bogus></p>";
        let (nodes, warnings) = parse_template(src);
        let Node::Element(p) = &nodes[0] else {
            panic!();
        };
        // `</bogus>` is dropped, so the `<p>` text run extends up to the
        // real `</p>` and we should see exactly one text child.
        assert_eq!(p.children.len(), 1);
        let messages: Vec<String> = warnings.iter().map(ToString::to_string).collect();
        assert!(
            messages
                .iter()
                .any(|m| m.contains("Stray closing tag `</bogus>`")),
            "expected stray-close warning, got: {messages:?}"
        );
    }

    #[test]
    fn parse_template_well_formed_input_emits_no_warnings() {
        let src = "<section><h1>title</h1><p>body</p></section>";
        let (_, warnings) = parse_template(src);
        assert!(warnings.is_empty(), "got: {warnings:?}");
    }
}
