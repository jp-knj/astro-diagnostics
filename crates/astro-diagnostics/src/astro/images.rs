//! `<img>` tag extraction with attribute presence / value probing, plus
//! extraction of `astro:assets` `<Image>`/`<Picture>` usages.

use std::num::NonZeroU32;

use crate::{
    facts::{Presence, UnknownReason},
    span::Span,
};

use super::{
    offset::LineCursor,
    template::{AttrValue, AttributeOrSpread},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageTagFact {
    pub(crate) width: Presence,
    pub(crate) height: Presence,
    pub(crate) nonempty_alt: Presence,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

pub(super) fn mdx_image_fact(
    element: &super::template::Element<'_>,
    lines: &mut LineCursor<'_>,
) -> ImageTagFact {
    let mut image = ImageTagFact {
        width: Presence::Absent,
        height: Presence::Absent,
        nonempty_alt: Presence::Absent,
        line: lines.at(element.open_tag_span.start),
        span: element.open_tag_span,
    };
    let dynamic = Presence::Unknown(UnknownReason::Dynamic);
    for attribute in &element.attributes {
        let (name, value) = match attribute {
            AttributeOrSpread::Spread(_) => {
                image.width = image.width.merge(dynamic);
                image.height = image.height.merge(dynamic);
                image.nonempty_alt = dynamic;
                continue;
            }
            AttributeOrSpread::Shorthand(slot) => (slot.raw, None),
            AttributeOrSpread::Attribute(attr) => (attr.name, Some(&attr.value)),
        };
        match name {
            "width" => image.width = Presence::Present,
            "height" => image.height = Presence::Present,
            // A later JSX attribute can override the value from a spread.
            "alt" => {
                image.nonempty_alt = match value {
                    Some(AttrValue::StringLit { content, .. }) => {
                        Presence::known(!content.trim().is_empty())
                    }
                    Some(AttrValue::None) => Presence::Absent,
                    Some(AttrValue::Expression(_)) | None => dynamic,
                }
            }
            _ => {}
        }
    }
    image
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

pub(super) fn component_image_fact(
    element: &super::template::Element<'_>,
    lines: &mut LineCursor<'_>,
) -> ComponentImageFact {
    let mut fact = ComponentImageFact {
        component: element.name.into(),
        has_width: false,
        has_height: false,
        has_alt: false,
        has_infer_size: false,
        has_spread: false,
        src: ComponentImageSrc::Missing,
        line: lines.at(element.open_tag_span.start),
        span: element.open_tag_span,
    };

    for attribute in &element.attributes {
        match attribute {
            AttributeOrSpread::Spread(_) => fact.has_spread = true,
            AttributeOrSpread::Shorthand(slot) => {
                mark_image_attribute(&mut fact, slot.raw.trim(), None);
            }
            AttributeOrSpread::Attribute(attr) => {
                mark_image_attribute(&mut fact, attr.name, Some(&attr.value));
            }
        }
    }

    fact
}

fn mark_image_attribute(fact: &mut ComponentImageFact, name: &str, value: Option<&AttrValue<'_>>) {
    match name {
        "alt" => fact.has_alt = true,
        "width" => fact.has_width = true,
        "height" => fact.has_height = true,
        "inferSize" => fact.has_infer_size = true,
        "src" => {
            fact.src = match value {
                Some(AttrValue::StringLit { content, .. }) => {
                    ComponentImageSrc::Literal((*content).into())
                }
                _ => ComponentImageSrc::Expression,
            };
        }
        _ => {}
    }
}

/// Plain Markdown permits literal braces and has no MDX expression syntax.
pub(super) fn extract_image_tags(body: &str, body_offset: usize) -> Vec<ImageTagFact> {
    let bytes = body.as_bytes();
    let mut lines = LineCursor::new(body);
    let mut images = Vec::new();
    let mut cursor = 0;

    while let Some(offset) = memchr::memmem::find(&bytes[cursor..], b"<img") {
        let tag_start = cursor + offset;
        cursor = tag_start + 4;
        if !matches!(bytes.get(cursor), Some(b) if b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
        {
            continue;
        }

        let Some(close_offset) = memchr::memchr(b'>', &bytes[cursor..]) else {
            break;
        };
        let tag_end = cursor + close_offset + 1;
        let contents = &body[cursor..cursor + close_offset];

        images.push(ImageTagFact {
            width: Presence::known(tag_has_attribute(contents, "width")),
            height: Presence::known(tag_has_attribute(contents, "height")),
            nonempty_alt: Presence::known(
                tag_attribute_value(contents, "alt").is_some_and(|alt| !alt.trim().is_empty()),
            ),
            line: lines.at(tag_start),
            span: Span::new(body_offset + tag_start, body_offset + tag_end),
        });

        cursor = tag_end;
    }

    images
}

/// Skips quoted and `{...}` values so attribute *values* aren't matched as names.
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
    use crate::astro::tests::mdx;

    #[test]
    fn mdx_image_values_and_spreads_preserve_uncertainty_in_source_order() {
        let source = concat!(
            "説明\r\n<img alt='a > b' width={w} height='20'/>\r\n",
            "<img alt={x > y ? a : b} {width} data-height='5' />\n",
            "<img width='10' alt='' {...props} />\n",
            "<img {...props} height='20' alt=' ' />\n",
            "<img {alt} />",
        );
        let images = mdx(source).images;
        let unknown = Presence::Unknown(UnknownReason::Dynamic);
        let facts: Vec<_> = images
            .iter()
            .map(|img| (img.width, img.height, img.nonempty_alt))
            .collect();
        assert_eq!(
            facts,
            [
                (Presence::Present, Presence::Present, Presence::Present),
                (Presence::Present, Presence::Absent, unknown),
                (Presence::Present, unknown, unknown),
                (unknown, Presence::Present, Presence::Absent),
                (Presence::Absent, Presence::Absent, unknown),
            ]
        );
        assert_eq!(images[1].line.unwrap().get(), 3);
        assert_eq!(
            images[1].span.slice(source),
            "<img alt={x > y ? a : b} {width} data-height='5' />"
        );
    }

    #[test]
    fn image_tag_with_width_and_height_records_both() {
        let source = "<img src=\"x\" width=\"100\" height=\"200\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].width, Presence::Present);
        assert_eq!(images[0].height, Presence::Present);
        assert_eq!(images[0].span.slice(source), source);
    }

    #[test]
    fn image_tag_with_only_src_records_neither_dimension() {
        let source = "<img src=\"x\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].width, Presence::Absent);
        assert_eq!(images[0].height, Presence::Absent);
    }

    #[test]
    fn image_tag_extraction_ignores_substring_in_attribute_value() {
        let source = "<img alt=\"width 100\" src=\"x\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert_eq!(
            images[0].width,
            Presence::Absent,
            "`width` inside a quoted attribute value must not register"
        );
    }

    #[test]
    fn image_tag_extraction_ignores_data_dash_attributes() {
        let source = "<img data-width=\"100\" data-height=\"200\" src=\"x\" />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert_eq!(
            images[0].width,
            Presence::Absent,
            "`data-width` must not satisfy the `width` attribute check"
        );
        assert_eq!(images[0].height, Presence::Absent);
    }

    #[test]
    fn image_tag_extraction_accepts_brace_expression_values() {
        let source = "<img src={src} width={w} height={h} />";
        let images = extract_image_tags(source, 0);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].width, Presence::Present);
        assert_eq!(images[0].height, Presence::Present);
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

    #[test]
    fn component_image_extraction_matches_renamed_imports_and_reads_attributes() {
        let source = "<Img src=\"/x.png\" {width} height={h} alt=\"a\" />";
        let facts = mdx(&format!(
            "import {{Image as Img}} from 'astro:assets';\n{source}"
        ))
        .component_images;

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
        let facts =
            mdx(&format!("import {{Image}} from 'astro:assets';\n{source}")).component_images;

        assert_eq!(facts.len(), 2);
        assert!(facts[0].has_spread);
        assert_eq!(facts[1].src, ComponentImageSrc::Expression);
    }

    #[test]
    fn component_image_extraction_ignores_components_not_from_astro_assets() {
        let source = "<Card src=\"/x.png\" /><Image src=\"/y.png\" />";

        assert!(mdx(source).component_images.is_empty());
        let facts =
            mdx(&format!("import {{Image}} from 'astro:assets';\n{source}")).component_images;
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].component.as_ref(), "Image");
    }

    #[test]
    fn image_tag_extraction_records_alt_text_shape() {
        let source = "<img src=\"x\" alt=\"Hero\" /><img src=\"y\" alt=\"\" /><img src=\"z\" />";
        let images = extract_image_tags(source, 0);

        assert_eq!(images[0].nonempty_alt, Presence::Present);
        assert_eq!(images[1].nonempty_alt, Presence::Absent);
        assert_eq!(images[2].nonempty_alt, Presence::Absent);
    }
}
