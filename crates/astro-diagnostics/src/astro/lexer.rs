//! JS-aware scanner subset used by the Astro parser.
//!
//! Tracks just enough lexical state to know whether the cursor is inside a
//! string, template literal, or comment. The frontmatter terminator (`---`
//! on its own line) only counts in [`LexState::Normal`]; `---` inside JS is
//! ignored. Template literals are treated as opaque.

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum LexState {
    Normal,
    DoubleString,
    SingleString,
    TemplateString,
    LineComment,
    BlockComment,
}

pub(crate) struct JsLexer<'a> {
    source: &'a str,
    cursor: usize,
    state: LexState,
}

impl<'a> JsLexer<'a> {
    pub(crate) fn new(source: &'a str, start: usize) -> Self {
        Self {
            source,
            cursor: start.min(source.len()),
            state: LexState::Normal,
        }
    }

    pub(crate) fn cursor(&self) -> usize {
        self.cursor
    }

    pub(crate) fn state(&self) -> LexState {
        self.state
    }

    pub(crate) fn step(&mut self) -> bool {
        let Some(remainder) = self.source.get(self.cursor..) else {
            return false;
        };
        let Some(ch) = remainder.chars().next() else {
            return false;
        };
        let ch_len = ch.len_utf8();
        let next_byte = remainder.as_bytes().get(1).copied();

        match self.state {
            LexState::Normal => {
                if ch == '/' && next_byte == Some(b'/') {
                    self.state = LexState::LineComment;
                    self.cursor += 2;
                    return true;
                }
                if ch == '/' && next_byte == Some(b'*') {
                    self.state = LexState::BlockComment;
                    self.cursor += 2;
                    return true;
                }
                match ch {
                    '"' => self.state = LexState::DoubleString,
                    '\'' => self.state = LexState::SingleString,
                    '`' => self.state = LexState::TemplateString,
                    _ => {}
                }
                self.cursor += ch_len;
            }
            LexState::DoubleString | LexState::SingleString | LexState::TemplateString => {
                let close = match self.state {
                    LexState::DoubleString => '"',
                    LexState::SingleString => '\'',
                    LexState::TemplateString => '`',
                    _ => unreachable!(),
                };
                if ch == '\\' {
                    self.cursor += ch_len;
                    if let Some(rest) = self.source.get(self.cursor..) {
                        if let Some(escaped) = rest.chars().next() {
                            self.cursor += escaped.len_utf8();
                        }
                    }
                    return true;
                }
                if ch == close {
                    self.state = LexState::Normal;
                }
                self.cursor += ch_len;
            }
            LexState::LineComment => {
                if ch == '\n' {
                    self.state = LexState::Normal;
                }
                self.cursor += ch_len;
            }
            LexState::BlockComment => {
                if ch == '*' && next_byte == Some(b'/') {
                    self.state = LexState::Normal;
                    self.cursor += 2;
                    return true;
                }
                self.cursor += ch_len;
            }
        }
        true
    }
}

/// Offset of the `---` line terminating the frontmatter block from `body_start`,
/// or `None`. Only recognised in [`LexState::Normal`]; `---` inside strings,
/// template literals, or comments is skipped.
pub(crate) fn find_frontmatter_terminator(source: &str, body_start: usize) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut lexer = JsLexer::new(source, body_start);
    let mut line_start = body_start;

    loop {
        if lexer.state() == LexState::Normal
            && lexer.cursor() == line_start
            && is_dash_dash_dash_line(source, line_start)
        {
            return Some(line_start);
        }

        let pre_cursor = lexer.cursor();
        if !lexer.step() {
            return None;
        }
        let post_cursor = lexer.cursor();

        if let Some(rel_offset) = bytes[pre_cursor..post_cursor]
            .iter()
            .rposition(|&b| b == b'\n')
        {
            line_start = pre_cursor + rel_offset + 1;
        }
    }
}

