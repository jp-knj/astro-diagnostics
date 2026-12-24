//! ES import declarations in MDX.

use std::num::NonZeroU32;

use oxc_allocator::Allocator;
use oxc_ast::ast::Statement;
use oxc_parser::Parser;
use oxc_span::{GetSpan, SourceType};

use crate::{
    facts::{extract::import_binding, ImportBinding},
    Span,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportFact {
    pub(crate) source: Box<str>,
    pub(crate) bindings: Vec<ImportBinding>,
    /// Qualified tags such as UI.Button for the declaration's namespace import.
    namespace_members: Vec<(Span, Box<str>)>,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

impl ImportFact {
    // Static namespace accesses participate in import equality. Changing
    // <UI.A /> to <UI.B /> must relink even if the declaration didn't move.
    pub(super) fn collect_members(&mut self, calls: &[super::MdxCall]) {
        let Some(ns) = self
            .bindings
            .iter()
            .find(|b| !b.type_only && b.exported == "*")
        else {
            return;
        };
        self.namespace_members = calls
            .iter()
            .filter(|call| call.binding == ns.span && call.name.contains('.'))
            .map(|call| (ns.span, call.name.clone()))
            .collect();
        self.namespace_members.sort_unstable();
        self.namespace_members.dedup();
    }
}

/// Runtime names in stable order, shared by the linker and its consumers.
pub(crate) struct RuntimeImport<'a> {
    pub(crate) source: &'a str,
    pub(crate) binding: Span,
    pub(crate) local: &'a str,
    pub(crate) exported: &'a str,
}

pub(crate) fn runtime_imports(imports: &[ImportFact]) -> impl Iterator<Item = RuntimeImport<'_>> {
    imports.iter().flat_map(|import| {
        let source = import.source.as_ref();
        let direct = import
            .bindings
            .iter()
            .filter(|b| !b.type_only && b.exported != "*")
            .map(move |b| RuntimeImport {
                source,
                binding: b.span,
                local: &b.name,
                exported: &b.exported,
            });
        let members = import
            .namespace_members
            .iter()
            .filter_map(move |(binding, local)| {
                let (_, exported) = local.split_once('.')?;
                Some(RuntimeImport {
                    source,
                    binding: *binding,
                    local,
                    exported,
                })
            });
        direct.chain(members)
    })
}

/// Keep offsets into the masked source so multiline imports retain comments,
/// newlines and byte positions without a second statement buffer.
#[derive(Default)]
pub(super) struct ModuleCollector {
    pending: Option<(usize, u32)>,
    imports: Vec<ImportFact>,
    exports: Vec<Span>,
}

impl ModuleCollector {
    pub(super) fn push(&mut self, masked: &str, source: &str, start: usize, number: u32) {
        let line = &masked[start..];
        if self.exports.last().is_some_and(|span| start < span.end) {
            return;
        }
        if line.strip_prefix("export").is_some_and(|rest| {
            rest.starts_with(char::is_whitespace) || rest.starts_with(['{', '*'])
        }) {
            self.pending = None;
            if self.parse(&source[start..masked.len()], start, number, number) {
                return;
            }
            let end = {
                // A multiline ESM block runs to the next blank line. Avoid
                // reparsing a growing prefix on every line of a function.
                source[start..]
                    .split_inclusive('\n')
                    .take_while(|line| !line.trim().is_empty() && !starts_import(line.trim_start()))
                    .map(str::len)
                    .sum::<usize>()
                    + start
            };
            self.exports.push(Span::new(start, end));
            return;
        }
        if starts_import(line) {
            self.pending = Some((start, number));
        }
        if let Some((offset, first_line)) = self.pending.take_if(|_| has_module_quote(line)) {
            self.parse(&source[offset..masked.len()], offset, first_line, number);
        }
    }

    fn parse(&mut self, source: &str, offset: usize, first_line: u32, last_line: u32) -> bool {
        let arena = Allocator::default();
        let parsed = Parser::new(&arena, source, SourceType::tsx()).parse();
        if !parsed.errors.is_empty() {
            return false;
        }
        for statement in &parsed.program.body {
            let Statement::ImportDeclaration(import) = statement else {
                let span = statement.span();
                self.exports.push(Span::new(
                    offset + span.start as usize,
                    offset + span.end as usize,
                ));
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
                namespace_members: Vec::new(),
                bindings: import
                    .specifiers
                    .iter()
                    .flatten()
                    .map(|spec| import_binding(spec, import.import_kind.is_type(), offset, false))
                    .collect(),
                line: NonZeroU32::new(if start == 0 { first_line } else { last_line }),
                span: Span::new(offset + start, offset + end),
            });
        }
        true
    }

    pub(super) fn finish(self) -> (Vec<ImportFact>, Vec<Span>) {
        (self.imports, self.exports)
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
        let alias = &imports[1].bindings[0];
        assert_eq!(alias.name, "C");
        assert_eq!(alias.exported, "B");
        assert_eq!(alias.span.slice(source), "C");
    }

    #[test]
    fn multiline_import_and_neighbor_keep_their_own_lines() {
        let source = "# Café\r\nimport {\r\n  Card as Panel, // it's an alias\r\n} from './ui'; import './theme.css';\r\n";
        let imports = collect(source);
        assert_eq!(imports.len(), 2);
        let alias = &imports[0].bindings[0];
        assert_eq!(alias.name, "Panel");
        assert_eq!(alias.exported, "Card");
        assert_eq!(alias.span.slice(source), "Panel");
        assert_eq!(imports[0].line.unwrap().get(), 2);
        assert_eq!(imports[1].line.unwrap().get(), 4);
        assert_eq!(imports[1].span.slice(source), "import './theme.css';\r\n");
    }
}
