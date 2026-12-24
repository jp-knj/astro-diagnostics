//! Mask fenced code, inline code and standalone MDX comments.
//!
//! Code spans are blanked (preserving byte length) before fact
//! extraction so markup that only *looks* like a tag or link inside a
//! code span never reaches the extractors.

use super::{
    headings::{markdown_heading, HeadingFact},
    imports::{ImportFact, ModuleCollector},
};

pub(super) struct MarkdownBody {
    pub(super) masked: String,
    pub(super) headings: Vec<HeadingFact>,
    pub(super) imports: Vec<ImportFact>,
    pub(super) exports: Vec<crate::Span>,
}

/// Make one full-length buffer and collect line-based facts while the fence
/// state, source offset and line number are already known.
pub(super) fn scan_markdown(source: &str, body: &str, mdx: bool) -> MarkdownBody {
    let (mut masked, mut number) = mask_prefix(source, body.len());
    let mut headings = Vec::new();
    let mut module = ModuleCollector::default();

    // A step consumes a prose line, a fence or an MDX comment. The output
    // length is always the absolute offset of the next byte to scan.
    while masked.len() < source.len() {
        let remaining = &source[masked.len()..];
        if remaining.starts_with('\n') {
            number += 1;
            masked.push('\n');
            continue;
        }
        let end = memchr::memchr(b'\n', remaining.as_bytes()).map_or(remaining.len(), |i| i + 1);
        let line = &remaining[..end];
        let trimmed = line.trim_start();
        if let Some(end) = masked_block_end(remaining, trimmed, end, mdx) {
            number += push_masked_lines(&mut masked, &remaining[..end]);
            continue;
        }

        number += 1;
        let start = masked.len() + (line.len() - trimmed.len());
        push_inline_code_masked(&mut masked, line);
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('#') {
            if let Some(heading) = markdown_heading(trimmed, start, number) {
                headings.push(heading);
            }
        }
        if mdx {
            module.push(&masked, source, start, number);
        }
    }
    debug_assert_eq!(masked.len(), source.len());
    let (imports, exports) = module.finish();
    MarkdownBody {
        masked,
        headings,
        imports,
        exports,
    }
}

fn masked_block_end(remaining: &str, trimmed: &str, line_end: usize, mdx: bool) -> Option<usize> {
    if mdx && trimmed.starts_with("{/*") {
        // Leave any markup after the closing delimiter for the next scan.
        let (_, after) = remaining.split_once("*/")?;
        let tail = after.trim_start().strip_prefix('}')?;
        return Some(remaining.len() - tail.len());
    }
    let (marker, length) = opening_fence(trimmed)?;
    Some(line_end + fence_end(&remaining[line_end..], marker, length))
}

/// Blanks inline code spans, keeping the backticks and byte length so
/// previously-collected spans still resolve. Per `CommonMark`, a span opened by
/// a run of N backticks closes at the next run of exactly N backticks
/// (so `` `x` `` can contain single backticks).
fn push_inline_code_masked(output: &mut String, line: &str) {
    let bytes = line.as_bytes();
    // Copy the delimiters together with the adjacent prose. An unmatched
    // opening run stays in the untouched tail of the line.
    let mut copied = 0;
    let mut cursor = 0;
    'spans: while let Some(next) = memchr::memchr(b'`', &bytes[cursor..]) {
        let open = cursor + next;
        let content = backtick_run_end(bytes, open);
        let length = content - open;
        cursor = content;
        while let Some(next) = memchr::memchr(b'`', &bytes[cursor..]) {
            let close = cursor + next;
            cursor = backtick_run_end(bytes, close);
            if cursor - close == length {
                output.push_str(&line[copied..content]);
                push_spaces(output, close - content);
                copied = close;
                continue 'spans;
            }
        }
        break;
    }
    output.push_str(&line[copied..]);
}

fn backtick_run_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start + 1;
    while bytes.get(end) == Some(&b'`') {
        end += 1;
    }
    end
}

/// Rebuilds a full-length masked source from an already-masked body: the
/// prefix (the frontmatter region) is blanked newline-preserving, then the
/// masked body is appended. Running extractors on the result makes every span
/// and line number source-absolute without per-extractor offset bookkeeping.
pub(super) fn splice_masked_body(source: &str, masked_body: &str) -> String {
    let (mut output, _) = mask_prefix(source, masked_body.len());
    output.push_str(masked_body);
    debug_assert_eq!(output.len(), source.len());
    output
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let marker = *line.as_bytes().first()?;
    if marker != b'`' && marker != b'~' {
        return None;
    }

    let length = line.bytes().take_while(|byte| *byte == marker).count();
    (length >= 3).then_some((marker, length))
}

