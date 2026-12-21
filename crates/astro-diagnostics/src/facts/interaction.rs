//! Map browser-dependent code to its exported component, including local aliases.
use crate::facts::{extract::range, Interaction, InteractionKind};
use oxc_ast::{
    ast::{
        Declaration, ExportDefaultDeclarationKind, Expression, IdentifierReference,
        ImportDeclarationSpecifier, JSXAttributeName, Program, Statement,
    },
    AstKind,
};

use oxc_semantic::Scoping;
use oxc_span::GetSpan;
use oxc_syntax::symbol::SymbolId;
use std::collections::BTreeSet;
#[cfg(test)]
use std::path::Path;

pub(crate) fn is_jsx_component_source(source: &str) -> bool {
    matches!(source.rsplit_once('.'), Some((_, "tsx" | "jsx")))
}

pub(crate) fn interactions(
    program: &Program<'_>,
    semantic: &oxc_semantic::Semantic<'_>,
) -> Vec<Interaction> {
    let mut owners = Vec::new();
    for stmt in &program.body {
        let decl = match stmt {
            Statement::ExportNamedDeclaration(e) => e.declaration.as_ref(),
            Statement::ExportDefaultDeclaration(e) => {
                let span = match &e.declaration {
                    ExportDefaultDeclarationKind::FunctionDeclaration(f) => {
                        f.id.as_ref().map(|id| id.span)
                    }
                    ExportDefaultDeclarationKind::ClassDeclaration(c) => {
                        c.id.as_ref().map(|id| id.span)
                    }
                    _ => None,
                };
                owners.push((e.span, span.unwrap_or(e.span)));
                continue;
            }
            _ => stmt.as_declaration(),
        };
        match decl {
            Some(Declaration::FunctionDeclaration(f)) => {
                if let Some(id) = &f.id {
                    owners.push((f.span, id.span));
                }
            }
            Some(Declaration::ClassDeclaration(c)) => {
                if let Some(id) = &c.id {
                    owners.push((c.span, id.span));
                }
            }
            Some(Declaration::VariableDeclaration(v)) => {
                for d in &v.declarations {
                    if let Some(id) = d.id.get_binding_identifier() {
                        owners.push((d.span, id.span));
                    }
                }
            }
            _ => {}
        }
    }
    let scopes = semantic.scoping();
    let hooks = imported_hooks(program);

    let mut signals = Vec::new();
    for node in semantic.nodes().iter() {
        let active = match node.kind() {
            AstKind::JSXAttribute(attr) => {
                attr.value.is_some()
                    && matches!(&attr.name, JSXAttributeName::Identifier(id) if is_jsx_event_attribute(&id.name))
            }
            AstKind::IdentifierReference(id) => id.reference_id.get().is_some_and(|rid| {
                let reference = scopes.get_reference(rid);
                reference.symbol_id().is_none()
                    && reference.is_value()
                    && is_browser_global(&id.name)
            }),
            AstKind::StaticMemberExpression(member) if is_browser_global(&member.property.name) => {
                member
                    .object
                    .get_identifier_reference()
                    .is_some_and(|obj| obj.name == "globalThis" && symbol(obj, scopes).is_none())
            }
            AstKind::CallExpression(call) => {
                interactive_call(call.callee.get_inner_expression(), scopes, &hooks)
            }
            _ => false,
        };
        if active {
            let site = node.kind().span();
            let i = owners.partition_point(|(span, _)| span.end <= site.start);
            if let Some((_, id)) = owners
                .get(i)
                .filter(|(span, _)| span.contains_inclusive(site))
            {
                let kind = match node.kind() {
                    AstKind::JSXAttribute(_) => InteractionKind::Event,
                    AstKind::CallExpression(call) => match call.callee.get_inner_expression() {
                        Expression::StaticMemberExpression(m)
                            if m.property.name == "addEventListener" =>
                        {
                            InteractionKind::Browser
                        }
                        _ => InteractionKind::Hook,
                    },
                    _ => InteractionKind::Browser,
                };
                signals.push(Interaction {
                    kind,
                    span: range(site),
                    declaration: range(*id),
                });
            }
        }
    }
    signals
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
        if decl.import_kind.is_type() {
            continue;
        }
        for spec in decl.specifiers.iter().flatten() {
            if let ImportDeclarationSpecifier::ImportSpecifier(s) = spec {
                if !s.import_kind.is_type() && is_hook_name(&s.imported.name()) {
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

#[cfg(test)]
fn component_source_is_interactive(source: &str, path: &Path) -> bool {
    !crate::analyze_file(path, source)
        .unwrap()
        .component
        .interactions
        .is_empty()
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
