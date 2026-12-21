//! Markdown ATX and HTML heading extraction.

use std::num::NonZeroU32;

use super::offset::line_number;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeadingFact {
    pub(crate) level: u8,
    pub(crate) text: Box<str>,
    /// 1-based line within the parsed body (matches the island/link convention).
    pub(crate) line: Option<NonZeroU32>,
}

/// Detects headings on the masked source (so code fences can't fake them) but
/// slices the heading text from the raw source at the same byte range —
/// masking blanks inline-code content, and anchor slugs need the real text.
/// The two inputs are byte-length-equal by construction.
pub(super) fn extract_markdown_headings(masked: &str, raw: &str) -> Vec<HeadingFact> {
    debug_assert_eq!(masked.len(), raw.len());
    let mut headings = Vec::new();
    let mut offset = 0;

    for (index, line) in masked.split_inclusive('\n').enumerate() {
        let line_len = line.len();
        let line = line.trim_end_matches(['\n', '\r']);
        let indent = line.len() - line.trim_start().len();
        let trimmed = &line[indent..];
        let level = trimmed.chars().take_while(|ch| *ch == '#').count();

        let heading_at = |text: &str| HeadingFact {
            level: level as u8,
            text: text.into(),
            line: NonZeroU32::new((index + 1) as u32),
        };

        if (1..=6).contains(&level)
            && trimmed
                .get(level..)
                .is_some_and(|rest| rest.starts_with(' '))
        {
            let raw_rest = &raw[offset + indent + level..offset + indent + trimmed.len()];
            let text = raw_rest.trim();
            if !text.is_empty() {
                headings.push(heading_at(text));
            }
        }

        offset += line_len;
    }

    headings
}

/// Same masked-detect / raw-slice split as [`extract_markdown_headings`].
pub(super) fn extract_html_headings(masked: &str, raw: &str) -> Vec<HeadingFact> {
    debug_assert_eq!(masked.len(), raw.len());
    let mut headings = Vec::new();
    let mut cursor = 0;

    while let Some(offset) = masked[cursor..].find("<h") {
        let start = cursor + offset;
        let Some(level_char) = masked[start + 2..].chars().next() else {
            break;
        };

        let Some(level) = level_char.to_digit(10) else {
            cursor = start + 2;
            continue;
        };

        if !(1..=6).contains(&level) {
            cursor = start + 2;
            continue;
        }

        let after_level = start + 2 + level_char.len_utf8();
        let Some(next_char) = masked[after_level..].chars().next() else {
            break;
        };

        if next_char != '>' && !next_char.is_whitespace() {
            cursor = after_level;
            continue;
        }

        let Some(open_tag_end_offset) = masked[after_level..].find('>') else {
            break;
        };
        let content_start = after_level + open_tag_end_offset + 1;
        let close_tag = format!("</h{level}>");
        let Some(close_offset) = masked[content_start..].find(&close_tag) else {
            cursor = content_start;
            continue;
        };

        let raw_text = &raw[content_start..content_start + close_offset];
        let text = normalize_whitespace(&strip_markup(raw_text));
        if !text.is_empty() {
            headings.push(HeadingFact {
                level: level as u8,
                text: text.into(),
                line: line_number(masked, start),
            });
        }

        cursor = content_start + close_offset + close_tag.len();
    }

    headings
}

pub(super) fn native_headings(nodes: &[super::tree::Node], source: &str) -> Vec<HeadingFact> {
    nodes
        .iter()
        .filter_map(|node| {
            let super::tree::Node::Element(el) = node else {
                return None;
            };
            let [b'h', level @ b'1'..=b'6'] = el.name.as_bytes() else {
                return None;
            };
            let inner = source
                .get(el.open_tag_span.end..el.span.end)?
                .rsplit_once("</")?
                .0;
            let text = normalize_whitespace(&strip_markup(inner));
            (!text.is_empty()).then(|| HeadingFact {
                level: level - b'0',
                text: text.into(),
                line: line_number(source, el.span.start),
            })
        })
        .collect()
}

fn strip_markup(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut inside_tag = false;

    for ch in input.chars() {
        match ch {
            '<' => inside_tag = true,
            '>' => inside_tag = false,
            _ if !inside_tag => output.push(ch),
            _ => {}
        }
    }

    output
}

fn normalize_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}
