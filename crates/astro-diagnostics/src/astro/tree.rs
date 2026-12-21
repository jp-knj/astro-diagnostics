//! Nested markup for MDX, rendered HTML and syntax recovery. Astro elements
//! are indexed by parent ID in the public file snapshot.

mod node;
mod parser;

pub(crate) use node::{AttrValue, AttributeOrSpread, Element, Node, TagKind};
pub(crate) use parser::parse_template;
