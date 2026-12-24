//! Resolve references in the executable parts of an MDX page.
use std::collections::{BTreeMap, BTreeSet};

use oxc_allocator::Allocator;
use oxc_ast::{
    ast::{JSXAttributeItem, Statement},
    AstKind,
};
use oxc_parser::Parser;
use oxc_semantic::{Semantic, SemanticBuilder};
use oxc_span::{GetSpan, SourceType};
use oxc_syntax::symbol::SymbolId;

use super::{
    imports::ImportFact,
    islands::IslandUse,
    template::{AttrValue, AttributeOrSpread, Markup, TagKind},
    ClientDirective, Facts, LineCursor, MdxCall,
};
use crate::{facts::extract::range, Span};

/// The markup scanner sees braces in import lists and export declarations,
/// too. Those are already part of the module, never separate expressions.
pub(super) fn in_module(offset: usize, imports: &[ImportFact], exports: &[Span]) -> bool {
    imports
        .get(imports.partition_point(|i| i.span.end <= offset))
        .is_some_and(|i| i.span.start <= offset)
        || exports
            .get(exports.partition_point(|s| s.end <= offset))
            .is_some_and(|s| s.start <= offset)
}

pub(super) fn expressions(event: Markup<'_, '_>, span: Span, masked: &str, out: &mut Vec<Span>) {
    match event {
        Markup::Opaque if span.slice(masked).starts_with('{') => out.push(span),
        Markup::Open(tag) => {
            for attr in &tag.attributes {
                match attr {
                    AttributeOrSpread::Attribute(a) => {
                        if let AttrValue::Expression(value) = &a.value {
                            out.push(value.span);
                        }
                    }
                    AttributeOrSpread::Spread(e) | AttributeOrSpread::Shorthand(e) => {
                        out.push(e.span);
                    }
                }
            }
        }
        _ => {}
    }
}

/// Only JSX in page expressions contributes calls. JSX inside an exported
/// function still counts for import usage, but has no page location here.
struct Projection {
    code: String,
    expressions: Vec<(Span, usize)>,
}

impl Projection {
    fn new(page: &Facts, source: &str) -> Self {
        let mut code = String::new();
        for span in page
            .imports
            .iter()
            .map(|i| i.span)
            .chain(page.exports.iter().copied())
        {
            code.push_str(span.slice(source));
            code.push_str("\n;\n");
        }
        // Array elements allow object literals, spreads and comment-only
        // containers. Read original bytes for template literals.
        let mut expressions = Vec::new();
        for span in &page.expressions {
            let raw = span.slice(source);
            let inner = if raw.starts_with('{') && raw.ends_with('}') {
                Span::new(span.start + 1, span.end - 1)
            } else {
                *span
            };
            code.push('[');
            let start = code.len();
            code.push_str(inner.slice(source));
            expressions.push((Span::new(start, code.len()), inner.start));
            code.push_str("\n];\n");
        }
        Self { code, expressions }
    }

    fn original(&self, tag: Span) -> Option<Span> {
        let index = self
            .expressions
            .partition_point(|(expr, _)| expr.end <= tag.start);
        let &(expr, offset) = self.expressions.get(index)?;
        (expr.start <= tag.start && tag.end <= expr.end).then(|| {
            let start = offset + (tag.start - expr.start);
            Span::new(start, start + tag.len())
        })
    }
}

#[derive(Default)]
struct Nested {
    calls: Vec<MdxCall>,
    islands: Vec<IslandUse>,
}

