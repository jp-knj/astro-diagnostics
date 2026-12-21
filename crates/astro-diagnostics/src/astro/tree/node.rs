//! Astro template AST node types (data model only; parser in [`super::parser`]).
//!
//! `TagKind` is purely syntactic — import resolution and framework detection
//! happen in the analysis layer. Every node carries an absolute-byte [`Span`].

use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Element {
    pub(crate) name: Box<str>,
    pub(crate) kind: TagKind,
    /// A template-local binding hides a same-named import.
    pub(crate) shadowed: bool,
    pub(crate) attributes: Vec<AttributeOrSpread>,
    pub(crate) children: Vec<Node>,
    /// Open tag through close tag (inclusive); for self-closing/void, just the tag.
    pub(crate) span: Span,
    /// Opening tag only, even for paired elements.
    pub(crate) open_tag_span: Span,
    /// The tag-name token only.
    pub(crate) name_span: Span,
    pub(crate) self_closing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Node {
    Element(Element),
    Text(TextNode),
    Expression(ExpressionSlot),
    Comment(CommentNode),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextNode {
    pub(crate) content: Box<str>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommentNode {
    /// Text between the `<!--` and `-->` delimiters.
    pub(crate) content: Box<str>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExpressionSlot {
    pub(crate) raw: Box<str>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttributeOrSpread {
    Attribute(Attribute),
    Shorthand(ExpressionSlot),
    Spread(ExpressionSlot),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attribute {
    pub(crate) name: Box<str>,
    pub(crate) name_span: Span,
    pub(crate) value: AttrValue,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttrValue {
    None,
    StringLit { content: Box<str>, span: Span },
    Expression(ExpressionSlot),
}

/// Syntactic classification by tag name only; component vs island is decided in analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TagKind {
    Html(HtmlElementShape),
    ComponentCandidate,
    AstroBuiltin(AstroBuiltinKind),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HtmlElementShape {
    Void,
    Normal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AstroBuiltinKind {
    Slot,
    Fragment,
    Script,
    Style,
}

impl TagKind {
    pub(crate) fn classify(name: &str) -> Self {
        match name {
            "slot" => Self::AstroBuiltin(AstroBuiltinKind::Slot),
            "Fragment" => Self::AstroBuiltin(AstroBuiltinKind::Fragment),
            "script" => Self::AstroBuiltin(AstroBuiltinKind::Script),
            "style" => Self::AstroBuiltin(AstroBuiltinKind::Style),
            _ => match name.chars().next() {
                Some(ch) if ch.is_ascii_uppercase() => Self::ComponentCandidate,
                _ if is_void_html_name(name) => Self::Html(HtmlElementShape::Void),
                _ => Self::Html(HtmlElementShape::Normal),
            },
        }
    }

    pub(crate) fn is_void(self) -> bool {
        matches!(self, Self::Html(HtmlElementShape::Void))
    }

    pub(crate) fn is_raw_text(self) -> bool {
        matches!(
            self,
            Self::AstroBuiltin(AstroBuiltinKind::Script | AstroBuiltinKind::Style)
        )
    }
}

fn is_void_html_name(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_recognises_lowercase_html_elements() {
        assert_eq!(
            TagKind::classify("div"),
            TagKind::Html(HtmlElementShape::Normal)
        );
        assert_eq!(
            TagKind::classify("a"),
            TagKind::Html(HtmlElementShape::Normal)
        );
        assert_eq!(
            TagKind::classify("p"),
            TagKind::Html(HtmlElementShape::Normal)
        );
    }

    #[test]
    fn classify_recognises_void_html_elements() {
        for name in [
            "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
            "track", "wbr",
        ] {
            assert_eq!(
                TagKind::classify(name),
                TagKind::Html(HtmlElementShape::Void),
                "{name} should classify as Html(Void)"
            );
        }
    }

    #[test]
    fn tag_kind_helpers_match_variant() {
        assert!(TagKind::classify("img").is_void());
        assert!(!TagKind::classify("div").is_void());
        assert!(TagKind::classify("script").is_raw_text());
        assert!(TagKind::classify("style").is_raw_text());
        assert!(!TagKind::classify("div").is_raw_text());
        assert!(!TagKind::classify("Counter").is_raw_text());
    }

    #[test]
    fn classify_recognises_uppercase_components() {
        assert_eq!(TagKind::classify("Counter"), TagKind::ComponentCandidate);
        assert_eq!(TagKind::classify("MyLayout"), TagKind::ComponentCandidate);
    }

    #[test]
    fn classify_recognises_astro_builtins() {
        assert_eq!(
            TagKind::classify("slot"),
            TagKind::AstroBuiltin(AstroBuiltinKind::Slot)
        );
        assert_eq!(
            TagKind::classify("Fragment"),
            TagKind::AstroBuiltin(AstroBuiltinKind::Fragment)
        );
        assert_eq!(
            TagKind::classify("script"),
            TagKind::AstroBuiltin(AstroBuiltinKind::Script)
        );
        assert_eq!(
            TagKind::classify("style"),
            TagKind::AstroBuiltin(AstroBuiltinKind::Style)
        );
    }

    #[test]
    fn classify_handles_empty_name_as_html() {
        assert_eq!(
            TagKind::classify(""),
            TagKind::Html(HtmlElementShape::Normal)
        );
    }

    #[test]
    fn classify_namespaced_component_keeps_component_kind() {
        // `Foo.Bar` is a component invocation in Astro; only the leading
        // character drives the syntactic classification.
        assert_eq!(TagKind::classify("Foo.Bar"), TagKind::ComponentCandidate);
    }

    #[test]
    fn element_round_trip_via_construction_and_equality() {
        let span = Span::new(0, 23);
        let name_span = Span::new(1, 8);
        let element = Element {
            shadowed: false,
            name: "Counter".into(),
            kind: TagKind::ComponentCandidate,
            attributes: Vec::new(),
            children: Vec::new(),
            span,
            open_tag_span: span,
            name_span,
            self_closing: true,
        };
        let cloned = element.clone();
        assert_eq!(element, cloned);
        assert_eq!(
            element.name_span.slice("<Counter client:load />"),
            "Counter"
        );
    }

    #[test]
    fn attribute_value_variants_are_distinct() {
        let span = Span::new(5, 9);
        let presence = AttrValue::None;
        let string_lit = AttrValue::StringLit {
            content: "x".into(),
            span,
        };
        let expr = AttrValue::Expression(ExpressionSlot {
            raw: "value".into(),
            span,
        });
        assert_ne!(presence, string_lit);
        assert_ne!(string_lit, expr);
        assert_ne!(presence, expr);
    }

    #[test]
    fn attribute_or_spread_distinguishes_three_shapes() {
        let span = Span::new(0, 4);
        let attribute = AttributeOrSpread::Attribute(Attribute {
            name: "id".into(),
            name_span: span,
            value: AttrValue::None,
            span,
        });
        let shorthand = AttributeOrSpread::Shorthand(ExpressionSlot {
            raw: "title".into(),
            span,
        });
        let spread = AttributeOrSpread::Spread(ExpressionSlot {
            raw: "rest".into(),
            span,
        });
        assert_ne!(attribute, shorthand);
        assert_ne!(shorthand, spread);
    }

    #[test]
    fn node_variants_carry_distinct_spans() {
        let element = Element {
            shadowed: false,
            name: "div".into(),
            kind: TagKind::Html(HtmlElementShape::Normal),
            attributes: Vec::new(),
            children: Vec::new(),
            span: Span::new(0, 11),
            open_tag_span: Span::new(0, 5),
            name_span: Span::new(1, 4),
            self_closing: false,
        };
        let nodes = [
            Node::Element(element),
            Node::Text(TextNode {
                content: "hello".into(),
                span: Span::new(11, 16),
            }),
            Node::Expression(ExpressionSlot {
                raw: "value".into(),
                span: Span::new(16, 23),
            }),
            Node::Comment(CommentNode {
                content: " note ".into(),
                span: Span::new(23, 35),
            }),
        ];
        assert_eq!(nodes.len(), 4);
    }
}
