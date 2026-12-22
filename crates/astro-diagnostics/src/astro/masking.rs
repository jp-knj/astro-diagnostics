//! Fenced and inline code masking.
//!
//! Code spans are blanked (preserving byte length) before fact
//! extraction so markup that only *looks* like a tag or link inside a
//! code span never reaches the extractors.

use super::{
    headings::{markdown_heading, HeadingFact},
    imports::{ImportCollector, ImportFact},
};

pub(super) struct MarkdownBody {
    pub(super) masked: String,
    pub(super) headings: Vec<HeadingFact>,
    pub(super) imports: Vec<ImportFact>,
}

/// Make one full-length buffer and collect line-based facts while the fence
/// state, source offset and line number are already known.
pub(super) fn scan_markdown(source: &str, body: &str, mdx: bool) -> MarkdownBody {
    let (mut masked, mut number) = mask_prefix(source, body.len());
    let mut active_fence = None;
    let mut headings = Vec::new();
    let mut imports = Vec::new();
    let mut collector = ImportCollector::default();

    // Each iteration preserves the byte length of one line.
    // The output length is also the absolute offset of the next line.
    while masked.len() < source.len() {
        let remaining = &source[masked.len()..];
        number += 1;
        if remaining.starts_with('\n') {
            masked.push('\n');
            continue;
        }
        if let Some((marker, length)) = active_fence {
            let line = push_masked_line(&mut masked, remaining);
            if is_closing_fence(line.trim_start(), marker, length) {
                active_fence = None;
            }
            continue;
        }
        let end = memchr::memchr(b'\n', remaining.as_bytes()).map_or(remaining.len(), |i| i + 1);
        let line = &remaining[..end];
        let trimmed = line.trim_start();
        if let Some(fence) = opening_fence(trimmed) {
            active_fence = Some(fence);
            push_masked_line(&mut masked, line);
            continue;
        }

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
            if let Some(import) = collector.push(&masked[start..], start, number) {
                imports.push(import);
            }
        }
    }
    debug_assert_eq!(masked.len(), source.len());
    MarkdownBody {
        masked,
        headings,
        imports,
    }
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

fn is_closing_fence(line: &str, marker: u8, minimum_length: usize) -> bool {
    let length = line.bytes().take_while(|byte| *byte == marker).count();
    length >= minimum_length && line[length..].trim().is_empty()
}

/// Blank one line and return its original text for the closing fence check.
/// Preserve every CR, including embedded ones. Only LF ends a line.
fn push_masked_line<'a>(output: &mut String, source: &'a str) -> &'a str {
    let mut start = 0;
    while let Some(next) = memchr::memchr2(b'\r', b'\n', &source.as_bytes()[start..]) {
        push_spaces(output, next);
        let byte = source.as_bytes()[start + next];
        output.push(char::from(byte));
        start += next + 1;
        if byte == b'\n' {
            return &source[..start];
        }
    }
    push_spaces(output, source.len() - start);
    source
}

fn mask_prefix(source: &str, body_len: usize) -> (String, u32) {
    let mut output = String::with_capacity(source.len());
    let mut prefix = &source[..source.len() - body_len];
    let mut count = 0;
    while !prefix.is_empty() {
        let line = push_masked_line(&mut output, prefix);
        prefix = &prefix[line.len()..];
        count += u32::from(line.ends_with('\n'));
    }
    (output, count)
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
