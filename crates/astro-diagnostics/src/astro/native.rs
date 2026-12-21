//! Lower Astro syntax while the per-file arena and symbol table are alive.
use super::{props, suppress, FactKind, Needs, ParseWarning};
use oxc_allocator::Allocator;
use oxc_ast::ast::{
    AstroComment, AstroScript, ImportDeclarationSpecifier, JSXAttributeItem, JSXAttributeValue,
    JSXElement, JSXExpression, Statement,
};
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder, SemanticBuilderAstroExt};
use oxc_span::{GetSpan, SourceType};
use std::collections::{BTreeMap, BTreeSet};

use super::{
    imports::ImportFact,
    offset::line_number,
    tree::{AttrValue, Attribute, AttributeOrSpread, Element, ExpressionSlot, Node, TagKind},
};
use crate::span::Span;

pub(super) struct Module {
    pub imports: Vec<ImportFact>,
    pub unused: BTreeSet<Box<str>>,
    pub props: props::PropDeclarations,
    pub suppressions: Vec<suppress::Suppression>,
    pub elements: Vec<Node>,
}

fn range(span: oxc_span::Span) -> Span {
    Span::new(span.start as usize, span.end as usize)
}

pub(super) fn parse(source: &str, needs: &Needs) -> Result<Module, ParseWarning> {
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, source, SourceType::astro()).parse_astro();
    if parsed.panicked || !parsed.errors.is_empty() {
        let offset = parsed
            .errors
            .first()
            .and_then(|e| e.labels.as_ref()?.first())
            .map_or(0, |label| label.offset().min(source.len()));
        return Err(ParseWarning::AstroSyntax {
            line: line_number(source, offset),
        });
    }
    let front = parsed.root.frontmatter.as_ref();
    let empty = oxc_allocator::Vec::new_in(&arena);
    let comments = front.map_or(&empty, |f| &f.program.comments);
    let result = (front.is_some() && needs.contains(&FactKind::Imports))
        .then(|| SemanticBuilder::new().build_astro(&parsed.root, source, comments));
    let scopes = result.as_ref().map(|s| s.semantic.scoping());
    let mut imports = Vec::new();
    let mut unused = BTreeSet::<Box<str>>::new();
    if let Some(result) = &result {
        for statement in front.into_iter().flat_map(|f| &f.program.body) {
            let Statement::ImportDeclaration(import) = statement else {
                continue;
            };
            imports.push(import_fact(
                import,
                source,
                &result.semantic,
                needs,
                &mut unused,
            ));
        }
    }
    let mut template = Template {
        collect_elements: needs.iter().any(|k| {
            matches!(
                k,
                FactKind::Props
                    | FactKind::Islands
                    | FactKind::Images
                    | FactKind::Links
                    | FactKind::Headings
            )
        }),
        source,
        scopes,
        elements: Vec::new(),
        suppressions: Vec::new(),
    };
    template.visit_jsx_children(&parsed.root.body);
    // Non-ASCII tag names can be parsed as intrinsic JSX identifiers.
    // Preserve these uses even when Oxc did not emit an identifier reference.
    unused.retain(|name| name.is_ascii() || !source.contains(&format!("<{name}")));
    Ok(Module {
        imports,
        unused,
        props: front
            .filter(|_| needs.contains(&FactKind::Props))
            .map(|f| props::from_program(&f.program, source))
            .unwrap_or_default(),
        suppressions: template.suppressions,
        elements: template.elements,
    })
}

fn import_fact(
    import: &oxc_ast::ast::ImportDeclaration<'_>,
    source: &str,
    semantic: &oxc_semantic::Semantic<'_>,
    needs: &Needs,
    unused: &mut BTreeSet<Box<str>>,
) -> ImportFact {
    let scopes = semantic.scoping();
    let mut escapes = BTreeSet::new();
    let mut bindings = BTreeMap::new();
    let mut local_names = Vec::new();
    for specifier in import.specifiers.iter().flatten() {
        let local = specifier.local();
        let name = local.name.as_str();
        if needs.contains(&FactKind::References)
            && local
                .symbol_id
                .get()
                .is_some_and(|id| scopes.symbol_is_unused(id))
        {
            unused.insert(name.into());
        }
        if needs.contains(&FactKind::Props)
            && local.symbol_id.get().is_some_and(|id| {
                scopes.get_resolved_references(id).any(|reference| {
                    reference.is_value()
                        && !matches!(
                            semantic.nodes().parent_kind(reference.node_id()),
                            oxc_ast::AstKind::JSXOpeningElement(_)
                                | oxc_ast::AstKind::JSXClosingElement(_)
                        )
                })
            })
        {
            escapes.insert(name.into());
        }
        if !import.import_kind.is_type() {
            let exported = match specifier {
                ImportDeclarationSpecifier::ImportSpecifier(s) if s.import_kind.is_type() => None,
                ImportDeclarationSpecifier::ImportSpecifier(s) => Some(s.imported.name()),
                ImportDeclarationSpecifier::ImportDefaultSpecifier(_) => Some("default".into()),
                ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => Some("*".into()),
            };
            if let Some(exported) = exported {
                bindings.insert(name.into(), Box::from(exported.as_str()));
            }
        }
        local_names.push(name.into());
    }
    let span = range(import.span);
    ImportFact {
        source: import.source.value.as_str().into(),
        local_names,
        escapes,
        bindings: Some(bindings),
        line: line_number(source, span.start),
        span,
    }
}