fn is_dash_dash_dash_line(source: &str, line_start: usize) -> bool {
    let bytes = source.as_bytes();
    let line_end = bytes[line_start..]
        .iter()
        .position(|&b| b == b'\n')
        .map_or(bytes.len(), |offset| line_start + offset);

    let mut content_end = line_end;
    if content_end > line_start && bytes[content_end - 1] == b'\r' {
        content_end -= 1;
    }

    &source[line_start..content_end] == "---"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_to_eof(source: &str) -> JsLexer<'_> {
        let mut lexer = JsLexer::new(source, 0);
        while lexer.step() {}
        lexer
    }

    #[test]
    fn normal_state_passes_through() {
        let lexer = run_to_eof("const x = 1;");
        assert_eq!(lexer.state(), LexState::Normal);
        assert_eq!(lexer.cursor(), "const x = 1;".len());
    }

    #[test]
    fn double_string_returns_to_normal() {
        let lexer = run_to_eof(r#"const s = "hello";"#);
        assert_eq!(lexer.state(), LexState::Normal);
    }

    #[test]
    fn single_string_returns_to_normal() {
        let lexer = run_to_eof("const s = 'hello';");
        assert_eq!(lexer.state(), LexState::Normal);
    }

    #[test]
    fn template_string_returns_to_normal() {
        let lexer = run_to_eof("const s = `hello`;");
        assert_eq!(lexer.state(), LexState::Normal);
    }

    #[test]
    fn escape_inside_double_string_is_skipped() {
        let lexer = run_to_eof(r#"const s = "a\"b";"#);
        assert_eq!(lexer.state(), LexState::Normal);
    }

    #[test]
    fn escape_inside_template_string_is_skipped() {
        let lexer = run_to_eof(r"const s = `a\`b`;");
        assert_eq!(lexer.state(), LexState::Normal);
    }

    #[test]
    fn line_comment_ends_at_newline() {
        let lexer = run_to_eof("// hi\nconst x = 1;");
        assert_eq!(lexer.state(), LexState::Normal);
    }

    #[test]
    fn block_comment_ends_at_close() {
        let lexer = run_to_eof("/* hi */const x = 1;");
        assert_eq!(lexer.state(), LexState::Normal);
    }

    #[test]
    fn unterminated_double_string_stays_in_string() {
        let lexer = run_to_eof(r#"const s = "open"#);
        assert_eq!(lexer.state(), LexState::DoubleString);
    }

    #[test]
    fn unterminated_block_comment_stays_in_comment() {
        let lexer = run_to_eof("/* open");
        assert_eq!(lexer.state(), LexState::BlockComment);
    }

    #[test]
    fn find_terminator_returns_simple_case() {
        let source = "---\nconst x = 1;\n---\n<h1>Title</h1>\n";
        let body_start = 4;
        let terminator = find_frontmatter_terminator(source, body_start);
        assert_eq!(terminator, Some("---\nconst x = 1;\n".len()));
    }

    #[test]
    fn find_terminator_skips_triple_dash_inside_double_string() {
        let source = "---\nconst d = \"---\";\n---\n<h1>x</h1>\n";
        let body_start = 4;
        let terminator = find_frontmatter_terminator(source, body_start).unwrap();
        assert_eq!(&source[terminator..terminator + 3], "---");
        assert!(terminator > "---\nconst d = \"---\";\n".len() - 4);
    }

    #[test]
    fn find_terminator_skips_triple_dash_inside_template_string() {
        let source = "---\nconst d = `---`;\n---\n<h1>x</h1>\n";
        let body_start = 4;
        let terminator = find_frontmatter_terminator(source, body_start).unwrap();
        assert_eq!(&source[terminator..terminator + 3], "---");
        assert!(terminator > "---\nconst d = `---`;\n".len() - 4);
    }

    #[test]
    fn find_terminator_skips_triple_dash_inside_line_comment() {
        let source = "---\n// ---\nconst x = 1;\n---\n<h1>x</h1>\n";
        let body_start = 4;
        let terminator = find_frontmatter_terminator(source, body_start).unwrap();
        assert_eq!(&source[terminator..terminator + 3], "---");
        assert!(terminator > "---\n// ---\n".len());
    }

    #[test]
    fn find_terminator_skips_triple_dash_inside_block_comment() {
        let source = "---\n/* ---\n */\nconst x = 1;\n---\n<h1>x</h1>\n";
        let body_start = 4;
        let terminator = find_frontmatter_terminator(source, body_start).unwrap();
        assert_eq!(&source[terminator..terminator + 3], "---");
        assert!(terminator > "---\n/* ---\n */\n".len());
    }

    #[test]
    fn find_terminator_returns_none_when_unterminated() {
        let source = "---\nconst x = 1;\n";
        let body_start = 4;
        assert_eq!(find_frontmatter_terminator(source, body_start), None);
    }

    #[test]
    fn find_terminator_handles_empty_frontmatter() {
        let source = "---\n---\n<h1>x</h1>\n";
        let body_start = 4;
        assert_eq!(find_frontmatter_terminator(source, body_start), Some(4));
    }

    #[test]
    fn find_terminator_handles_crlf_line_endings() {
        let source = "---\r\nconst x = 1;\r\n---\r\n<h1>x</h1>\r\n";
        let body_start = "---\r\n".len();
        let terminator = find_frontmatter_terminator(source, body_start).unwrap();
        assert_eq!(&source[terminator..terminator + 3], "---");
        assert_eq!(terminator, "---\r\nconst x = 1;\r\n".len());
    }

    #[test]
    fn find_terminator_rejects_dash_dash_dash_with_trailing_content() {
        let source = "---\nconst x = 1;\n---abc\n---\n<h1>x</h1>\n";
        let body_start = 4;
        let terminator = find_frontmatter_terminator(source, body_start).unwrap();
        assert_eq!(terminator, "---\nconst x = 1;\n---abc\n".len());
    }
}