/// Only inspect lines that contain at least three consecutive fence
/// markers. Check the full line for indentation, run length and trailing
/// text. Advancing past it also skips further candidates on the same line.
fn fence_end(body: &str, marker: u8, length: usize) -> usize {
    let bytes = body.as_bytes();
    let mut cursor = 0;
    let prefix = [marker; 3];
    while let Some(offset) = memchr::memmem::find(&bytes[cursor..], &prefix) {
        let at = cursor + offset;
        let start = memchr::memrchr(b'\n', &bytes[cursor..at]).map_or(cursor, |i| cursor + i + 1);
        let end = memchr::memchr(b'\n', &bytes[at..]).map_or(bytes.len(), |i| at + i + 1);
        if is_closing_fence(body[start..end].trim_start(), marker, length) {
            return end;
        }
        cursor = end;
    }
    body.len()
}

fn is_closing_fence(line: &str, marker: u8, minimum_length: usize) -> bool {
    let length = line.bytes().take_while(|byte| *byte == marker).count();
    length >= minimum_length && line[length..].trim().is_empty()
}

/// Preserve LF and every CR, including embedded ones. Blank one byte
/// per input byte. Each chunk becomes ASCII even across a UTF-8 boundary.
fn push_masked_lines(output: &mut String, source: &str) -> u32 {
    let mut lines = 0;
    let mut buffer = [0; 256];
    for chunk in source.as_bytes().chunks(buffer.len()) {
        let masked = &mut buffer[..chunk.len()];
        for (&byte, slot) in chunk.iter().zip(masked.iter_mut()) {
            lines += u32::from(byte == b'\n');
            *slot = if matches!(byte, b'\n' | b'\r') {
                byte
            } else {
                b' '
            };
        }
        output.push_str(std::str::from_utf8(masked).expect("ASCII mask"));
    }
    lines
}

fn mask_prefix(source: &str, body_len: usize) -> (String, u32) {
    let mut output = String::with_capacity(source.len());
    let number = push_masked_lines(&mut output, &source[..source.len() - body_len]);
    (output, number)
}