impl Nested {
    fn collect(
        &mut self,
        source: &str,
        module: &Projection,
        semantic: &Semantic<'_>,
        imports: &BTreeMap<SymbolId, Span>,
    ) {
        let mut lines = LineCursor::new(source);
        for node in semantic.nodes().iter() {
            let AstKind::JSXOpeningElement(open) = node.kind() else {
                continue;
            };
            let Some(root) = open.name.get_identifier() else {
                continue;
            };
            let Some(opening) = module.original(range(open.span)) else {
                continue;
            };
            let name = range(open.name.span()).slice(&module.code);
            let attrs = open.attributes.iter().map(|attr| match attr {
                JSXAttributeItem::Attribute(a) => Some(range(a.name.span()).slice(&module.code)),
                JSXAttributeItem::SpreadAttribute(_) => None,
            });
            if TagKind::classify(name) == TagKind::ComponentCandidate {
                self.islands.push(IslandUse {
                    component_name: name.into(),
                    client_directive: attrs
                        .clone()
                        .flatten()
                        .find_map(ClientDirective::from_attribute_name),
                    line: lines.at(opening.start),
                    span: opening,
                });
            }
            // A callback parameter may shadow an import, including a namespace.
            let binding = root
                .reference_id
                .get()
                .and_then(|id| semantic.scoping().get_reference(id).symbol_id())
                .and_then(|id| imports.get(&id));
            if let Some(&binding) = binding {
                self.calls.push(MdxCall::new(name, binding, opening, attrs));
            }
        }
    }
}

impl Facts {
    /// Namespace members must be known before linking. Reuse this scope
    /// analysis for unused imports, even if markup used every binding.
    pub(super) fn collect_mdx_jsx(&mut self, source: &str) {
        if !self
            .expressions
            .iter()
            .any(|span| span.slice(source).contains('<'))
        {
            return;
        }
        let mut nested = Nested::default();
        self.unused_imports = self.resolve_mdx(source, Some(&mut nested)).into();
        if !nested.calls.is_empty() {
            self.mdx_calls.extend(nested.calls);
            self.mdx_calls
                .sort_unstable_by_key(|call| call.opening.start);
        }
        if !nested.islands.is_empty() {
            self.islands.extend(nested.islands);
            self.islands
                .sort_unstable_by_key(|island| island.span.start);
        }
    }

    pub(crate) fn unused_mdx_imports(&self, source: &str) -> BTreeSet<Span> {
        self.resolve_mdx(source, None)
    }

    fn resolve_mdx(&self, source: &str, nested: Option<&mut Nested>) -> BTreeSet<Span> {
        let mut unused: BTreeSet<_> = self
            .imports
            .iter()
            .flat_map(|i| &i.bindings)
            .map(|b| b.span)
            .collect();
        for call in &self.mdx_calls {
            unused.remove(&call.binding);
        }
        if nested.is_none()
            && (unused.is_empty() || (self.exports.is_empty() && self.expressions.is_empty()))
        {
            return unused;
        }

        let module = Projection::new(self, source);
        let arena = Allocator::default();
        let parsed = Parser::new(&arena, &module.code, SourceType::tsx()).parse();
        if !parsed.errors.is_empty() {
            // Incomplete syntax cannot establish that a reference is absent.
            return BTreeSet::new();
        }
        let result = SemanticBuilder::new().build(&parsed.program);
        let scopes = result.semantic.scoping();
        // The projection preserves import and specifier order. Map Oxc's
        // symbol identities back to original spans before dropping the arena.
        let imports = parsed.program.body.iter().filter_map(|stmt| match stmt {
            Statement::ImportDeclaration(import) => Some(import),
            _ => None,
        });
        let mut runtime = BTreeMap::new();
        for (import, original) in imports.zip(&self.imports) {
            for (spec, binding) in import.specifiers.iter().flatten().zip(&original.bindings) {
                let symbol = spec.local().symbol_id.get();
                if symbol.is_none_or(|id| scopes.get_resolved_references(id).next().is_some()) {
                    unused.remove(&binding.span);
                }
                if let Some(id) = symbol.filter(|_| nested.is_some() && !binding.type_only) {
                    runtime.insert(id, binding.span);
                }
            }
        }
        if let Some(nested) = nested {
            nested.collect(source, &module, &result.semantic, &runtime);
        }
        unused
    }
}
