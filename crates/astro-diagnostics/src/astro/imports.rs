//! ES import statement extraction from script / frontmatter source.

use std::num::NonZeroU32;

use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportFact {
    pub(crate) source: Box<str>,
    pub(crate) local_names: Vec<Box<str>>,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

/// Receives non-empty, left-trimmed lines in source order. An unfinished
/// statement keeps its original location across blank lines and code fences.
#[derive(Default)]
pub(super) struct ImportCollector {
    statement: String,
    start: usize,
    line: u32,
}

impl ImportCollector {
    pub(super) fn push(&mut self, line: &str, start: usize, number: u32) -> Option<ImportFact> {
        if self.statement.is_empty() && !line.starts_with("import ") {
            return None;
        }
        let trimmed = line.trim_end();
        let end = start + line.len();
        if self.statement.is_empty() {
            let rest = trimmed.strip_prefix("import ")?;
            // A complete one-line import needs no statement buffer.
            if let Some(fact) = parse_import(rest, start, end, number) {
                return Some(fact);
            }
            self.start = start;
            self.line = number;
            self.statement.push_str(rest);
            return None;
        }
        self.statement.push(' ');
        self.statement.push_str(trimmed);
        let fact = parse_import(&self.statement, self.start, end, self.line)?;
        self.statement.clear();
        Some(fact)
    }
}

fn bindings_are_balanced(bindings: &str) -> bool {
    let mut depth = 0_u32;

    for ch in bindings.chars() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }

    depth == 0
}

fn parse_import(rest: &str, start: usize, end: usize, number: u32) -> Option<ImportFact> {
    let (bindings, source) = rest.rsplit_once(" from ").unwrap_or(("", rest));
    if !bindings_are_balanced(bindings) {
        return None;
    }
    Some(ImportFact {
        source: extract_quoted_string(source)?.into(),
        local_names: parse_import_bindings(bindings),
        line: NonZeroU32::new(number),
        span: Span::new(start, end),
    })
}

fn extract_quoted_string(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    let start = bytes
        .iter()
        .position(|byte| *byte == b'"' || *byte == b'\'')?;
    let quote = bytes[start];
    let remainder = &input[start + 1..];
    let end = remainder
        .as_bytes()
        .iter()
        .position(|byte| *byte == quote)?;
    Some(&remainder[..end])
}

fn parse_import_bindings(bindings: &str) -> Vec<Box<str>> {
    let mut local_names = Vec::new();
    let trimmed = bindings
        .trim()
        .strip_prefix("type ")
        .map_or_else(|| bindings.trim(), str::trim);

    if trimmed.is_empty() {
        return local_names;
    }

    for segment in split_top_level_commas(trimmed) {
        let segment = segment.trim();
        if segment.is_empty() {
            continue;
        }

        if segment.starts_with('{') && segment.ends_with('}') {
            let inner = &segment[1..segment.len() - 1];
            for entry in inner.split(',') {
                let entry = entry.trim();
                if entry.is_empty() {
                    continue;
                }

                local_names.push(parse_binding_name(entry).into());
            }
            continue;
        }

        local_names.push(parse_binding_name(segment).into());
    }

    local_names
}

fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut segments = Vec::new();
    let mut start = 0;
    let mut depth = 0_u32;

    for (index, ch) in input.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                segments.push(&input[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }

    segments.push(&input[start..]);
    segments
}

fn parse_binding_name(binding: &str) -> &str {
    let binding = binding.trim().trim_start_matches("type ").trim();

    if let Some(alias) = binding.strip_prefix("* as ") {
        return alias.trim();
    }

    if let Some((_, alias)) = binding.rsplit_once(" as ") {
        return alias.trim();
    }

    binding
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_record_line_and_span_for_diagnostics() {
        let source = "import Used from './Used.astro';\n\n<Used />";
        let mut collector = ImportCollector::default();
        let import = collector
            .push(source.split_inclusive('\n').next().unwrap(), 0, 1)
            .unwrap();
        assert_eq!(import.line.map(NonZeroU32::get), Some(1));
        assert_eq!(
            import.span.slice(source),
            "import Used from './Used.astro';\n"
        );
    }
}
