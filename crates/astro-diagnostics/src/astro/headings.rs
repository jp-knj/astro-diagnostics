//! Markdown ATX and HTML heading extraction.

use std::num::NonZeroU32;

use super::offset::LineCursor;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeadingFact {
    pub(crate) level: u8,
    pub(crate) text: Box<str>,
    /// One-based line in the original source, including frontmatter.
    pub(crate) line: Option<NonZeroU32>,
}

/// Called on a non-fenced line before masking. Inline code cannot introduce
/// an ATX prefix, and the original text is needed to construct anchor slugs.
pub(super) fn markdown_heading(line: &str, number: u32) -> Option<HeadingFact> {
    let level = line.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&level) || line.as_bytes().get(level) != Some(&b' ') {
        return None;
    }
    let text = line[level..].trim();
    (!text.is_empty()).then(|| HeadingFact {
        level: level as u8,
        text: text.into(),
        line: NonZeroU32::new(number),
    })
}

/// Detect HTML in the masked source but extract text from the original.
pub(super) fn extract_html_headings(masked: &str, raw: &str) -> Vec<HeadingFact> {
    debug_assert_eq!(masked.len(), raw.len());
    let mut headings = Vec::new();
    let mut lines = LineCursor::new(masked);
    let mut cursor = 0;

    while let Some(offset) = masked[cursor..].find('<') {
        let start = cursor + offset;
        if masked.as_bytes().get(start + 1) != Some(&b'h') {
            cursor = start + 1;
            continue;
        }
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
                line: lines.at(start),
            });
        }

        cursor = content_start + close_offset + close_tag.len();
    }

    headings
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
