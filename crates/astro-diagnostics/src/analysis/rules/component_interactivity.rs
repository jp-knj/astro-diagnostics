//! Map browser-dependent code to its exported component, including local aliases.
use oxc_allocator::Allocator;
use oxc_ast::{
    ast::{
        Declaration, ExportDefaultDeclarationKind, Expression, IdentifierReference,
        ImportDeclarationSpecifier, JSXAttributeName, Program, Statement,
    },
    AstKind,
};
use oxc_parser::Parser;
use oxc_semantic::{Scoping, SemanticBuilder};
use oxc_span::{GetSpan, SourceType, Span};
use oxc_syntax::symbol::SymbolId;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(crate) fn is_jsx_component_source(source: &str) -> bool {
    matches!(source.rsplit_once('.'), Some((_, "tsx" | "jsx")))
}

pub(crate) fn interactive_exports(source: &str, path: &Path) -> BTreeSet<String> {
    let arena = Allocator::default();
    let Ok(kind) = SourceType::from_path(path) else {
        return BTreeSet::new();
    };
    let parsed = Parser::new(&arena, source, kind).parse();
    if parsed.panicked {
        return BTreeSet::new();
    }
    let semantics = SemanticBuilder::new().build(&parsed.program);
    let semantic = &semantics.semantic;
    let scopes = semantic.scoping();
    let hooks = imported_hooks(&parsed.program);
    let valid = parsed.errors.is_empty();
    let mut signals = Vec::new();
    for node in semantic.nodes().iter() {
        let active = match node.kind() {
            AstKind::JSXAttribute(attr) => {
                attr.value.is_some()
                    && matches!(&attr.name, JSXAttributeName::Identifier(id) if is_jsx_event_attribute(&id.name))
            }
            AstKind::IdentifierReference(id) if valid => id.reference_id.get().is_some_and(|rid| {
                let reference = scopes.get_reference(rid);
                reference.symbol_id().is_none()
                    && reference.is_value()
                    && is_browser_global(&id.name)
            }),
            AstKind::StaticMemberExpression(member)
                if valid && is_browser_global(&member.property.name) =>
            {
                member
                    .object
                    .get_identifier_reference()
                    .is_some_and(|obj| obj.name == "globalThis" && symbol(obj, scopes).is_none())
            }
            AstKind::CallExpression(call) if valid => {
                interactive_call(call.callee.get_inner_expression(), scopes, &hooks)
            }
            _ => false,
        };
        if active {
            signals.push(node.kind().span());
        }
    }
    exports(&parsed.program, &signals)
}

fn symbol(id: &IdentifierReference<'_>, scopes: &Scoping) -> Option<SymbolId> {
    scopes.get_reference(id.reference_id.get()?).symbol_id()
}

fn imported_hooks(program: &Program<'_>) -> BTreeSet<SymbolId> {
    let mut hooks = BTreeSet::new();
    for stmt in &program.body {
        let Statement::ImportDeclaration(decl) = stmt else {
            continue;
        };
        for spec in decl.specifiers.iter().flatten() {
            if let ImportDeclarationSpecifier::ImportSpecifier(s) = spec {
                if is_hook_name(&s.imported.name()) {
                    hooks.extend(s.local.symbol_id.get());
                }
            }
        }
    }
    hooks
}

fn interactive_call(callee: &Expression<'_>, scopes: &Scoping, hooks: &BTreeSet<SymbolId>) -> bool {
    match callee {
        Expression::Identifier(id) => {
            symbol(id, scopes).map_or_else(|| is_hook_name(&id.name), |s| hooks.contains(&s))
        }
        Expression::StaticMemberExpression(member) => {
            let name = &member.property.name;
            name == "addEventListener"
                || (is_hook_name(name)
                    && member.object.get_identifier_reference().is_some_and(|obj| {
                        symbol(obj, scopes).is_none_or(|s| scopes.symbol_flags(s).is_import())
                    }))
        }
        _ => false,
    }
}

fn exports(program: &Program<'_>, signals: &[Span]) -> BTreeSet<String> {
    let mut locals = BTreeSet::new();
    let mut aliases = BTreeMap::new();
    let mut result = BTreeSet::new();
    let contains = |span: Span| signals.iter().any(|&site| span.contains_inclusive(site));
    for stmt in &program.body {
        let (declaration, public) = match stmt {
            Statement::ExportNamedDeclaration(export)
                if export.source.is_none() && !export.export_kind.is_type() =>
            {
                for spec in &export.specifiers {
                    if !spec.export_kind.is_type() {
                        aliases.insert(
                            spec.exported.name().to_string(),
                            spec.local.name().to_string(),
                        );
                    }
                }
                (export.declaration.as_ref(), true)
            }
            Statement::ExportDefaultDeclaration(export) => {
                if let ExportDefaultDeclarationKind::Identifier(id) = &export.declaration {
                    aliases.insert("default".to_owned(), id.name.to_string());
                } else if contains(export.span) {
                    result.insert("default".to_owned());
                }
                continue;
            }
            _ => (stmt.as_declaration(), false),
        };
        let mut register = |name: &str, span: Span| {
            if contains(span) {
                locals.insert(name.to_owned());
                if public {
                    result.insert(name.to_owned());
                }
            }
        };
        match declaration {
            Some(Declaration::FunctionDeclaration(def)) => {
                if let Some(id) = &def.id {
                    register(&id.name, def.span);
                }
            }
            Some(Declaration::ClassDeclaration(def)) => {
                if let Some(id) = &def.id {
                    register(&id.name, def.span);
                }
            }
            Some(Declaration::VariableDeclaration(vars)) => {
                for var in &vars.declarations {
                    if let Some(id) = var.id.get_binding_identifier() {
                        register(&id.name, var.span);
                    }
                }
            }
            _ => {}
        }
    }
    for (exported, local) in aliases {
        if locals.contains(&local) {
            result.insert(exported);
        }
    }
    result
}

