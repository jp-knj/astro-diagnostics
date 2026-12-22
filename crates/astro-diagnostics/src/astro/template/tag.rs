//! Borrowed opening tags. Only the facts selected by the visitor outlive the scan.
use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Element<'a> {
    pub(crate) name: &'a str,
    pub(crate) kind: TagKind,
    pub(crate) attributes: Vec<AttributeOrSpread<'a>>,
    /// Opening tag only, even for paired elements.
    pub(crate) open_tag_span: Span,
    /// The tag-name token only.
    pub(crate) name_span: Span,
    pub(crate) self_closing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExpressionSlot<'a> {
    pub(crate) raw: &'a str,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttributeOrSpread<'a> {
    Attribute(Attribute<'a>),
    Shorthand(ExpressionSlot<'a>),
    Spread(ExpressionSlot<'a>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Attribute<'a> {
    pub(crate) name: &'a str,
    pub(crate) name_span: Span,
    pub(crate) value: AttrValue<'a>,
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AttrValue<'a> {
    None,
    StringLit { content: &'a str, span: Span },
    Expression(ExpressionSlot<'a>),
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
            name: "Counter",
            kind: TagKind::ComponentCandidate,
            attributes: Vec::new(),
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
        let string_lit = AttrValue::StringLit { content: "x", span };
        let expr = AttrValue::Expression(ExpressionSlot { raw: "value", span });
        assert_ne!(presence, string_lit);
        assert_ne!(string_lit, expr);
        assert_ne!(presence, expr);
    }

    #[test]
    fn attribute_or_spread_distinguishes_three_shapes() {
        let span = Span::new(0, 4);
        let attribute = AttributeOrSpread::Attribute(Attribute {
            name: "id",
            name_span: span,
            value: AttrValue::None,
            span,
        });
        let shorthand = AttributeOrSpread::Shorthand(ExpressionSlot { raw: "title", span });
        let spread = AttributeOrSpread::Spread(ExpressionSlot { raw: "rest", span });
        assert_ne!(attribute, shorthand);
        assert_ne!(shorthand, spread);
    }
}
