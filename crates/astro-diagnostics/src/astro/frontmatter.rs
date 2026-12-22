//! Frontmatter splitting and YAML-subset parsing for markdown / MDX / Astro.

use std::collections::BTreeMap;

use super::{lexer, warning::ParseWarning};

#[derive(Default)]
pub(super) struct ParsedMarkdownLike<'a> {
    pub(super) frontmatter: BTreeMap<Box<str>, Box<str>>,
    pub(super) frontmatter_non_empty_lines: usize,
    pub(super) body: &'a str,
    pub(super) parse_warnings: Vec<ParseWarning>,
}

pub(super) fn parse_markdown_like(source: &str) -> ParsedMarkdownLike<'_> {
    let plain = ParsedMarkdownLike {
        body: source,
        ..ParsedMarkdownLike::default()
    };
    // Astro tolerates blank lines before the opening fence, so skip them
    // (and count them: frontmatter warnings carry source line numbers).
    let mut fence_start = 0;
    let mut skipped_lines = 0;
    let first_line_end = loop {
        let Some(end) = find_line_end(source, fence_start) else {
            return plain;
        };
        let line = &source[fence_start..end];
        if trim_line(line) == "---" {
            break end;
        }
        if !line.trim().is_empty() {
            return plain;
        }
        fence_start = end;
        skipped_lines += 1;
    };

    // Locate the closing fence before interpreting entries. With no terminator,
    // the rest of the file is body text and must not produce YAML warnings.
    let mut cursor = first_line_end;
    while let Some(next_line_end) = find_line_end(source, cursor) {
        let line = &source[cursor..next_line_end];
        if trim_line(line) == "---" {
            let block = &source[first_line_end..cursor];
            return parse_frontmatter(block, skipped_lines, &source[next_line_end..]);
        }

        cursor = next_line_end;
    }

    ParsedMarkdownLike {
        body: &source[first_line_end..],
        parse_warnings: vec![ParseWarning::UnterminatedFrontmatter],
        ..plain
    }
}

/// Splits `---`-delimited Astro frontmatter. Returns the script, the script's
/// byte offset within `source` (so facts extracted from it can be shifted to
/// source coordinates), the template body, and any recovery warnings.
pub(super) fn split_astro_frontmatter(source: &str) -> (&str, usize, &str, Vec<ParseWarning>) {
    let Some(first_line_end) = find_line_end(source, 0) else {
        return ("", 0, source, Vec::new());
    };

    if trim_line(&source[..first_line_end]) != "---" {
        return ("", 0, source, Vec::new());
    }

    // The JS lexer has no notion of regex literals, so a regex containing a
    // quote (`.replace(/width="[^"]+"/, '')`) can leave it stuck inside a
    // phantom string and miss the real terminator. Before declaring the
    // frontmatter unterminated, fall back to a plain line scan for a `---`
    // line — matching what Astro itself renders for such files.
    let terminator = lexer::find_frontmatter_terminator(source, first_line_end)
        .or_else(|| find_dash_dash_dash_line(source, first_line_end));

    match terminator {
        Some(close_line_start) => {
            let close_line_end = find_line_end(source, close_line_start).unwrap_or(source.len());
            (
                &source[first_line_end..close_line_start],
                first_line_end,
                &source[close_line_end..],
                Vec::new(),
            )
        }
        None => (
            &source[first_line_end..],
            first_line_end,
            "",
            vec![ParseWarning::UnterminatedAstroFrontmatter],
        ),
    }
}

fn find_dash_dash_dash_line(source: &str, start: usize) -> Option<usize> {
    let mut cursor = start;
    while let Some(line_end) = find_line_end(source, cursor) {
        if trim_line(&source[cursor..line_end]) == "---" {
            return Some(cursor);
        }
        cursor = line_end;
    }
    None
}

fn find_line_end(source: &str, start: usize) -> Option<usize> {
    if start >= source.len() {
        return None;
    }

    match memchr::memchr(b'\n', &source.as_bytes()[start..]) {
        Some(offset) => Some(start + offset + 1),
        None => Some(source.len()),
    }
}

fn trim_line(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn parse_frontmatter<'a>(
    block: &str,
    lines_before_fence: u32,
    body: &'a str,
) -> ParsedMarkdownLike<'a> {
    let mut parsed = ParsedMarkdownLike {
        body,
        ..ParsedMarkdownLike::default()
    };
    for (index, line) in block.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        parsed.frontmatter_non_empty_lines += 1;
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some((key, value)) = trimmed.split_once(':') {
            let key = key.trim();
            if !key.is_empty() {
                parsed
                    .frontmatter
                    .insert(key.into(), unquote(value.trim()).into());
                continue;
            }
        }

        // Indented YAML, sequence items and flow collections don't require
        // a top-level key. Only validate the remaining lines as key/value pairs.
        if !line.starts_with([' ', '\t']) && !trimmed.starts_with(['-', '{', '[']) {
            parsed
                .parse_warnings
                .push(ParseWarning::InvalidFrontmatterEntry {
                    line: index as u32 + 2 + lines_before_fence,
                    content: trimmed.into(),
                });
        }
    }
    parsed
}

