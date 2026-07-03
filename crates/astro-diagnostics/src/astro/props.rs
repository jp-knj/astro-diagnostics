//! Astro component prop-declaration extraction from the frontmatter script.
//!
//! Recovers the prop *names* a component declares, either from a TypeScript
//! `interface Props { … }` (the idiomatic Astro signature) or from a
//! `const { … } = Astro.props` destructure. When the set can't be enumerated
//! soundly (rest params, `extends`, wholesale `Astro.props` use, comments inside
//! the interface, …) it bails so callers skip the component entirely.

use std::num::NonZeroU32;

use super::offset::line_number;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PropDecl {
    pub(crate) name: Box<str>,
    /// 1-based line. Script-relative at extraction; the astro assembler shifts
    /// it to source coordinates (`shift_prop_lines`).
    pub(crate) line: Option<NonZeroU32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PropDeclarations {
    pub(crate) props: Vec<PropDecl>,
    /// True when the prop set can't be reliably enumerated. Such components are
    /// excluded from prop-flow analysis (sound-first: never guess).
    pub(crate) bail: bool,
}

impl PropDeclarations {
    fn bailed() -> Self {
        Self {
            props: Vec::new(),
            bail: true,
        }
    }
}

pub(super) fn extract_prop_declarations(script: &str) -> PropDeclarations {
    if let Some(decls) = parse_interface_props(script) {
        return decls;
    }
    if let Some(decls) = parse_astro_props_destructure(script) {
        return decls;
    }
    // No `interface Props` and no `const { … } = Astro.props`. If the component
    // still reads `Astro.props` some other way, its props can't be enumerated.
    if script.contains("Astro.props") {
        return PropDeclarations::bailed();
    }
    PropDeclarations::default()
}

fn parse_interface_props(script: &str) -> Option<PropDeclarations> {
    let marker = "interface Props";
    let idx = find_keyword(script, marker)?;
    let after_marker = idx + marker.len();
    let brace_rel = script[after_marker..].find('{')?;
    let header = &script[after_marker..after_marker + brace_rel];
    // Inherited or generic prop sets reach beyond what we can see locally.
    if header.contains("extends") || header.contains('<') {
        return Some(PropDeclarations::bailed());
    }
    let open = after_marker + brace_rel;
    let close = match_brace_forward(script, open)?;
    Some(match parse_member_names(script, open + 1, close) {
        Some(props) => PropDeclarations { props, bail: false },
        None => PropDeclarations::bailed(),
    })
}

/// Returns `None` to signal a bail (index signature / comment / unexpected token).
fn parse_member_names(script: &str, start: usize, end: usize) -> Option<Vec<PropDecl>> {
    let block = &script[start..end];
    let bytes = block.as_bytes();
    let mut i = 0;
    let mut props = Vec::new();

    while i < bytes.len() {
        while i < bytes.len()
            && (bytes[i].is_ascii_whitespace() || bytes[i] == b';' || bytes[i] == b',')
        {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // Index signatures (`[key: string]: T`), comments, or anything not an
        // identifier mean we can't trust our member list — bail.
        if !is_ident_start(bytes[i]) {
            return None;
        }

        let first_start = i;
        while i < bytes.len() && is_ident_char(bytes[i]) {
            i += 1;
        }
        let first = &block[first_start..i];

        // `readonly foo: T` — the modifier isn't the prop name.
        let (name, name_offset) = if first == "readonly" {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= bytes.len() || !is_ident_start(bytes[i]) {
                return None;
            }
            let ns = i;
            while i < bytes.len() && is_ident_char(bytes[i]) {
                i += 1;
            }
            (&block[ns..i], ns)
        } else {
            (first, first_start)
        };

        props.push(PropDecl {
            name: name.into(),
            line: line_number(script, start + name_offset),
        });

        skip_to_separator(bytes, &mut i);
    }

    Some(props)
}

fn parse_astro_props_destructure(script: &str) -> Option<PropDeclarations> {
    let mut from = 0;
    while let Some(rel) = script[from..].find("Astro.props") {
        let idx = from + rel;
        // Walk left over `}= ` to reach a `const/let/var { … } = Astro.props`.
        let before_eq = script[..idx].trim_end();
        if let Some(lhs) = before_eq.strip_suffix('=') {
            let lhs = lhs.trim_end();
            if lhs.ends_with('}') {
                let close = lhs.len() - 1;
                if let Some(open) = match_brace_backward(script, close) {
                    let prefix = script[..open].trim_end();
                    if prefix.ends_with("const")
                        || prefix.ends_with("let")
                        || prefix.ends_with("var")
                    {
                        return Some(parse_destructure_names(script, open + 1, close));
                    }
                }
            }
        }
        from = idx + "Astro.props".len();
    }
    None
}

fn parse_destructure_names(script: &str, start: usize, end: usize) -> PropDeclarations {
    let block = &script[start..end];
    let bytes = block.as_bytes();
    let mut i = 0;
    let mut props = Vec::new();

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b',') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        // `...rest` makes the consumed prop set unbounded.
        if block[i..].starts_with("...") {
            return PropDeclarations::bailed();
        }
        if !is_ident_start(bytes[i]) {
            return PropDeclarations::bailed();
        }

        let ns = i;
        while i < bytes.len() && is_ident_char(bytes[i]) {
            i += 1;
        }
        props.push(PropDecl {
            name: block[ns..i].into(),
            line: line_number(script, start + ns),
        });

        skip_to_separator(bytes, &mut i);
    }

    PropDeclarations { props, bail: false }
}

