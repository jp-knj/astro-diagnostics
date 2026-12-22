//! Iterative markup scanner for MDX, rendered HTML and syntax recovery.

mod parser;
mod tag;

pub(super) use parser::scan_template;
pub(super) use tag::{AttrValue, AttributeOrSpread, Element, TagKind};
