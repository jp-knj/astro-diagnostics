//! Source position type shared by parser nodes, facts, and diagnostics.
//!
//! A [`Span`] is a half-open byte range `[start, end)` into the source. The
//! span's source slice is hashed to identify a diagnostic across checkouts.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        debug_assert!(start <= end, "span start must not exceed end");
        Self { start, end }
    }

    pub fn empty(at: usize) -> Self {
        Self { start: at, end: at }
    }

    pub fn len(&self) -> usize {
        self.end - self.start
    }

    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }

    pub fn slice<'a>(&self, source: &'a str) -> &'a str {
        &source[self.start..self.end]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_constructs_half_open_range() {
        let span = Span::new(2, 5);
        assert_eq!(span.start, 2);
        assert_eq!(span.end, 5);
        assert_eq!(span.len(), 3);
        assert!(!span.is_empty());
    }

    #[test]
    fn empty_constructs_zero_length_at_offset() {
        let span = Span::empty(7);
        assert_eq!(span.start, 7);
        assert_eq!(span.end, 7);
        assert!(span.is_empty());
        assert_eq!(span.len(), 0);
    }

    #[test]
    fn slice_returns_source_substring() {
        let source = "<Counter client:load />";
        let span = Span::new(1, 8);
        assert_eq!(span.slice(source), "Counter");
    }

    #[test]
    fn equal_spans_hash_equal() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let a = Span::new(3, 9);
        let b = Span::new(3, 9);
        let mut ha = DefaultHasher::new();
        let mut hb = DefaultHasher::new();
        a.hash(&mut ha);
        b.hash(&mut hb);
        assert_eq!(ha.finish(), hb.finish());
    }
}
