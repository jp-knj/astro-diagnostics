//! `<img>` tag extraction with attribute presence / value probing, plus
//! tree-based extraction of `astro:assets` `<Image>`/`<Picture>` usages.

use std::{collections::BTreeSet, num::NonZeroU32};

use crate::span::Span;

use super::{
    imports::ImportFact,
    offset::line_number,
    tree::{AttrValue, AttributeOrSpread, Node},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImageTagFact {
    pub(crate) has_width: bool,
    pub(crate) has_height: bool,
    pub(crate) alt: Option<Box<str>>,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

/// One use of an image component imported from `astro:assets`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)] // independent attribute-presence flags, not a state machine
pub(crate) struct ComponentImageFact {
    pub(crate) component: Box<str>,
    pub(crate) has_width: bool,
    pub(crate) has_height: bool,
    pub(crate) has_alt: bool,
    pub(crate) has_infer_size: bool,
    /// A spread makes every attribute unknowable; rules must skip (sound-first).
    pub(crate) has_spread: bool,
    pub(crate) src: ComponentImageSrc,
    pub(crate) line: Option<NonZeroU32>,
    /// Opening tag only, for stable fingerprints.
    pub(crate) span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ComponentImageSrc {
    Missing,
    /// String-literal `src` (public-folder path or remote URL) — Astro cannot
    /// infer dimensions for these.
    Literal(Box<str>),
    /// Expression `src` (usually an imported asset with intrinsic dimensions).
    Expression,
}

/// Collects usages of components imported from `astro:assets`. Rename-safe:
/// whatever local name the import binds is matched (only `Image`/`Picture`
/// are components in that module, so element usage implies an image).
pub(super) fn extract_component_images(
    nodes: &[Node],
    imports: &[ImportFact],
    source: &str,
) -> Vec<ComponentImageFact> {
    let locals = imports
        .iter()
        .filter(|import| import.source.as_ref() == "astro:assets")
        .flat_map(|import| {
            import
                .local_names
                .iter()
                .filter(|local| {
                    import.bindings.as_ref().is_none_or(|bindings| {
                        matches!(
                            bindings.get(*local).map(Box::as_ref),
                            Some("Image" | "Picture")
                        )
                    })
                })
                .map(Box::as_ref)
        })
        .collect::<BTreeSet<_>>();
    if locals.is_empty() {
        return Vec::new();
    }

    let mut facts = Vec::new();
    collect_component_images(nodes, &locals, source, &mut facts);
    facts
}

fn collect_component_images(
    nodes: &[Node],
    locals: &BTreeSet<&str>,
    source: &str,
    facts: &mut Vec<ComponentImageFact>,
) {
    for node in nodes {
        let Node::Element(element) = node else {
            continue;
        };
        if !element.shadowed && locals.contains(element.name.as_ref()) {
            facts.push(component_image_fact(element, source));
        }
        collect_component_images(&element.children, locals, source, facts);
    }
}

fn component_image_fact(element: &super::tree::Element, source: &str) -> ComponentImageFact {
    let mut fact = ComponentImageFact {
        component: element.name.clone(),
        has_width: false,
        has_height: false,
        has_alt: false,
        has_infer_size: false,
        has_spread: false,
        src: ComponentImageSrc::Missing,
        line: line_number(source, element.open_tag_span.start),
        span: element.open_tag_span,
    };

    for attribute in &element.attributes {
        match attribute {
            AttributeOrSpread::Spread(_) => fact.has_spread = true,
            AttributeOrSpread::Shorthand(slot) => {
                mark_image_attribute(&mut fact, slot.raw.trim(), None);
            }
            AttributeOrSpread::Attribute(attr) => {
                mark_image_attribute(&mut fact, attr.name.as_ref(), Some(&attr.value));
            }
        }
    }

    fact
}

fn mark_image_attribute(fact: &mut ComponentImageFact, name: &str, value: Option<&AttrValue>) {
    match name {
        "alt" => fact.has_alt = true,
        "width" => fact.has_width = true,
        "height" => fact.has_height = true,
        "inferSize" => fact.has_infer_size = true,
        "src" => {
            fact.src = match value {
                Some(AttrValue::StringLit { content, .. }) => {
                    ComponentImageSrc::Literal(content.clone())
                }
                _ => ComponentImageSrc::Expression,
            };
        }
        _ => {}
    }
}

pub(super) fn native_images(nodes: &[Node], source: &str) -> Vec<ImageTagFact> {
    nodes
        .iter()
        .filter_map(|node| {
            let Node::Element(el) = node else {
                return None;
            };
            if el.name.as_ref() != "img" {
                return None;
            }
            let attrs = component_image_fact(el, source);
            if attrs.has_spread {
                return None;
            }
            let alt = el.attributes.iter().find_map(|attr| match attr {
                AttributeOrSpread::Attribute(attr) if attr.name.as_ref() == "alt" => {
                    Some(match &attr.value {
                        AttrValue::StringLit { content, .. } => content.clone(),
                        AttrValue::None => "".into(),
                        AttrValue::Expression(slot) => slot.raw.clone(),
                    })
                }
                AttributeOrSpread::Shorthand(slot) if slot.raw.as_ref() == "alt" => {
                    Some(slot.raw.clone())
                }
                _ => None,
            });
            Some(ImageTagFact {
                has_width: attrs.has_width,
                has_height: attrs.has_height,
                alt,
                line: attrs.line,
                span: attrs.span,
            })
        })
        .collect()
}

pub(super) fn extract_image_tags(body: &str, body_offset: usize) -> Vec<ImageTagFact> {
    let bytes = body.as_bytes();
    let mut images = Vec::new();
    let mut cursor = 0;

    while cursor < bytes.len() {
        if !looks_like_img_tag_start(bytes, cursor) {
            cursor += 1;
            continue;
        }

        let tag_start = cursor;
        let Some(close_offset) = body[cursor..].find('>') else {
            break;
        };
        let tag_end = cursor + close_offset + 1;
        let contents = &body[cursor + 4..cursor + close_offset];

        images.push(ImageTagFact {
            has_width: tag_has_attribute(contents, "width"),
            has_height: tag_has_attribute(contents, "height"),
            alt: tag_attribute_value(contents, "alt").map(Into::into),
            line: line_number(body, tag_start),
            span: Span::new(body_offset + tag_start, body_offset + tag_end),
        });

        cursor = tag_end;
    }

    images
}

fn looks_like_img_tag_start(bytes: &[u8], i: usize) -> bool {
    bytes[i..].starts_with(b"<img")
        && matches!(bytes.get(i + 4), Some(b) if b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
}

/// Skips quoted and `{...}` values so attribute *values* aren't matched as names.
/// Known gap: Astro shorthand `<img {width} />` is missed (treated as opaque). OK for v1.
fn tag_has_attribute(contents: &str, name: &str) -> bool {
    tag_attribute_value(contents, name).is_some()
}

fn tag_attribute_value<'a>(contents: &'a str, name: &str) -> Option<&'a str> {
    let bytes = contents.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];

        if b == b'"' || b == b'\'' {
            i = quoted_end(bytes, i).0;
            continue;
        }

        if b == b'{' {
            i = braced_end(bytes, i).0;
            continue;
        }

        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            if &contents[start..i] == name {
                i = skip_ascii_whitespace(bytes, i);
                if bytes.get(i) != Some(&b'=') {
                    return Some("");
                }
                i = skip_ascii_whitespace(bytes, i + 1);
                return read_attribute_value(contents, i);
            }
            continue;
        }

        i += 1;
    }
    None
}