#[cfg(test)]
fn component_source_is_interactive(source: &str, path: &Path) -> bool {
    !interactive_exports(source, path).is_empty()
}
fn is_hook_name(token: &str) -> bool {
    matches!(
        token,
        "useState"
            | "useReducer"
            | "useEffect"
            | "useLayoutEffect"
            | "useInsertionEffect"
            | "useSyncExternalStore"
            | "createSignal"
            | "createEffect"
            | "onMount"
    )
}

fn is_browser_global(token: &str) -> bool {
    matches!(
        token,
        "window"
            | "document"
            | "localStorage"
            | "sessionStorage"
            | "navigator"
            | "matchMedia"
            | "ResizeObserver"
            | "IntersectionObserver"
            | "MutationObserver"
            | "addEventListener"
    )
}

fn is_jsx_event_attribute(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("on") else {
        return false;
    };
    rest.chars()
        .next()
        .is_some_and(|first| first.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn component_source_interactivity_detects_react_hook_calls() {
        let source = r#"
            import { useState } from "react";
            export function Counter() {
                const [count, setCount] = useState(0);
                return <button>{count}</button>;
            }
        "#;

        assert!(component_source_is_interactive(
            source,
            Path::new("Counter.tsx")
        ));
    }

    #[test]
    fn component_source_interactivity_detects_jsx_event_attributes() {
        let source = r#"
            export function Button() {
                return <button onClick={() => alert("x")}>Click</button>;
            }
        "#;

        assert!(component_source_is_interactive(
            source,
            Path::new("Button.jsx")
        ));
    }

    #[test]
    fn component_source_interactivity_ignores_ssr_only_tsx() {
        let source = r"
            export function Badge({ label }: { label: string }) {
                return <span>{label}</span>;
            }
        ";

        assert!(!component_source_is_interactive(
            source,
            Path::new("Badge.tsx")
        ));
    }

    #[test]
    fn local_names_and_types_do_not_require_hydration() {
        for source in [
            "export const Label = ({ window }) => <span>{window}</span>;",
            "export const Label = props => <span>{props.document}</span>;",
            "export const Label = globalThis => <span>{globalThis.document}</span>;",
            "export const Label = store => <span>{store.useState()}</span>;",
            "type Location = typeof window; export const Badge = () => <b/>;",
            "const onClick = 1; export const Badge = () => <b>{onClick}</b>;",
            "export function Badge({ onChange }) { return <b />; }",
            "export function Badge(useState) { return <b>{useState()}</b>; }",
            "import { format as useState } from './lib'; export const Badge = () => <b>{useState()}</b>;",
        ] {
            assert!(!component_source_is_interactive(source, Path::new("Badge.tsx")), "{source}");
        }
    }

    #[test]
    fn hook_calls_resolve_aliases_and_type_arguments() {
        for source in [
            "import { useState as state } from 'react'; export const Counter = () => state(0);",
            "import { useState } from 'react'; export const Counter = () => useState<number>(0);",
            "import * as React from 'react'; export const Counter = () => React.useState<number>(0);",
            "import { createSignal as signal } from 'solid-js'; export const Counter = () => signal(0);",
        ] {
            assert!(component_source_is_interactive(source, Path::new("Counter.tsx")), "{source}");
        }
    }

    #[test]
    fn an_imported_hook_must_be_called_through_its_own_binding() {
        let source = "import { useState as state } from 'react'; export const Label = state => <b>{state()}</b>;";
        assert!(!component_source_is_interactive(
            source,
            Path::new("Label.tsx")
        ));
    }

    #[test]
    fn unbound_browser_references_and_event_listeners_remain_interactive() {
        for source in [
            "export const Title = () => <h1>{document.title}</h1>;",
            "export const Page = () => globalThis.window.location.href;",
            "export const Page = el => el.addEventListener('click', click);",
            "export const Title = () => <h1>{window.location.href}</h1>;",
        ] {
            assert!(
                component_source_is_interactive(source, Path::new("Title.jsx")),
                "{source}"
            );
        }
    }

    #[test]
    fn component_source_path_requires_jsx_or_tsx() {
        assert!(is_jsx_component_source("./Counter.tsx"));
        assert!(!is_jsx_component_source("./Counter.astro"));
        assert!(!is_jsx_component_source("./Counter.ts"));
        assert!(!is_jsx_component_source("./Counter"));
    }
}
