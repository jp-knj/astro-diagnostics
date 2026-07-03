//! Source-offset → line-number helper shared by the fact extractors.

use std::num::NonZeroU32;

pub(super) fn line_number(source: &str, offset: usize) -> Option<NonZeroU32> {
    let line = source[..offset]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count() as u32
        + 1;
    NonZeroU32::new(line)
}
