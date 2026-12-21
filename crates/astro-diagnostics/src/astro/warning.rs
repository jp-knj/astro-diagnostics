//! Parser recovery / lint warnings.

use std::fmt;

/// Parser recovery warning; `Display` renders the human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ParseWarning {
    AstroSyntax { line: Option<std::num::NonZeroU32> },
    UnterminatedFrontmatter,
    UnterminatedAstroFrontmatter,
    InvalidFrontmatterEntry { line: u32, content: Box<str> },
    UnclosedElement { name: Box<str> },
    UnclosedRawTextElement { name: Box<str> },
    StrayCloseTag { name: Box<str> },
    UnreadableSource { message: Box<str> },
}

impl fmt::Display for ParseWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AstroSyntax { .. } => {
                f.write_str("Could not parse Astro syntax. Recovered available markup.")
            }
            Self::UnterminatedFrontmatter => f.write_str("Unterminated frontmatter block."),
            Self::UnterminatedAstroFrontmatter => {
                f.write_str("Unterminated Astro frontmatter block.")
            }
            Self::InvalidFrontmatterEntry { line, content } => {
                write!(f, "Invalid frontmatter entry on line {line}: `{content}`.")
            }
            Self::UnclosedElement { name } => {
                write!(f, "Unclosed `<{name}>` element reached end of file.")
            }
            Self::UnclosedRawTextElement { name } => {
                write!(
                    f,
                    "Unclosed `<{name}>` raw-text element reached end of file."
                )
            }
            Self::StrayCloseTag { name } => {
                write!(f, "Stray closing tag `</{name}>`; dropped.")
            }
            Self::UnreadableSource { message } => {
                write!(
                    f,
                    "File could not be read as UTF-8 text ({message}); skipped."
                )
            }
        }
    }
}
