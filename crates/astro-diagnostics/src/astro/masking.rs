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
    let prefix = &source[..source.len() - body.len()];
    let mut masked = String::with_capacity(source.len());
    push_masked_line(&mut masked, prefix);
    let first_line = memchr::memchr_iter(b'\n', prefix.as_bytes()).count() as u32 + 1;
    let mut active_fence = None;
    let mut headings = Vec::new();
    let mut imports = Vec::new();
    let mut collector = ImportCollector::default();

    for (i, line) in body.split_inclusive('\n').enumerate() {
        let trimmed = line.trim_start();
        if let Some((marker, length)) = active_fence {
            push_masked_line(&mut masked, line);
            if is_closing_fence(trimmed, marker, length) {
                active_fence = None;
            }
            continue;
        }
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
        let number = first_line + i as u32;
        if trimmed.starts_with('#') {
            if let Some(heading) = markdown_heading(trimmed, number) {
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
    let mut i = 0;

    while let Some(next) = memchr::memchr(b'`', &bytes[i..]) {
        output.push_str(&line[i..i + next]);
        i += next;

        // Count the backtick run starting at `i`.
        let run_start = i;
        while i < bytes.len() && bytes[i] == b'`' {
            i += 1;
        }
        let run_len = i - run_start;
        let content_start = i;

        // Find the closing run of exactly `run_len` backticks on this line.
        let mut scan = content_start;
        let close_start = loop {
            let Some(next) = memchr::memchr(b'`', &bytes[scan..]) else {
                break None;
            };
            scan += next;
            let candidate = scan;
            while scan < bytes.len() && bytes[scan] == b'`' {
                scan += 1;
            }
            if scan - candidate == run_len {
                break Some(candidate);
            }
        };

        let Some(close_start) = close_start else {
            output.push_str(&line[run_start..]);
            return;
        };

        output.push_str(&line[run_start..content_start]);
        push_spaces(output, close_start - content_start);
        output.push_str(&line[close_start..close_start + run_len]);
        i = close_start + run_len;
    }
    output.push_str(&line[i..]);
}

/// Rebuilds a full-length masked source from an already-masked body: the
/// prefix (the frontmatter region) is blanked newline-preserving, then the
/// masked body is appended. Running extractors on the result makes every span
/// and line number source-absolute without per-extractor offset bookkeeping.
pub(super) fn splice_masked_body(source: &str, masked_body: &str) -> String {
    let prefix_len = source.len() - masked_body.len();
    let mut output = String::with_capacity(source.len());
    push_masked_line(&mut output, &source[..prefix_len]);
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

fn push_masked_line(output: &mut String, line: &str) {
    // A UTF-8 byte becomes one ASCII space. Preserve even embedded CRs.
    let mut start = 0;
    for end in memchr::memchr2_iter(b'\r', b'\n', line.as_bytes()) {
        push_spaces(output, end - start);
        output.push(char::from(line.as_bytes()[end]));
        start = end + 1;
    }
    push_spaces(output, line.len() - start);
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
