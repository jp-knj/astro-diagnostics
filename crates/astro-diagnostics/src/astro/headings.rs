//! Markdown ATX and HTML heading extraction.

use std::{iter::Peekable, num::NonZeroU32, vec::IntoIter};

use super::{
    offset::LineCursor,
    template::{AttrValue, AttributeOrSpread, Markup, TagKind},
};
use crate::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeadingFact {
    pub(crate) start: usize,
    pub(crate) level: u8,
    pub(crate) text: Box<str>,
    /// A component, expression or spread can change the rendered anchor.
    pub(crate) dynamic: bool,
    /// One-based line in the original source, including frontmatter.
    pub(crate) line: Option<NonZeroU32>,
}

/// Called on a non-fenced line before masking. Inline code cannot introduce
/// an ATX prefix, and the original text is needed to construct anchor slugs.
pub(super) fn markdown_heading(line: &str, start: usize, number: u32) -> Option<HeadingFact> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) || line.as_bytes().get(level) != Some(&b' ') {
        return None;
    }
    let text = line[level..].trim();
    (!text.is_empty()).then(|| HeadingFact {
        start,
        level: level as u8,
        text: text.into(),
        dynamic: false,
        line: NonZeroU32::new(number),
    })
}

fn html_level(name: &str) -> Option<u8> {
    match name.as_bytes() {
        [b'h', digit @ b'1'..=b'6'] => Some(digit - b'0'),
        _ => None,
    }
}

fn dynamic_id(attr: &AttributeOrSpread<'_>) -> bool {
    match attr {
        AttributeOrSpread::Spread(_) => true,
        AttributeOrSpread::Shorthand(slot) => slot.raw == "id",
        AttributeOrSpread::Attribute(attr) => {
            attr.name == "id" && matches!(attr.value, AttrValue::Expression(_))
        }
    }
}

struct OpenHeading {
    fact: HeadingFact,
    text: String,
}

/// ATX candidates come from the line scan. Markup events identify which
/// candidates actually occur inside attributes, comments or expressions.
pub(super) struct MdxHeadings<'a> {
    source: &'a str,
    markdown: Peekable<IntoIter<HeadingFact>>,
    pending: Vec<OpenHeading>,
    text_start: usize,
    headings: Vec<HeadingFact>,
}

impl<'a> MdxHeadings<'a> {
    pub(super) fn new(source: &'a str, markdown: Vec<HeadingFact>) -> Self {
        Self {
            source,
            headings: Vec::with_capacity(markdown.len()),
            markdown: markdown.into_iter().peekable(),
            pending: Vec::new(),
            text_start: 0,
        }
    }

    pub(super) fn visit(&mut self, span: Span, event: Markup<'_, '_>, lines: &mut LineCursor<'_>) {
        while let Some(heading) = self.markdown.next_if(|h| h.start < span.end) {
            if heading.start < span.start {
                self.headings.push(heading);
            }
        }

        // Copy only the gaps between tags, from the unmasked source. A
        // nested tag can itself contain quoted '>' or multiline attributes.
        if let Some(open) = self.pending.last_mut() {
            open.text
                .push_str(&self.source[self.text_start..span.start]);
            open.fact.dynamic |= match event {
                Markup::Open(tag) => {
                    tag.kind == TagKind::ComponentCandidate || html_level(tag.name).is_some()
                }
                Markup::Opaque => true,
                Markup::Close(_) => false,
            };
        }
        self.text_start = span.end;

        match event {
            Markup::Open(tag) if !tag.self_closing => {
                if let Some(level) = html_level(tag.name) {
                    self.pending.push(OpenHeading {
                        fact: HeadingFact {
                            start: span.start,
                            level,
                            text: Box::default(),
                            dynamic: tag.attributes.iter().any(dynamic_id),
                            line: lines.at(span.start),
                        },
                        text: String::new(),
                    });
                }
            }
            Markup::Close(name) if html_level(name).is_some() => {
                let OpenHeading { mut fact, text } = self.pending.pop().expect("matched heading");
                if fact.dynamic || !text.trim().is_empty() {
                    fact.text = text.split_whitespace().collect::<Vec<_>>().join(" ").into();
                    self.headings.push(fact);
                }
            }
            _ => {}
        }
    }

    pub(super) fn finish(mut self) -> Vec<HeadingFact> {
        self.headings.extend(self.markdown);
        // Nested headings can close in reverse order.
        if !self.headings.is_sorted_by_key(|h| h.start) {
            self.headings.sort_unstable_by_key(|h| h.start);
        }
        self.headings
    }
}