fn push_spaces(output: &mut String, mut count: usize) {
    // Copy blocks of spaces without allocating a temporary string per span.
    const SPACES: &str = "                                                                ";
    while count >= SPACES.len() {
        output.push_str(SPACES);
        count -= SPACES.len();
    }
    output.push_str(&SPACES[..count]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask_fenced_code_blocks(source: &str) -> String {
        scan_markdown(source, source, false).masked
    }

    #[test]
    fn mdx_comment_masks_only_through_its_closing_brace() {
        let source = "  {/* 日本語\r\nimport Hidden from './x';\r\n*/ }<Visible />\r\n# Title";
        let page = scan_markdown(source, source, true);
        assert!(page.imports.is_empty());
        assert_eq!(page.masked.trim_start(), "<Visible />\r\n# Title");
        assert_eq!(page.masked.len(), source.len());
        assert_eq!(page.headings[0].line.unwrap().get(), 4);
        assert_eq!(scan_markdown(source, source, false).masked, source);
    }

    #[test]
    fn only_a_matching_fence_closes_the_block() {
        let source = concat!(
            "　~~~~mdx\r\n\n~~~\n# Short\n````\n# Wrong marker\n",
            "~~~~ more\n# Trailing text\n　~~~~~\t\r\n# Visible",
        );
        let body = scan_markdown(source, source, true);
        assert_eq!(body.masked.len(), source.len());
        assert_eq!(body.masked.trim(), "# Visible");
        assert_eq!(body.headings.len(), 1);
        assert_eq!(body.headings[0].line.unwrap().get(), 10);
    }

    #[test]
    fn fence_candidates_cannot_close_mid_line_or_hide_the_following_block() {
        let source = concat!(
            "~~~~mdx\r\n",
            "text ~~~~ ~~~~\n",
            "~~~~ trailing ~~~~\n",
            "import Hidden from './example';\n",
            "　~~~~~\t\r\n",
            "```\n# Hidden\n```\n",
            "import Visible from './real';\n# Visible"
        );
        let page = scan_markdown(source, source, true);
        let visible = source.find("import Visible").unwrap();
        assert_eq!(page.masked.len(), source.len());
        assert!(page.masked[..visible].trim().is_empty());
        assert_eq!(&page.masked[visible..], &source[visible..]);
        assert_eq!(page.imports.len(), 1);
        assert_eq!(page.imports[0].span.start, visible);
        assert_eq!(page.imports[0].line.unwrap().get(), 9);
        assert_eq!(page.headings.len(), 1);
        assert_eq!(page.headings[0].line.unwrap().get(), 10);
    }

    #[test]
    fn unfinished_fence_blanks_the_last_line_without_adding_a_newline() {
        let source = "```\n\r日\r# Hidden";
        assert_eq!(mask_fenced_code_blocks(source), "   \n\r   \r        ");
    }

    #[test]
    fn unmatched_inline_run_preserves_the_tail_after_a_complete_span() {
        let source = "é `ok` ``a `b` <Visible />";
        assert_eq!(
            mask_fenced_code_blocks(source),
            "é `  ` ``a `b` <Visible />"
        );
    }

    #[test]
    fn long_code_runs_preserve_embedded_cr_and_utf8_offsets() {
        let code = "日本語".repeat(200);
        let source = format!("~~~mdx\r\n{code}\r{code}\n~~~\n`{code}` <Visible />");
        let masked = mask_fenced_code_blocks(&source);
        assert_eq!(source.len(), masked.len());
        assert_eq!(masked.find("<Visible"), source.find("<Visible"));
        let breaks = |s: &str| {
            s.char_indices()
                .filter(|(_, c)| matches!(c, '\r' | '\n'))
                .collect::<Vec<_>>()
        };
        assert_eq!(breaks(&masked), breaks(&source));
        assert!(!masked.contains('日'));
    }

    #[test]
    fn mask_inline_code_blanks_contents_keeping_backticks() {
        let masked = mask_fenced_code_blocks("see `<img />` here\n");
        assert_eq!(masked, "see `       ` here\n");
    }

    #[test]
    fn mask_inline_code_preserves_byte_length_for_utf8_content() {
        // `café` is 5 bytes (é = 2). We expect 5 space bytes.
        let masked = mask_fenced_code_blocks("hi `café` bye\n");
        assert_eq!(masked, "hi `     ` bye\n");
        assert_eq!(masked.len(), "hi `café` bye\n".len());
    }

    #[test]
    fn mask_inline_code_handles_multiple_spans_on_one_line() {
        let masked = mask_fenced_code_blocks("foo `a` mid `bb` end\n");
        assert_eq!(masked, "foo ` ` mid `  ` end\n");
    }

    #[test]
    fn mask_inline_code_leaves_unclosed_backtick_alone() {
        let masked = mask_fenced_code_blocks("text `unfinished\nnext\n");
        assert_eq!(masked, "text `unfinished\nnext\n");
    }

    #[test]
    fn mask_inline_code_masks_multi_backtick_spans() {
        // ``…`` spans may contain single backticks and markdown-link-shaped
        // content (`[`get`](./namespace)` produced false broken-link reports).
        let masked = mask_fenced_code_blocks("see ``<img />`` here\n");
        assert_eq!(masked, "see ``       `` here\n");

        let masked = mask_fenced_code_blocks("x ``[`get`](./ns)`` y\n");
        assert_eq!(masked, "x ``             `` y\n");
    }

    #[test]
    fn mask_preserves_byte_length_for_multibyte_prose() {
        // Non-ASCII text outside any code span must pass through unchanged and
        // keep its byte length so later span offsets stay valid.
        let source = "Glückwunsch — 日本語\n";
        let masked = mask_fenced_code_blocks(source);
        assert_eq!(masked, source);
        assert_eq!(masked.len(), source.len());
    }

    #[test]
    fn mask_fenced_block_with_multibyte_preserves_byte_length() {
        let source = "```\nlet s = \"café 日本\";\n```\n";
        let masked = mask_fenced_code_blocks(source);
        assert_eq!(masked.len(), source.len());
        // Fence content is blanked but newlines and overall byte length survive.
        assert!(masked.chars().all(|c| c == ' ' || c == '\n'));
    }

    #[test]
    fn mask_inline_code_inside_block_fence_is_untouched_by_inline_logic() {
        // The block fence already replaces the line's chars with spaces.
        let masked = mask_fenced_code_blocks("```\nsee `<img />` here\n```\n");
        assert_eq!(masked, "   \n                  \n   \n");
    }
}
