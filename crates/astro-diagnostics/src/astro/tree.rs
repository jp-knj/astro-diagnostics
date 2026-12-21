//! Shared markup facts. Astro supplies a flat list of elements, while MDX,
//! rendered HTML and recovery use a nested tree. All spans are source-absolute.

mod node;
mod parser;

pub(crate) use node::{AttrValue, AttributeOrSpread, Element, Node, TagKind};
pub(super) use node::{Attribute, ExpressionSlot};
pub(crate) use parser::parse_template;
