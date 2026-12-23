//! ES import declarations in MDX.

use std::num::NonZeroU32;

use oxc_allocator::Allocator;
use oxc_ast::ast::Statement;
use oxc_parser::Parser;
use oxc_span::SourceType;

use crate::span::Span;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportFact {
    pub(crate) source: Box<str>,
    pub(crate) local_names: Vec<Box<str>>,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

/// Keep offsets into the masked source so multiline imports retain comments,
/// newlines and byte positions without a second statement buffer.
#[derive(Default)]
pub(super) struct ImportCollector {
    pending: Option<(usize, u32)>,
    imports: Vec<ImportFact>,
}

impl ImportCollector {
    pub(super) fn push(&mut self, masked: &str, start: usize, number: u32) {
        let line = &masked[start..];
        if starts_import(line) {
            self.pending = Some((start, number));
        }
        if let Some((offset, first_line)) = self.pending.take_if(|_| has_module_quote(line)) {
            self.parse(&masked[offset..], offset, first_line, number);
        }
    }

    fn parse(&mut self, source: &str, offset: usize, first_line: u32, last_line: u32) {
        let arena = Allocator::default();
        let parsed = Parser::new(&arena, source, SourceType::tsx()).parse();
        if !parsed.errors.is_empty() {
            return;
        }
        for statement in &parsed.program.body {
            let Statement::ImportDeclaration(import) = statement else {
                continue;
            };
            let start = import.span.start as usize;
            let end = import.span.end as usize;
            // Keep whole-line fingerprints unless another statement follows.
            let end = if source[end..].trim().is_empty() {
                source.len()
            } else {
                end
            };
            self.imports.push(ImportFact {
                source: import.source.value.as_str().into(),
                local_names: import
                    .specifiers
                    .iter()
                    .flatten()
                    .map(|spec| spec.local().name.as_str().into())
                    .collect(),
                line: NonZeroU32::new(if start == 0 { first_line } else { last_line }),
                span: Span::new(offset + start, offset + end),
            });
        }
    }

    pub(super) fn finish(self) -> Vec<ImportFact> {
        self.imports
    }
}

fn starts_import(line: &str) -> bool {
    line.strip_prefix("import").is_some_and(|rest| {
        rest.starts_with(char::is_whitespace) || rest.starts_with(['{', '*', '\'', '"'])
    })
}

// An apostrophe in a trailing line comment cannot start the module specifier.
fn has_module_quote(line: &str) -> bool {
    line.split_once(['\'', '"'])
        .is_some_and(|(prefix, _)| !prefix.contains("//"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect(source: &str) -> Vec<ImportFact> {
        crate::astro::masking::scan_markdown(source, source, true).imports
    }

    #[test]
    fn imports_record_line_and_span_for_diagnostics() {
        let source = "import Used from './Used.astro';\n\n<Used />";
        let imports = collect(source);
        assert_eq!(imports[0].line.map(NonZeroU32::get), Some(1));
        assert_eq!(
            imports[0].span.slice(source),
            "import Used from './Used.astro';\n"
        );
    }

    #[test]
    fn adjacent_imports_exclude_the_export_that_uses_them() {
        let source = "import A from './a'; import{B as C}from'./b'; export const items = [A, C];";
        let imports = collect(source);
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[0].span.slice(source), "import A from './a';");
        assert_eq!(imports[1].span.slice(source), "import{B as C}from'./b';");
        assert_eq!(imports[1].local_names, [Box::from("C")]);
    }

    #[test]
    fn multiline_import_and_neighbor_keep_their_own_lines() {
        let source = "# Café\r\nimport {\r\n  Card as Panel, // it's an alias\r\n} from './ui'; import './theme.css';\r\n";
        let imports = collect(source);
        assert_eq!(imports.len(), 2);
        assert_eq!(imports[0].local_names, [Box::from("Panel")]);
        assert_eq!(imports[0].line.unwrap().get(), 2);
        assert_eq!(imports[1].line.unwrap().get(), 4);
        assert_eq!(imports[1].span.slice(source), "import './theme.css';\r\n");
    }
}
