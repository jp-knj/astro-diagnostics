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

pub(super) fn extract_markdown_headings(source: &str) -> Vec<HeadingFact> {
    let mut headings = Vec::new();

    for (index, line) in source.lines().enumerate() {
        let trimmed = line.trim_start();
        let level = trimmed.chars().take_while(|ch| *ch == '#').count();
        if !(1..=6).contains(&level) {
            continue;
        }

        let Some(rest) = trimmed.get(level..) else {
            continue;
        };

        if !rest.starts_with(' ') {
            continue;
        }

        let text = rest.trim();
        if text.is_empty() {
            continue;
        }

        headings.push(HeadingFact {
            level: level as u8,
            text: text.into(),
            line: NonZeroU32::new((index + 1) as u32),
        });
    }

    headings
}

pub(super) fn extract_html_headings(source: &str) -> Vec<HeadingFact> {
    let mut headings = Vec::new();
    let mut cursor = 0;

    while let Some(offset) = source[cursor..].find("<h") {
        let start = cursor + offset;
        let Some(level_char) = source[start + 2..].chars().next() else {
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
        let Some(next_char) = source[after_level..].chars().next() else {
            break;
        };

        if next_char != '>' && !next_char.is_whitespace() {
            cursor = after_level;
            continue;
        }

        let Some(open_tag_end_offset) = source[after_level..].find('>') else {
            break;
        };
        let content_start = after_level + open_tag_end_offset + 1;
        let close_tag = format!("</h{level}>");
        let Some(close_offset) = source[content_start..].find(&close_tag) else {
            cursor = content_start;
            continue;
        };

        let raw_text = &source[content_start..content_start + close_offset];
        let text = normalize_whitespace(&strip_markup(raw_text));
        if !text.is_empty() {
            headings.push(HeadingFact {
                level: level as u8,
                text: text.into(),
                line: line_number(source, start),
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
