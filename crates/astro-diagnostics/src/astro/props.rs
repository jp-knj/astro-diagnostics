//! Props that can be enumerated without evaluating code or resolving types.
use crate::facts::extract::range;
use crate::facts::Prop as PropDecl;
use oxc_ast::ast::{
    BindingPattern, Declaration, Program, PropertyKey, Statement, TSSignature, TSType,
};
use oxc_span::GetSpan;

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

fn property(key: &PropertyKey<'_>, computed: bool, optional: bool) -> Option<PropDecl> {
    if computed {
        return None;
    }
    Some(PropDecl {
        name: key.static_name()?.as_ref().into(),
        span: range(key.span()),
        optional,
        binding: None,
        default: None,
    })
}

fn members(items: &[TSSignature<'_>]) -> PropDeclarations {
    let props = items
        .iter()
        .filter_map(|item| match item {
            TSSignature::TSPropertySignature(p) => property(&p.key, p.computed, p.optional),
            TSSignature::TSMethodSignature(p) => property(&p.key, p.computed, p.optional),
            _ => None,
        })
        .collect::<Vec<_>>();
    PropDeclarations {
        bail: props.len() != items.len(),
        props,
    }
}

pub(crate) fn from_program(program: &Program<'_>) -> PropDeclarations {
    let mut declared = None;
    let mut inferred = PropDeclarations::default();
    for statement in &program.body {
        let declaration = match statement {
            Statement::ExportNamedDeclaration(export) => export.declaration.as_ref(),
            _ => statement.as_declaration(),
        };
        match declaration {
            Some(Declaration::TSInterfaceDeclaration(def)) if def.id.name == "Props" => {
                let mut own = members(&def.body.body);
                own.bail |= !def.extends.is_empty();
                if declared.replace(own).is_some() {
                    return PropDeclarations::bailed();
                }
            }
            Some(Declaration::TSTypeAliasDeclaration(def)) if def.id.name == "Props" => {
                let TSType::TSTypeLiteral(literal) = &def.type_annotation else {
                    return PropDeclarations::bailed();
                };
                declared = Some(members(&literal.members));
            }
            Some(Declaration::VariableDeclaration(decl)) => {
                for item in &decl.declarations {
                    if !item
                        .init
                        .as_ref()
                        .is_some_and(|expr| expr.is_specific_member_access("Astro", "props"))
                    {
                        continue;
                    }
                    let BindingPattern::ObjectPattern(obj) = &item.id else {
                        inferred.bail = true;
                        continue;
                    };
                    inferred.bail |= obj.rest.is_some();
                    for prop in &obj.properties {
                        let Some(mut decl) = property(&prop.key, prop.computed, false) else {
                            inferred.bail = true;
                            continue;
                        };
                        decl.binding = prop.value.get_binding_identifier().map(|v| range(v.span));
                        if let BindingPattern::AssignmentPattern(assign) = &prop.value {
                            decl.default = Some(range(assign.right.span()));
                        }
                        if !inferred.props.iter().any(|old| old.name == decl.name) {
                            inferred.props.push(decl);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(mut decls) = declared {
        decls.bail |= inferred.bail;
        for item in &mut decls.props {
            if let Some(info) = inferred.props.iter().find(|p| p.name == item.name) {
                item.binding = info.binding;
                item.default = info.default;
            }
        }
        decls
    } else {
        inferred
    }
}

#[cfg(test)]
fn extract_prop_declarations(script: &str) -> PropDeclarations {
    let arena = oxc_allocator::Allocator::default();
    let parsed = oxc_parser::Parser::new(&arena, script, oxc_span::SourceType::ts()).parse();
    assert!(parsed.errors.is_empty());
    from_program(&parsed.program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal_types_aliases_and_dynamic_keys() {
        assert_eq!(
            names("export type Props = { 'data-id'?: string; href: URL }"),
            ["data-id", "href"]
        );
        assert_eq!(
            names("const { title: heading = 'hi' } = Astro.props;"),
            ["title"]
        );
        assert!(extract_prop_declarations("type Props = Base & { id: number }").bail);
        assert!(extract_prop_declarations("const { [key]: x } = Astro.props").bail);
        assert!(
            extract_prop_declarations("type Props = {x: number}; const {...rest} = Astro.props;")
                .bail
        );
        assert!(names("// interface Props { fake: number }").is_empty());
    }

    fn names(script: &str) -> Vec<String> {
        extract_prop_declarations(script)
            .props
            .into_iter()
            .map(|p| p.name)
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
