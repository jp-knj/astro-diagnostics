//! Source line lookup for extractors that visit spans in document order.

use std::num::NonZeroU32;

pub(super) struct LineCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
    line: u32,
}

impl<'a> LineCursor<'a> {
    pub(super) fn new(source: &'a str) -> Self {
        Self {
            bytes: source.as_bytes(),
            offset: 0,
            line: 1,
        }
    }

    /// Count each newline at most once, including across nested elements.
    pub(super) fn at(&mut self, offset: usize) -> Option<NonZeroU32> {
        debug_assert!(self.offset <= offset, "expected spans in source order");
        self.line += memchr::memchr_iter(b'\n', &self.bytes[self.offset..offset]).count() as u32;
        self.offset = offset;
        NonZeroU32::new(self.line)
    }
}
