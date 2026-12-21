//! Decides whether a JSX/TSX component source hydrates browser behaviour.
//! Resolution and memoization live on `AnalysisContext`
//! ([`imported_component_is_interactive`](crate::analysis::AnalysisContext::imported_component_is_interactive));
//! this module owns only the source-level judgement.

use std::path::Path;

use biome_js_parser::{parse, JsParserOptions};
use biome_js_semantic::{semantic_model, SemanticModel, SemanticModelOptions};
use biome_js_syntax::{
    AnyJsExpression, JsCallExpression, JsFileSource, JsNamedImportSpecifier, JsReferenceIdentifier,
    JsStaticMemberExpression, JsSyntaxKind, JsxAttribute,
};
use biome_rowan::AstNode;

/// Whether an (already sanitized) import specifier names a JSX/TSX component.
pub(crate) fn is_jsx_component_source(source: &str) -> bool {
    let Some((_, ext)) = source.rsplit_once('.') else {
        return false;
    };
    ext.eq_ignore_ascii_case("jsx") || ext.eq_ignore_ascii_case("tsx")
}

pub(crate) fn component_source_is_interactive(source: &str, path: &Path) -> bool {
    let source_type = match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("tsx") => JsFileSource::tsx(),
        Some(ext) if ext.eq_ignore_ascii_case("jsx") => JsFileSource::jsx(),
        _ => return false,
    };

    let parsed = parse(source, source_type, JsParserOptions::default());
    let syntax = parsed.syntax();
    if syntax
        .descendants()
        .filter_map(JsxAttribute::cast)
        .any(|attr| {
            attr.initializer().is_some()
                && attr
                    .name_value_token()
                    .is_some_and(|name| is_jsx_event_attribute(name.text_trimmed()))
        })
    {
        return true;
    }

    if parsed.has_errors() {
        return false;
    }
    let model = semantic_model(&parsed.tree(), SemanticModelOptions::default());
    model
        .all_unresolved_references()
        .filter_map(|reference| JsReferenceIdentifier::cast_ref(reference.syntax()))
        .any(|id| is_browser_reference(&id))
        || syntax
            .descendants()
            .filter_map(JsCallExpression::cast)
            .any(|call| {
                call.callee()
                    .is_ok_and(|callee| is_interactive_call(callee.omit_parentheses(), &model))
            })
}

fn is_browser_reference(id: &JsReferenceIdentifier) -> bool {
    let Some(parent) = id.syntax().parent() else {
        return false;
    };
    // Type queries such as `typeof window` do not read a browser global.
    if !matches!(
        parent.kind(),
        JsSyntaxKind::JS_IDENTIFIER_EXPRESSION | JsSyntaxKind::JS_SHORTHAND_PROPERTY_OBJECT_MEMBER
    ) {
        return false;
    }
    if id.is_global_this() {
        return parent
            .parent()
            .and_then(JsStaticMemberExpression::cast)
            .and_then(|member| member.member().ok()?.value_token().ok())
            .is_some_and(|name| is_browser_global(name.text_trimmed()));
    }
    id.name().is_ok_and(|name| is_browser_global(name.text()))
}

fn is_interactive_call(callee: AnyJsExpression, model: &SemanticModel) -> bool {
    match callee {
        AnyJsExpression::JsIdentifierExpression(identifier) => identifier
            .name()
            .is_ok_and(|id| is_hook_reference(&id, model)),
        AnyJsExpression::JsStaticMemberExpression(member) => {
            let Ok(name) = member.member().and_then(|name| name.value_token()) else {
                return false;
            };
            if name.text_trimmed() == "addEventListener" {
                return true;
            }
            // A namespace import or a global such as React can supply hooks.
            let Ok(AnyJsExpression::JsIdentifierExpression(object)) =
                member.object().map(AnyJsExpression::omit_parentheses)
            else {
                return false;
            };
            is_hook_name(name.text_trimmed())
                && object.name().is_ok_and(|id| {
                    model
                        .binding(&id)
                        .is_none_or(|binding| binding.is_imported())
                })
        }
        _ => false,
    }
}

fn is_hook_reference(id: &JsReferenceIdentifier, model: &SemanticModel) -> bool {
    if let Some(binding) = model.binding(id) {
        if !binding.is_imported() {
            return false;
        }
        // Resolve the call before matching an alias, so a shadowing parameter
        // cannot be mistaken for the imported hook.
        if let Some(specifier) = binding.tree().parent::<JsNamedImportSpecifier>() {
            return specifier
                .name()
                .and_then(|name| name.value())
                .is_ok_and(|name| is_hook_name(name.text_trimmed()));
        }
    }
    id.name().is_ok_and(|name| is_hook_name(name.text()))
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
