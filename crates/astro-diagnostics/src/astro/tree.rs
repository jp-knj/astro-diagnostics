//! Astro template tree: node types and parser. Spans are absolute within the
//! parsed text; the assembler parses a full-length masked source so they are
//! source-absolute directly.

mod node;
mod parser;

pub(crate) use node::{AttrValue, AttributeOrSpread, Element, Node, TagKind};
pub(crate) use parser::parse_template;
