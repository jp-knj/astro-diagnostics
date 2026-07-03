//! Fenced and inline code masking.
//!
//! Code spans are blanked (preserving byte length) before fact
//! extraction so markup that only *looks* like a tag or link inside a
//! code span never reaches the extractors.

pub(super) fn mask_fenced_code_blocks(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut active_fence = None;

    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();

        if let Some((marker, length)) = active_fence {
            push_masked_line(&mut output, line);
            if is_closing_fence(trimmed, marker, length) {
                active_fence = None;
            }
            continue;
        }

        if let Some(fence) = opening_fence(trimmed) {
            active_fence = Some(fence);
            push_masked_line(&mut output, line);
            continue;
        }

        push_inline_code_masked(&mut output, line);
    }

    output
}

/// Blanks inline code spans, keeping the backticks and byte length so
/// previously-collected spans still resolve. Per `CommonMark`, a span opened by
/// a run of N backticks closes at the next run of exactly N backticks
/// (so `` `x` `` can contain single backticks).
fn push_inline_code_masked(output: &mut String, line: &str) {
    let bytes = line.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] != b'`' {
            // Copy the character verbatim. Iterating by byte and casting
            // `bytes[i] as char` would mis-decode multi-byte UTF-8 (each
            // continuation byte becomes a 2-byte Latin-1 char), inflating the
            // masked length and corrupting every span offset that follows.
            let ch = line[i..]
                .chars()
                .next()
                .expect("byte index is on a char boundary");
            output.push(ch);
            i += ch.len_utf8();
            continue;
        }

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
            while scan < bytes.len() && bytes[scan] != b'`' && bytes[scan] != b'\n' {
                scan += 1;
            }
            if scan >= bytes.len() || bytes[scan] == b'\n' {
                break None;
            }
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
        for _ in content_start..close_start {
            output.push(' ');
        }
        output.push_str(&line[close_start..close_start + run_len]);
        i = close_start + run_len;
    }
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
    for ch in line.chars() {
        if ch == '\r' || ch == '\n' {
            output.push(ch);
        } else {
            // Preserve byte length: a multi-byte char must be replaced by the
            // same number of single-byte spaces, or downstream span offsets drift.
            for _ in 0..ch.len_utf8() {
                output.push(' ');
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