struct Template<'a> {
    source: &'a str,
    scopes: Option<&'a Scoping>,
    collect_elements: bool,
    suppressions: Vec<suppress::Suppression>,
    elements: Vec<Node>,
}

impl<'a> Visit<'a> for Template<'_> {
    fn visit_astro_comment(&mut self, node: &AstroComment<'a>) {
        self.suppressions.extend(suppress::comment(
            &node.value,
            self.source,
            node.span.start as usize,
        ));
    }

    fn visit_astro_script(&mut self, _: &AstroScript<'a>) {}

    fn visit_jsx_element(&mut self, node: &JSXElement<'a>) {
        if !self.collect_elements {
            walk::walk_jsx_element(self, node);
            return;
        }
        let open = &node.opening_element;
        let name_span = range(open.name.span());
        let name = name_span.slice(self.source);
        // Keep directives and links on local components. Only checks that
        // consult the import binding should disregard these usages.
        let shadowed = self.scopes.is_some_and(|scopes| {
            open.name.get_identifier().is_some_and(|id| {
                id.reference_id.get().is_some_and(|reference| {
                    scopes.get_root_binding(id.name) != scopes.get_reference(reference).symbol_id()
                })
            })
        });
        let attributes = open
            .attributes
            .iter()
            .map(|item| attribute(item, self.source))
            .collect();
        self.elements.push(Node::Element(Element {
            name: name.into(),
            kind: TagKind::classify(name),
            shadowed,
            attributes,
            name_span,
            span: range(node.span),
            open_tag_span: range(open.span),
            self_closing: node.closing_element.is_none(),
            children: Vec::new(),
        }));
        // Oxc visits JSX in expressions, including callbacks and conditionals.
        // Keep each opening tag once in source order, with no retained AST.
        walk::walk_jsx_element(self, node);
    }
}

fn attribute(item: &JSXAttributeItem<'_>, source: &str) -> AttributeOrSpread {
    let span = range(item.span());
    let text = span.slice(source);
    let slot = || ExpressionSlot {
        raw: text.trim_matches(['{', '}']).trim().into(),
        span,
    };
    let JSXAttributeItem::Attribute(attr) = item else {
        return AttributeOrSpread::Spread(slot());
    };
    if text.starts_with('{') {
        return AttributeOrSpread::Shorthand(slot());
    }
    let name_span = range(attr.name.span());
    let value = match &attr.value {
        None => AttrValue::None,
        Some(JSXAttributeValue::StringLiteral(lit)) => AttrValue::StringLit {
            content: lit.value.as_str().into(),
            span: range(lit.span),
        },
        Some(value) => {
            let span = range(value.span());
            let literal = match value {
                JSXAttributeValue::ExpressionContainer(expr) => match &expr.expression {
                    JSXExpression::StringLiteral(lit) => Some(lit.value.as_str()),
                    JSXExpression::TemplateLiteral(lit) => lit.single_quasi().map(|s| s.as_str()),
                    _ => None,
                },
                _ => None,
            };
            match literal {
                Some(content) => AttrValue::StringLit {
                    content: content.into(),
                    span,
                },
                None => AttrValue::Expression(ExpressionSlot {
                    raw: span.slice(source).into(),
                    span,
                }),
            }
        }
    };
    AttributeOrSpread::Attribute(Attribute {
        name: name_span.slice(source).into(),
        name_span,
        span,
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_literals_and_directive_expressions_share_the_frontmatter_scope() {
        let source = r"---
import { color, count, raw } from './props';
---
<div class=`text-${color}`></div>
<script define:vars={{count}}>console.log(count)</script>
<code is:raw>{raw}</code>";
        assert_eq!(
            parse(source, &super::super::all_needs()).unwrap().unused,
            ["raw".into()].into()
        );
    }

    #[test]
    fn import_spans_exclude_neighboring_code_and_template() {
        let source =
            "---\r\n// Café\r\nimport A from './A'; import B from './B' // note\r\n---\r\n";
        let result = parse(source, &super::super::all_needs()).unwrap();
        assert_eq!(result.imports.len(), 2);
        assert_eq!(result.imports[0].span.slice(source), "import A from './A';");
        assert_eq!(result.imports[1].span.slice(source), "import B from './B'");
    }

    #[test]
    fn nested_jsx_keeps_coordinates_and_respects_parameter_scope() {
        let source = "---\nimport Row from './Row.astro'\n---\n{xs.map(x => <Row title={x} />)}{xs.map(Row => <Row />)}";
        let module = parse(source, &super::super::all_needs()).unwrap();
        assert!(module.unused.is_empty());
        assert_eq!(module.elements.len(), 2);
        assert!(matches!(&module.elements[1], Node::Element(e) if e.shadowed));
        let Node::Element(row) = &module.elements[0] else {
            panic!()
        };
        assert!(!row.shadowed);
        assert_eq!(row.open_tag_span.slice(source), "<Row title={x} />");
    }
}
