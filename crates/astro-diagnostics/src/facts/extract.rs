//! Lower Oxc while the per-file arena and semantic scopes are alive.
use super::{evaluate::Expr, *};
use super::{Declaration, Export, Import, Span};
use oxc_allocator::Allocator;
use oxc_ast::{
    ast::{self, *},
    AstKind,
};
use oxc_ast_visit::{walk, Visit};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, Semantic, SemanticBuilder, SemanticBuilderAstroExt};
use oxc_span::{GetSpan, SourceType};

pub(crate) fn range(span: oxc_span::Span) -> Span {
    Span::new(span.start as usize, span.end as usize)
}

pub(crate) fn empty(path: &Path, source: &str) -> FileFacts {
    FileFacts {
        path: path.into(),
        module: ModuleFacts::default(),
        astro: None,
        component: ComponentFacts::default(),
        elements: vec![],
        issues: vec![],
        len: source.len(),
        lines: std::iter::once(0)
            .chain(source.match_indices('\n').map(|(i, _)| i + 1))
            .collect(),
        recipes: BTreeMap::new(),
        values: BTreeMap::new(),
    }
}

pub(crate) fn file(
    path: &Path,
    source: &str,
    timer: &mut crate::profile::FileClock<'_>,
) -> Result<FileFacts, Error> {
    let mut file = empty(path, source);
    let arena = Allocator::default();
    let ext = path.extension().and_then(|s| s.to_str());
    let unsupported = || Error::Parse {
        path: path.into(),
        message: "Unsupported source extension".into(),
    };
    // Oxc error labels are byte ranges, including zero-width EOF markers.
    macro_rules! issues {
        ($parsed:ident) => {
            for error in &$parsed.errors {
                let span = error.labels.as_ref().and_then(|ls| ls.first()).map_or(
                    Span::empty(0),
                    |label| {
                        let start = source.floor_char_boundary(label.offset().min(source.len()));
                        Span::new(
                            start,
                            source.ceil_char_boundary(
                                label.offset().saturating_add(label.len()).min(source.len()),
                            ),
                        )
                    },
                );
                file.issues.push(ParseIssue {
                    span,
                    message: error.to_string(),
                });
            }
            if $parsed.panicked && file.issues.is_empty() {
                file.issues.push(ParseIssue {
                    span: Span::empty(0),
                    message: "Parser stopped".into(),
                });
            }
        };
    }
    match ext {
        Some("astro") => {
            let parsed = timer.time(
                |t| &mut t.parse_ns,
                || Parser::new(&arena, source, SourceType::astro()).parse_astro(),
            );
            issues!(parsed);
            let astro = file.astro.insert(AstroFacts::default());
            let Some(front) = parsed.root.frontmatter.as_ref() else {
                return Ok(file);
            };
            if !front.span.is_empty() {
                astro.frontmatter = Some(range(front.span));
            }
            if parsed.panicked {
                return Ok(file);
            }
            let built = timer.time(
                |t| &mut t.semantic_ns,
                || {
                    SemanticBuilder::new().build_astro(
                        &parsed.root,
                        source,
                        &front.program.comments,
                    )
                },
            );
            let props = crate::astro::props::from_program(&front.program);
            file.component.props = props.props;
            file.component.incomplete_props = props.bail;
            lower_program(&mut file, &front.program, &built.semantic);
            let mut template = Template::new(source, &mut file, built.semantic.scoping());
            template.visit_jsx_children(&parsed.root.body);
        }
        Some("js" | "ts" | "mjs" | "jsx" | "tsx") => {
            let kind = SourceType::from_path(path).map_err(|_| unsupported())?;
            let parsed = timer.time(
                |t| &mut t.parse_ns,
                || Parser::new(&arena, source, kind).parse(),
            );
            issues!(parsed);
            if parsed.panicked {
                return Ok(file);
            }
            let built = timer.time(
                |t| &mut t.semantic_ns,
                || SemanticBuilder::new().build(&parsed.program),
            );
            lower_program(&mut file, &parsed.program, &built.semantic);
            if interaction::is_jsx_component_source(&path.to_string_lossy()) {
                if file.issues.is_empty() {
                    file.component.interactions =
                        interaction::interactions(&parsed.program, &built.semantic);
                }
                Template::new(source, &mut file, built.semantic.scoping())
                    .visit_program(&parsed.program);
            }
        }
        _ => return Err(unsupported()),
    }
    Ok(file)
}

