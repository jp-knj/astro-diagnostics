//! ES import statement extraction from script / frontmatter source.

use std::num::NonZeroU32;

use crate::span::Span;

use super::offset::line_number;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportFact {
    pub(crate) source: Box<str>,
    /// Runtime references outside tag names can hide dynamic call sites.
    pub(crate) escapes: std::collections::BTreeSet<Box<str>>,
    /// Local runtime binding to the original export name. MDX lacks symbol data.
    pub(crate) bindings: Option<std::collections::BTreeMap<Box<str>, Box<str>>>,
    pub(crate) local_names: Vec<Box<str>>,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

pub(super) fn extract_imports(source: &str) -> Vec<ImportFact> {
    let mut imports = Vec::new();
    let mut current_statement = String::new();
    let mut current_statement_start = 0;
    let mut cursor = 0;

    for line in source.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            cursor += line.len();
            continue;
        }

        if current_statement.is_empty() {
            if !trimmed.starts_with("import ") {
                cursor += line.len();
                continue;
            }

            current_statement.push_str(trimmed);
            current_statement_start = cursor + line.find(trimmed).unwrap_or(0);
        } else {
            current_statement.push(' ');
            current_statement.push_str(trimmed);
        }

        if import_statement_complete(&current_statement) {
            let statement_end = cursor + line.len();
            if let Some(mut import_fact) = parse_import_line(&current_statement) {
                import_fact.line = line_number(source, current_statement_start);
                import_fact.span = Span::new(current_statement_start, statement_end);
                imports.push(import_fact);
            }
            current_statement.clear();
        }

        cursor += line.len();
    }

    imports
}

fn import_statement_complete(statement: &str) -> bool {
    let Some(remainder) = statement.trim().strip_prefix("import ") else {
        return false;
    };

    if let Some((bindings, source)) = remainder.rsplit_once(" from ") {
        bindings_are_balanced(bindings) && extract_quoted_string(source).is_some()
    } else {
        extract_quoted_string(remainder).is_some()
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

fn parse_import_line(line: &str) -> Option<ImportFact> {
    if let Some((bindings, remainder)) = line["import ".len()..].rsplit_once(" from ") {
        let source = extract_quoted_string(remainder)?;
        let local_names = parse_import_bindings(bindings);
        return Some(ImportFact {
            escapes: std::collections::BTreeSet::new(),
            bindings: None,
            source: source.into(),
            local_names,
            line: None,
            span: Span::empty(0),
        });
    }

    let source = extract_quoted_string(&line["import ".len()..])?;
    Some(ImportFact {
        escapes: std::collections::BTreeSet::new(),
        bindings: None,
        source: source.into(),
        local_names: Vec::new(),
        line: None,
        span: Span::empty(0),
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
        let imports = extract_imports(source);

        assert_eq!(imports.len(), 1);
        assert_eq!(imports[0].line.map(NonZeroU32::get), Some(1));
        assert_eq!(
            imports[0].span.slice(source),
            "import Used from './Used.astro';\n"
        );
    }
}
