//! Decides whether a JSX/TSX component source hydrates browser behaviour.
//! Resolution and memoization live on `AnalysisContext`
//! ([`imported_component_is_interactive`](crate::analysis::AnalysisContext::imported_component_is_interactive));
//! this module owns only the source-level judgement.

use std::path::Path;

use biome_js_parser::{parse, JsParserOptions};
use biome_js_syntax::JsFileSource;
use biome_rowan::Direction;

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
    let tokens = parsed
        .syntax()
        .descendants_tokens(Direction::Next)
        .map(|token| token.text_trimmed().to_string())
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>();

    token_stream_has_interactivity(&tokens)
}

fn token_stream_has_interactivity(tokens: &[String]) -> bool {
    tokens.iter().enumerate().any(|(index, token)| {
        if is_browser_global(token) {
            return true;
        }

        if is_hook_name(token) && tokens.get(index + 1).is_some_and(|next| next == "(") {
            return true;
        }

        is_jsx_event_attribute(token)
            && tokens
                .get(index + 1)
                .is_some_and(|next| next == "=" || next == "}")
    })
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
    fn component_source_path_requires_jsx_or_tsx() {
        assert!(is_jsx_component_source("./Counter.tsx"));
        assert!(!is_jsx_component_source("./Counter.astro"));
        assert!(!is_jsx_component_source("./Counter.ts"));
        assert!(!is_jsx_component_source("./Counter"));
    }
}