fn binding(id: &IdentifierReference<'_>, scopes: &Scoping) -> Option<Span> {
    let symbol = scopes.get_reference(id.reference_id.get()?).symbol_id()?;
    Some(range(scopes.symbol_span(symbol)))
}

/// Lower an import in a whole module or in an MDX fragment at a byte offset.
pub(crate) fn import_binding(
    spec: &ImportDeclarationSpecifier<'_>,
    type_only: bool,
    offset: usize,
    escapes: bool,
) -> ImportBinding {
    let local = spec.local();
    let (exported, specifier_type) = match spec {
        ImportDeclarationSpecifier::ImportSpecifier(s) => {
            (s.imported.name().to_string(), s.import_kind.is_type())
        }
        ImportDeclarationSpecifier::ImportDefaultSpecifier(_) => ("default".into(), false),
        ImportDeclarationSpecifier::ImportNamespaceSpecifier(_) => ("*".into(), false),
    };
    let span = range(local.span);
    ImportBinding {
        name: local.name.to_string(),
        exported,
        span: Span::new(offset + span.start, offset + span.end),
        type_only: type_only || specifier_type,
        escapes,
    }
}

fn lower_program(file: &mut FileFacts, program: &Program<'_>, semantic: &Semantic<'_>) {
    let module = &mut file.module;
    let scopes = semantic.scoping();
    symbols(module, semantic, &mut file.recipes);
    for stmt in &program.body {
        match stmt {
            Statement::ImportDeclaration(import) => {
                let mut bindings = vec![];
                for spec in import.specifiers.iter().flatten() {
                    let local = spec.local();
                    let escapes = local.symbol_id.get().is_some_and(|id| {
                        scopes.get_resolved_references(id).any(|r| {
                            r.is_value()
                                && !matches!(
                                    semantic.nodes().parent_kind(r.node_id()),
                                    AstKind::JSXOpeningElement(_)
                                        | AstKind::JSXClosingElement(_)
                                        | AstKind::JSXMemberExpression(_)
                                        | AstKind::ExportDefaultDeclaration(_)
                                        | AstKind::ExportSpecifier(_)
                                )
                        })
                    });
                    bindings.push(import_binding(
                        spec,
                        import.import_kind.is_type(),
                        0,
                        escapes,
                    ));
                }
                module.imports.push(Import {
                    source: import.source.value.to_string(),
                    span: range(import.span),
                    bindings,
                });
            }
            Statement::ExportNamedDeclaration(e) => {
                for spec in &e.specifiers {
                    module.exports.push(Export {
                        name: spec.exported.name().to_string(),
                        local: spec.local.name().to_string(),
                        source: e.source.as_ref().map(|s| s.value.to_string()),
                        span: range(spec.span),
                        type_only: e.export_kind.is_type() || spec.export_kind.is_type(),
                    });
                }
                if let Some(decl) = &e.declaration {
                    declaration(decl, module);
                }
            }
            Statement::ExportAllDeclaration(e) => module.exports.push(Export {
                name: e
                    .exported
                    .as_ref()
                    .map_or_else(|| "*".into(), |s| s.name().to_string()),
                local: "*".into(),
                source: Some(e.source.value.to_string()),
                span: range(e.span),
                type_only: e.export_kind.is_type(),
            }),
            Statement::ExportDefaultDeclaration(e) => {
                let name = match &e.declaration {
                    ExportDefaultDeclarationKind::Identifier(id) => Some(id.name.as_str()),
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        f.id.as_ref().map(|id| id.name.as_str())
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                        c.id.as_ref().map(|id| id.name.as_str())
                    }
                    _ => None,
                };
                if let Some(value) = e.declaration.as_expression() {
                    file.recipes
                        .insert(range(e.span), Expr::lower(value, scopes));
                }
                module.exports.push(Export {
                    name: "default".into(),
                    local: name.unwrap_or("default").into(),
                    source: None,
                    span: range(e.span),
                    type_only: false,
                });
            }
            _ => {}
        }
    }
}