fn unquote(value: &str) -> &str {
    if value.len() >= 2 {
        let bytes = value.as_bytes();
        let first = bytes[0];
        let last = bytes[value.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            return &value[1..value.len() - 1];
        }
    }

    value
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_scalar_continuations_and_nested_yaml_are_not_invalid_entries() {
        let block = "\
title: 初めてのAstroブログ
description: >-
  プロジェクトベースのチュートリアルでAstroの基本を学びましょう。
  始めるために必要なすべての前提知識をお届けします!
sidebar:
  label: チュートリアル
tags:
- one
- two
";
        let parsed = parse_frontmatter(block, 0, "");
        assert!(
            parsed.parse_warnings.is_empty(),
            "{:?}",
            parsed.parse_warnings
        );
        assert_eq!(parsed.frontmatter_non_empty_lines, 9);
        assert_eq!(parsed.frontmatter["label"].as_ref(), "チュートリアル");
    }

    #[test]
    fn top_level_line_without_colon_is_still_invalid() {
        let block = "title: x\nthis is not yaml\n";
        let warnings = parse_frontmatter(block, 0, "").parse_warnings;
        assert_eq!(warnings.len(), 1);
        // Block line 2 = source line 3 (the opening `---` is source line 1).
        assert!(matches!(
            &warnings[0],
            ParseWarning::InvalidFrontmatterEntry { line: 3, .. }
        ));
    }

    #[test]
    fn comments_and_invalid_entries_count_but_do_not_populate_the_map() {
        let parsed = parse_markdown_like(
            "\r\n---\r\n# title: hidden\r\n\t\r\n: missing key\r\ntitle: old\r\ntitle: 'new'\r\n---\r\nBody",
        );
        assert_eq!(parsed.body, "Body");
        assert_eq!(parsed.frontmatter_non_empty_lines, 4);
        assert_eq!(parsed.frontmatter.len(), 1);
        assert_eq!(parsed.frontmatter["title"].as_ref(), "new");
        assert!(matches!(
            parsed.parse_warnings.as_slice(),
            [ParseWarning::InvalidFrontmatterEntry { line: 5, .. }]
        ));
    }

    #[test]
    fn unterminated_block_keeps_all_entries_in_the_body() {
        let parsed = parse_markdown_like("\n---\ntitle: example\ninvalid");
        assert_eq!(parsed.body, "title: example\ninvalid");
        assert_eq!(parsed.frontmatter_non_empty_lines, 0);
        assert!(parsed.frontmatter.is_empty());
        assert!(matches!(
            parsed.parse_warnings.as_slice(),
            [ParseWarning::UnterminatedFrontmatter]
        ));
    }

    #[test]
    fn markdown_frontmatter_tolerates_leading_blank_lines() {
        let parsed = parse_markdown_like("\n\n---\ntitle: Getting Started\n---\n\nBody\n");
        assert_eq!(
            parsed.frontmatter.get("title").map(Box::as_ref),
            Some("Getting Started")
        );
        assert!(parsed.parse_warnings.is_empty());
        assert_eq!(parsed.body, "\nBody\n");
    }

    #[test]
    fn markdown_frontmatter_warning_lines_account_for_leading_blank_lines() {
        let parsed = parse_markdown_like("\n---\ntitle: x\nthis is not yaml\n---\n");
        // `this is not yaml` sits on source line 4: blank line, fence, title.
        assert!(matches!(
            parsed.parse_warnings.as_slice(),
            [ParseWarning::InvalidFrontmatterEntry { line: 4, .. }]
        ));
    }

    #[test]
    fn astro_frontmatter_with_regex_literal_falls_back_to_line_scan() {
        let source = concat!(
            "---\n",
            "let html = await Astro.slots.render('default');\n",
            "html = html.replace(/width=\"[^\"]+\"/, '');\n",
            "---\n",
            "<Fragment set:html={html} />\n",
        );
        let (script, _, body, warnings) = split_astro_frontmatter(source);
        assert!(
            warnings.is_empty(),
            "regex literal must not produce an unterminated-frontmatter warning: {warnings:?}"
        );
        assert!(script.contains("replace"));
        assert_eq!(body, "<Fragment set:html={html} />\n");
    }

    #[test]
    fn astro_frontmatter_line_scan_fallback_still_reports_truly_unterminated() {
        let source = "---\nconst regex = /width=\"[^\"]+\"/;\nno closing fence\n";
        let (_, _, body, warnings) = split_astro_frontmatter(source);
        assert!(matches!(
            warnings.as_slice(),
            [ParseWarning::UnterminatedAstroFrontmatter]
        ));
        assert_eq!(body, "");
    }
}