/// Advances past a member body to the next top-level `,`/`;`/newline. Generic
/// brackets are tracked so the comma in `Record<K, V>` isn't mistaken for a
/// member separator (which would surface the type name `V` as a prop).
fn skip_to_separator(bytes: &[u8], i: &mut usize) {
    let mut depth = 0i32;
    while *i < bytes.len() {
        match bytes[*i] {
            b'{' | b'(' | b'[' | b'<' => depth += 1,
            b'}' | b')' | b']' => depth -= 1,
            // `>` closes a generic — unless it's the `>` of an arrow `=>`.
            b'>' if !(*i > 0 && bytes[*i - 1] == b'=') => depth -= 1,
            b',' | b';' | b'\n' if depth <= 0 => break,
            _ => {}
        }
        *i += 1;
    }
}

fn match_brace_forward(s: &str, open: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn match_brace_backward(s: &str, close: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    if close >= bytes.len() {
        return None;
    }
    for i in (0..=close).rev() {
        match bytes[i] {
            b'}' => depth += 1,
            b'{' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_keyword(s: &str, keyword: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut from = 0;
    while let Some(rel) = s[from..].find(keyword) {
        let idx = from + rel;
        let before_ok = idx == 0 || !is_ident_char(bytes[idx - 1]);
        let after = idx + keyword.len();
        let after_ok = after >= bytes.len() || !is_ident_char(bytes[after]);
        if before_ok && after_ok {
            return Some(idx);
        }
        from = idx + keyword.len();
    }
    None
}

fn is_ident_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte == b'$'
}

fn is_ident_char(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(script: &str) -> Vec<String> {
        extract_prop_declarations(script)
            .props
            .into_iter()
            .map(|p| p.name.to_string())
            .collect()
    }

    #[test]
    fn interface_props_collects_member_names() {
        let script =
            "import X from './x';\ninterface Props {\n  title: string;\n  subtitle?: string;\n}\n";
        assert_eq!(names(script), vec!["title", "subtitle"]);
        assert!(!extract_prop_declarations(script).bail);
    }

    #[test]
    fn interface_props_with_extends_bails() {
        let script = "interface Props extends HTMLAttributes<'div'> {\n  title: string;\n}\n";
        assert!(extract_prop_declarations(script).bail);
    }

    #[test]
    fn interface_props_with_index_signature_bails() {
        let script = "interface Props {\n  [key: string]: unknown;\n}\n";
        assert!(extract_prop_declarations(script).bail);
    }

    #[test]
    fn readonly_modifier_and_method_members() {
        let script = "interface Props {\n  readonly id: number;\n  onClick(): void;\n}\n";
        assert_eq!(names(script), vec!["id", "onClick"]);
    }

    #[test]
    fn generic_member_types_do_not_leak_type_names() {
        let script = "interface Props {\n  labels: Record<'a' | 'b', string>;\n  capabilities: Record<string, boolean>;\n  render: (x: number) => void;\n}\n";
        assert_eq!(names(script), vec!["labels", "capabilities", "render"]);
    }

    #[test]
    fn astro_props_destructure_collects_names() {
        let script = "const { title, subtitle = 'x' } = Astro.props;\n";
        assert_eq!(names(script), vec!["title", "subtitle"]);
        assert!(!extract_prop_declarations(script).bail);
    }

    #[test]
    fn destructure_rest_bails() {
        let script = "const { title, ...rest } = Astro.props;\n";
        assert!(extract_prop_declarations(script).bail);
    }

    #[test]
    fn wholesale_astro_props_bails() {
        let script = "const props = Astro.props;\nconst t = props.title;\n";
        assert!(extract_prop_declarations(script).bail);
    }

    #[test]
    fn no_props_is_not_a_bail() {
        let script = "import Layout from './Layout.astro';\nconst greeting = 'hi';\n";
        let decls = extract_prop_declarations(script);
        assert!(decls.props.is_empty());
        assert!(!decls.bail);
    }

    #[test]
    fn interface_props_takes_precedence_over_destructure() {
        let script =
            "interface Props {\n  a: string;\n  b: string;\n}\nconst { a } = Astro.props;\n";
        assert_eq!(names(script), vec!["a", "b"]);
    }
}