fn symbols(module: &mut ModuleFacts, semantic: &Semantic<'_>, recipes: &mut BTreeMap<Span, Expr>) {
    let scopes = semantic.scoping();
    for id in scopes.symbol_ids() {
        let name = scopes.symbol_name(id);
        module.declarations.push(Declaration {
            name: name.into(),
            span: range(scopes.symbol_span(id)),
            root: scopes.symbol_scope_id(id) == scopes.root_scope_id(),
            initializer: match semantic.nodes().kind(scopes.symbol_declaration(id)) {
                AstKind::VariableDeclarator(d) => d.init.as_ref().map(|e| range(e.span())),
                _ => None,
            },
        });
    }
    for node in semantic.nodes().iter() {
        if let AstKind::VariableDeclaration(vars) = node.kind() {
            if vars.kind == VariableDeclarationKind::Const {
                for var in &vars.declarations {
                    if let (BindingPattern::BindingIdentifier(id), Some(init)) =
                        (&var.id, &var.init)
                    {
                        recipes.insert(range(id.span), Expr::lower(init, scopes));
                    }
                }
            }
        }
        if let AstKind::IdentifierReference(id) = node.kind() {
            let Some(rid) = id.reference_id.get() else {
                continue;
            };
            let reference = scopes.get_reference(rid);
            let parent = semantic.nodes().parent_kind(node.id());
            // Passing an object by reference or storing an alias can invalidate its shape.
            let escapes_object = match parent {
                AstKind::JSXSpreadAttribute(_)
                | AstKind::SpreadElement(_)
                | AstKind::ExportDefaultDeclaration(_)
                | AstKind::ExportSpecifier(_)
                | AstKind::JSXOpeningElement(_)
                | AstKind::JSXClosingElement(_) => false,
                AstKind::StaticMemberExpression(_) | AstKind::ComputedMemberExpression(_) => {
                    semantic.nodes().ancestor_kinds(node.id()).any(|kind| {
                        matches!(
                            kind,
                            AstKind::AssignmentExpression(_)
                                | AstKind::UpdateExpression(_)
                                | AstKind::CallExpression(_)
                                | AstKind::UnaryExpression(_)
                        )
                    })
                }
                _ => true,
            };
            module.references.push(Reference {
                name: id.name.to_string(),
                span: range(id.span),
                binding: binding(id, scopes),
                type_only: !reference.is_value(),
                escapes_object,
            });
        }
    }
}
fn declaration(decl: &ast::Declaration<'_>, module: &mut ModuleFacts) {
    let mut register = |id: &BindingIdentifier<'_>, type_only| {
        module.exports.push(Export {
            name: id.name.to_string(),
            local: id.name.to_string(),
            source: None,
            span: range(id.span),
            type_only,
        });
    };
    match decl {
        ast::Declaration::VariableDeclaration(vars) => {
            for var in &vars.declarations {
                for id in var.id.get_binding_identifiers() {
                    register(id, false);
                }
            }
        }
        ast::Declaration::FunctionDeclaration(f) => {
            if let Some(id) = &f.id {
                register(id, false);
            }
        }
        ast::Declaration::ClassDeclaration(c) => {
            if let Some(id) = &c.id {
                register(id, false);
            }
        }
        ast::Declaration::TSInterfaceDeclaration(t) => register(&t.id, true),
        ast::Declaration::TSTypeAliasDeclaration(t) => register(&t.id, true),
        _ => {}
    }
}