fn skip_ascii_whitespace(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

fn read_attribute_value(contents: &str, start: usize) -> Option<&str> {
    let bytes = contents.as_bytes();
    let first = *bytes.get(start)?;

    if first == b'"' || first == b'\'' {
        let (end, closed) = quoted_end(bytes, start);
        return closed.then_some(&contents[start + 1..end - 1]);
    }

    if first == b'{' {
        let (end, balanced) = braced_end(bytes, start);
        return balanced.then_some(&contents[start..end]);
    }

    let mut i = start;
    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' && bytes[i] != b'>'
    {
        i += 1;
    }
    (i > start).then_some(&contents[start..i])
}

/// Index just past the quote that opens at `start` (or EOF if unclosed), and
/// whether a closing quote was found.
fn quoted_end(bytes: &[u8], start: usize) -> (usize, bool) {
    let quote = bytes[start];
    let mut i = start + 1;
    while i < bytes.len() && bytes[i] != quote {
        i += 1;
    }
    let closed = i < bytes.len();
    (if closed { i + 1 } else { i }, closed)
}

/// Index just past the `}` matching the `{` at `start` (or EOF if unbalanced),
/// and whether the braces balanced.
fn braced_end(bytes: &[u8], start: usize) -> (usize, bool) {
    let mut depth = 1_u32;
    let mut i = start + 1;
    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        i += 1;
    }
    (i, depth == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_tag_with_width_and_height_records_both() {
        let source = "<img src=\"x\" width=\"100\" height=\"200\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert!(images[0].has_width);
        assert!(images[0].has_height);
        assert_eq!(images[0].span.slice(source), source);
    }

    #[test]
    fn image_tag_with_only_src_records_neither_dimension() {
        let source = "<img src=\"x\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert!(!images[0].has_width);
        assert!(!images[0].has_height);
    }

    #[test]
    fn image_tag_extraction_ignores_substring_in_attribute_value() {
        let source = "<img alt=\"width 100\" src=\"x\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert!(
            !images[0].has_width,
            "`width` inside a quoted attribute value must not register"
        );
    }

    #[test]
    fn image_tag_extraction_ignores_data_dash_attributes() {
        let source = "<img data-width=\"100\" data-height=\"200\" src=\"x\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert!(
            !images[0].has_width,
            "`data-width` must not satisfy the `width` attribute check"
        );
        assert!(!images[0].has_height);
    }

    #[test]
    fn image_tag_extraction_accepts_brace_expression_values() {
        let source = "<img src={src} width={w} height={h} />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert!(images[0].has_width);
        assert!(images[0].has_height);
    }

    #[test]
    fn image_tag_extraction_does_not_match_other_tags_starting_with_img() {
        let source = "<image href=\"x\" /><images />";
        let images = extract_image_tags(source, 0);
        assert!(images.is_empty(), "must match only `<img` tag exactly");
    }

    #[test]
    fn image_tag_span_uses_body_offset_for_source_coordinates() {
        let body = "<img src=\"x\" />";
        let images = extract_image_tags(body, 100);
        assert_eq!(images[0].span.start, 100);
        assert_eq!(images[0].span.end, 100 + body.len());
    }

    fn astro_assets_import(locals: &[&str]) -> Vec<ImportFact> {
        vec![ImportFact {
            escapes: BTreeSet::new(),
            bindings: None,
            source: "astro:assets".into(),
            local_names: locals.iter().map(|name| Box::from(*name)).collect(),
            line: None,
            span: Span::new(0, 0),
        }]
    }

    #[test]
    fn component_image_extraction_matches_renamed_imports_and_reads_attributes() {
        let source = "<Img src=\"/x.png\" {width} height={h} alt=\"a\" />";
        let (nodes, _) = super::super::tree::parse_template(source);
        let facts = extract_component_images(&nodes, &astro_assets_import(&["Img"]), source);

        assert_eq!(facts.len(), 1);
        let fact = &facts[0];
        assert_eq!(fact.component.as_ref(), "Img");
        assert!(fact.has_width, "shorthand `{{width}}` counts as present");
        assert!(fact.has_height);
        assert!(fact.has_alt);
        assert_eq!(fact.src, ComponentImageSrc::Literal("/x.png".into()));
    }

    #[test]
    fn component_image_extraction_marks_spread_and_expression_src() {
        let source = "<Image {...props} /><Image src={hero} />";
        let (nodes, _) = super::super::tree::parse_template(source);
        let facts = extract_component_images(&nodes, &astro_assets_import(&["Image"]), source);

        assert_eq!(facts.len(), 2);
        assert!(facts[0].has_spread);
        assert_eq!(facts[1].src, ComponentImageSrc::Expression);
    }

    #[test]
    fn component_image_extraction_ignores_components_not_from_astro_assets() {
        let source = "<Card src=\"/x.png\" /><Image src=\"/y.png\" />";
        let (nodes, _) = super::super::tree::parse_template(source);

        assert!(extract_component_images(&nodes, &[], source).is_empty());
        let facts = extract_component_images(&nodes, &astro_assets_import(&["Image"]), source);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].component.as_ref(), "Image");
    }

    #[test]
    fn image_tag_extraction_records_alt_text_shape() {
        let source = "<img src=\"x\" alt=\"Hero\" /><img src=\"y\" alt=\"\" /><img src=\"z\" />";
        let images = extract_image_tags(source, 0);

        assert_eq!(images[0].alt.as_deref(), Some("Hero"));
        assert_eq!(images[1].alt.as_deref(), Some(""));
        assert_eq!(images[2].alt, None);
    }
}
