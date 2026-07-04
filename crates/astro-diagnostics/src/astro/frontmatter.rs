//! Frontmatter splitting and YAML-subset parsing for markdown / MDX / Astro.

use std::collections::BTreeMap;

use super::{lexer, warning::ParseWarning};

pub(super) struct ParsedMarkdownLike<'a> {
    pub(super) frontmatter: BTreeMap<Box<str>, Box<str>>,
    pub(super) frontmatter_non_empty_lines: usize,
    pub(super) body: &'a str,
    pub(super) parse_warnings: Vec<ParseWarning>,
}

pub(super) fn parse_markdown_like(source: &str) -> ParsedMarkdownLike<'_> {
    // Astro tolerates blank lines before the opening fence, so skip them
    // (and count them: frontmatter warnings carry source line numbers).
    let mut fence_start = 0;
    let mut skipped_lines: u32 = 0;
    while let Some(line_end) = find_line_end(source, fence_start) {
        if !source[fence_start..line_end].trim().is_empty() {
            break;
        }
        fence_start = line_end;
        skipped_lines += 1;
    }

    let Some(first_line_end) = find_line_end(source, fence_start) else {
        return ParsedMarkdownLike {
            frontmatter: BTreeMap::new(),
            frontmatter_non_empty_lines: 0,
            body: source,
            parse_warnings: Vec::new(),
        };
    };

    if trim_line(&source[fence_start..first_line_end]) != "---" {
        return ParsedMarkdownLike {
            frontmatter: BTreeMap::new(),
            frontmatter_non_empty_lines: 0,
            body: source,
            parse_warnings: Vec::new(),
        };
    }

    let mut cursor = first_line_end;
    while let Some(next_line_end) = find_line_end(source, cursor) {
        let line = &source[cursor..next_line_end];
        if trim_line(line) == "---" {
            let block = &source[first_line_end..cursor];
            return ParsedMarkdownLike {
                frontmatter: parse_frontmatter_map(block),
                frontmatter_non_empty_lines: count_non_empty_frontmatter_lines(block),
                body: &source[next_line_end..],
                parse_warnings: frontmatter_warnings(block, skipped_lines),
            };
        }

        cursor = next_line_end;
    }

    ParsedMarkdownLike {
        frontmatter: BTreeMap::new(),
        frontmatter_non_empty_lines: 0,
        body: &source[first_line_end..],
        parse_warnings: vec![ParseWarning::UnterminatedFrontmatter],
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

    let remainder = &source[start..];
    match remainder.find('\n') {
        Some(offset) => Some(start + offset + 1),
        None => Some(source.len()),
    }
}

fn trim_line(line: &str) -> &str {
    line.trim_end_matches(['\r', '\n'])
}

fn parse_frontmatter_map(block: &str) -> BTreeMap<Box<str>, Box<str>> {
    let mut frontmatter = BTreeMap::new();

    for line in block.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        let Some((key, value)) = trimmed.split_once(':') else {
            continue;
        };

        let key = key.trim();
        if key.is_empty() {
            continue;
        }

        frontmatter.insert(key.into(), unquote(value.trim()).into());
    }

    frontmatter
}

fn count_non_empty_frontmatter_lines(block: &str) -> usize {
    block.lines().filter(|line| !line.trim().is_empty()).count()
}

fn frontmatter_warnings(block: &str, lines_before_fence: u32) -> Vec<ParseWarning> {
    let mut warnings = Vec::new();

    for (index, line) in block.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        // Indented lines are YAML structure — nested mappings, sequence items,
        // and block-scalar continuations (`description: >-`) — never top-level
        // entries, so they must not be validated as `key: value`.
        if line.starts_with([' ', '\t']) {
            continue;
        }
        // A top-level sequence item is valid YAML.
        if trimmed.starts_with('-') {
            continue;
        }
        // Flow collections (`{}` placeholder frontmatter, `{a: 1}`, `[...]`)
        // are valid YAML documents.
        if trimmed.starts_with(['{', '[']) {
            continue;
        }

        // The block starts one line after the opening `---`, which itself
        // sits after any skipped blank lines.
        let line_number = index as u32 + 2 + lines_before_fence;

        if let Some((key, _)) = trimmed.split_once(':') {
            if key.trim().is_empty() {
                warnings.push(ParseWarning::InvalidFrontmatterEntry {
                    line: line_number,
                    content: trimmed.into(),
                });
            }
            continue;
        }

        warnings.push(ParseWarning::InvalidFrontmatterEntry {
            line: line_number,
            content: trimmed.into(),
        });
    }

    warnings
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
        assert!(
            frontmatter_warnings(block, 0).is_empty(),
            "indented continuations, nested keys, and sequence items are valid YAML: {:?}",
            frontmatter_warnings(block, 0)
        );
    }

    #[test]
    fn top_level_line_without_colon_is_still_invalid() {
        let block = "title: x\nthis is not yaml\n";
        let warnings = frontmatter_warnings(block, 0);
        assert_eq!(warnings.len(), 1);
        // Block line 2 = source line 3 (the opening `---` is source line 1).
        assert!(matches!(
            &warnings[0],
            ParseWarning::InvalidFrontmatterEntry { line: 3, .. }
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