struct Template<'s> {
    source: &'s str,
    file: &'s mut FileFacts,
    scopes: &'s Scoping,
    parent: Option<usize>,
    expressions: Vec<Span>,
}
impl<'s> Template<'s> {
    fn new(source: &'s str, file: &'s mut FileFacts, scopes: &'s Scoping) -> Self {
        Self {
            source,
            file,
            scopes,
            parent: None,
            expressions: vec![],
        }
    }
    fn attribute(&mut self, item: &JSXAttributeItem<'_>) -> AttributeFact {
        let span = range(item.span());
        let (name, kind, value_span, expr) = match item {
            JSXAttributeItem::SpreadAttribute(a) => (
                None,
                AttributeKind::Spread,
                Some(range(a.argument.span())),
                Expr::lower(&a.argument, self.scopes),
            ),
            JSXAttributeItem::Attribute(a) => {
                let name = range(a.name.span()).slice(self.source);
                let kind = if span.slice(self.source).starts_with('{') {
                    AttributeKind::Shorthand
                } else if self.file.astro.is_some()
                    && matches!(
                        name.split_once(':'),
                        Some((
                            "client" | "server" | "set" | "class" | "define" | "is" | "transition",
                            _
                        ))
                    )
                {
                    AttributeKind::Directive
                } else {
                    AttributeKind::Named
                };
                let value = match &a.value {
                    None => Expr::Value(StaticValue::Boolean(true)),
                    Some(JSXAttributeValue::StringLiteral(v)) => {
                        Expr::Value(StaticValue::String(v.value.to_string()))
                    }
                    Some(JSXAttributeValue::ExpressionContainer(c)) => c
                        .expression
                        .as_expression()
                        .map_or_else(Expr::dynamic, |e| Expr::lower(e, self.scopes)),
                    _ => Expr::dynamic(),
                };
                (
                    Some(name.trim_matches(['{', '}']).trim().to_owned()),
                    kind,
                    a.value.as_ref().map(|v| range(v.span())),
                    value,
                )
            }
        };
        self.file.recipes.insert(span, expr);
        AttributeFact {
            kind,
            name,
            span,
            value_span,
        }
    }
}

impl<'a> Visit<'a> for Template<'_> {
    // The Astro lexer can emit a non-ASCII opening name as JSX text. Only
    // recover exact self-closing uses of known imports in template text.
    fn visit_jsx_text(&mut self, node: &JSXText<'a>) {
        if self.file.astro.is_none()
            || self.parent.is_some_and(|id| {
                let parent = &self.file.elements[id];
                matches!(parent.name.as_str(), "script" | "style")
                    || parent
                        .directives()
                        .any(|a| a.name.as_deref() == Some("is:raw"))
            })
        {
            return;
        }
        let text = range(node.span).slice(self.source);
        if text.is_ascii() {
            return;
        }
        for (offset, _) in text.match_indices('<') {
            let rest = &text[offset + 1..];
            let Some(name) = rest.split([' ', '\n', '\r', '\t', '/', '>']).next() else {
                continue;
            };
            if name.is_ascii() {
                continue;
            }
            let suffix = rest[name.len()..].trim_start();
            let Some(after) = suffix.strip_prefix("/>") else {
                continue;
            };
            let Some(import) = self
                .file
                .module
                .imports
                .iter()
                .flat_map(|i| &i.bindings)
                .find(|b| !b.type_only && b.name == name)
            else {
                continue;
            };
            let start = node.span.start as usize + offset;
            let span = Span::new(start, node.span.end as usize - after.len());
            let name_span = Span::new(start + 1, start + 1 + name.len());
            self.file.elements.push(ElementFact {
                id: self.file.elements.len(),
                parent: self.parent,
                name: name.to_owned(),
                name_span,
                span,
                opening: span,
                content: Span::empty(span.end),
                binding: Some(import.span),
                attributes: vec![],
                expressions: self.expressions.clone(),
                effective: BTreeMap::new(),
                origins: BTreeMap::new(),
                uncertainty: None,
            });
        }
    }

    fn visit_astro_comment(&mut self, node: &AstroComment<'a>) {
        if let Some(astro) = &mut self.file.astro {
            astro.comments.push(range(node.span));
            if matches!(
                node.value.split_whitespace().next(),
                Some("astro-diagnostics-ignore" | "astro-diagnostics-ignore-file")
            ) {
                astro.suppressions.push(range(node.span));
            }
        }
    }
    fn visit_jsx_fragment(&mut self, node: &JSXFragment<'a>) {
        if let Some(astro) = &mut self.file.astro {
            astro.fragments.push(range(node.span));
        }
        walk::walk_jsx_fragment(self, node);
    }
    fn visit_astro_script(&mut self, _: &AstroScript<'a>) {}
    fn visit_jsx_expression_container(&mut self, node: &JSXExpressionContainer<'a>) {
        let span = range(node.span);
        if let Some(astro) = &mut self.file.astro {
            astro.expressions.push(span);
        }
        if let Some(expr) = node.expression.as_expression() {
            self.file
                .recipes
                .insert(span, Expr::lower(expr, self.scopes));
        }
        self.expressions.push(span);
        walk::walk_jsx_expression_container(self, node);
        self.expressions.pop();
    }
    fn visit_jsx_element(&mut self, node: &JSXElement<'a>) {
        let open = &node.opening_element;
        let name_span = range(open.name.span());
        let name = name_span.slice(self.source);
        let span = range(node.span);
        let opening = range(open.span);
        let content = Span::new(
            opening.end,
            node.closing_element
                .as_ref()
                .map_or(opening.end, |c| c.span.start as usize)
                .max(opening.end),
        );
        let id = self.file.elements.len();
        let attributes: Vec<_> = open.attributes.iter().map(|a| self.attribute(a)).collect();
        let binding = open
            .name
            .get_identifier()
            .and_then(|i| binding(i, self.scopes));
        if let Some(a) = &mut self.file.astro {
            match name {
                "slot" => a.slots.push(Slot::Declaration {
                    element: id,
                    fallback: content,
                }),
                "script" => a.scripts.push(Block {
                    element: id,
                    content,
                    isolated: node
                        .children
                        .iter()
                        .any(|c| matches!(c, JSXChild::AstroScript(_))),
                }),
                "style" => a.styles.push(Block {
                    element: id,
                    content,
                    isolated: false,
                }),
                _ => {}
            }
            if attributes
                .iter()
                .any(|attr| attr.name.as_deref() == Some("slot"))
            {
                a.slots.push(Slot::Assignment {
                    element: id,
                    owner: self.parent,
                });
            }
            if let [b'h', level @ b'1'..=b'6'] = name.as_bytes() {
                let mut parts = Vec::new();
                if heading_text(node, &mut parts, self.scopes) {
                    self.file.recipes.insert(span, Expr::Heading(parts));
                }
                a.headings.push(Heading {
                    element: id,
                    level: level - b'0',
                    text: None,
                });
            }
        }
        self.file.elements.push(ElementFact {
            id,
            name: name.into(),
            parent: self.parent,
            opening,
            span,
            content,
            name_span,
            binding,
            attributes,
            expressions: self.expressions.clone(),
            effective: BTreeMap::new(),
            origins: BTreeMap::new(),
            uncertainty: None,
        });
        let previous = self.parent.replace(id);
        walk::walk_jsx_element(self, node);
        self.parent = previous;
    }
}

fn heading_text(node: &JSXElement<'_>, parts: &mut Vec<Expr>, scopes: &Scoping) -> bool {
    // A rendering directive can replace the entire child list.
    if node.opening_element.attributes.iter().any(|a| {
        let JSXAttributeItem::Attribute(attr) = a else {
            return false;
        };
        match &attr.name {
            JSXAttributeName::Identifier(name) => name.name.starts_with("set:"),
            JSXAttributeName::NamespacedName(name) => name.namespace.name == "set",
        }
    }) {
        return false;
    }
    heading_children(&node.children, parts, scopes)
}

fn heading_children(children: &[JSXChild<'_>], parts: &mut Vec<Expr>, scopes: &Scoping) -> bool {
    children.iter().all(|c| match c {
        JSXChild::Text(t) => {
            parts.push(Expr::Value(StaticValue::String(t.value.to_string())));
            true
        }
        JSXChild::ExpressionContainer(c) => {
            if let Some(expr) = c.expression.as_expression() {
                parts.push(Expr::lower(expr, scopes));
            }
            true
        }
        JSXChild::Element(el)
            if matches!(&el.opening_element.name, JSXElementName::Identifier(name)
                if !matches!(name.name.as_str(), "slot" | "script" | "style")) =>
        {
            heading_text(el, parts, scopes)
        }
        JSXChild::Fragment(f) => heading_children(&f.children, parts, scopes),
        JSXChild::AstroComment(_) => true,
        _ => false,
    })
}
