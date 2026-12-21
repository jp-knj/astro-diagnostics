//! Resolve an Astro file's imports and their uses in one module scope.

use std::collections::BTreeSet;

use biome_js_parser::{parse, JsParserOptions};
use biome_js_semantic::{semantic_model, ReferencesExtensions, SemanticModelOptions};
use biome_js_syntax::{JsFileSource, JsIdentifierBinding, JsImport};
use biome_rowan::AstNode;

use super::ImportFact;
use crate::{
    astro::tree::{AttrValue, AttributeOrSpread, Node},
    span::Span,
};

pub(in crate::astro) struct ModuleImports {
    pub(in crate::astro) imports: Vec<ImportFact>,
    pub(in crate::astro) unused: BTreeSet<Box<str>>,
}

/// Keep the script verbatim so import spans still point into the original
/// frontmatter. Only executable parts of the template share its scope.
pub(in crate::astro) fn analyze(
    script: &str,
    source: &str,
    nodes: &[Node],
) -> Option<ModuleImports> {
    let mut module = script.to_owned();
    // A leading semicolon would attach to a final semicolonless import.
    module.push_str("\nvoid <>");
    append_template(&mut module, source, nodes)?;
    module.push_str("</>;");
    let parsed = parse(&module, JsFileSource::tsx(), JsParserOptions::default());
    if parsed.has_errors() {
        return None;
    }

    let model = semantic_model(&parsed.tree(), SemanticModelOptions::default());
    let mut imports = Vec::new();
    let mut unused = BTreeSet::new();
    for import in parsed.syntax().descendants().filter_map(JsImport::cast) {
        let range = import.syntax().text_trimmed_range();
        let span = Span::new(range.start().into(), range.end().into());
        if span.end > script.len() {
            return None;
        }
        let mut local_names = Vec::new();
        for binding in import
            .syntax()
            .descendants()
            .filter_map(JsIdentifierBinding::cast)
        {
            let token = binding.name_token().ok()?;
            let name = token.text_trimmed();
            if binding.all_references(&model).next().is_none() {
                unused.insert(name.into());
            }
            local_names.push(name.into());
        }
        imports.push(ImportFact {
            source: import.source_text().ok()?.text().into(),
            local_names,
            line: None,
            span,
        });
    }
    Some(ModuleImports { imports, unused })
}

// The tree carries original byte ranges even for masked template literals.
// Copy those slices so expressions inside backticks still count as references.
fn append_template(module: &mut String, source: &str, nodes: &[Node]) -> Option<()> {
    for node in nodes {
        match node {
            Node::Element(element) => {
                if element.name.starts_with(char::is_uppercase) || element.name.contains('.') {
                    append_expression(module, &element.name);
                }
                let mut raw = false;
                for attr in &element.attributes {
                    match attr {
                        AttributeOrSpread::Spread(slot) => {
                            append_expression(module, slot.span.slice(source));
                        }
                        AttributeOrSpread::Shorthand(slot) => {
                            module.push_str(slot.span.slice(source));
                        }
                        AttributeOrSpread::Attribute(attr) => {
                            raw |= attr.name.as_ref() == "is:raw";
                            if let AttrValue::Expression(slot) = &attr.value {
                                let value = slot.span.slice(source);
                                if value.starts_with('`') {
                                    append_expression(module, value);
                                } else {
                                    module.push_str(value);
                                }
                            }
                        }
                    }
                }
                if !raw {
                    append_template(module, source, &element.children)?;
                }
            }
            Node::Expression(slot) => module.push_str(slot.span.slice(source)),
            Node::Text(text) => {
                // A skipped opening delimiter leaves the rest of an unsupported
                // tag or expression as text. Its references may still be real.
                let before = &source[..text.span.start];
                if before.ends_with('{')
                    || (before.ends_with('<') && !text.content.starts_with(['>', '!']))
                {
                    return None;
                }
            }
            Node::Comment(_) => {}
        }
    }
    Some(())
}

fn append_expression(module: &mut String, expression: &str) {
    module.push('{');
    module.push_str(expression);
    module.push('}');
}

#[cfg(test)]
mod tests {
    use super::analyze;
    use crate::astro::tree::parse_template;

    #[test]
    fn template_literals_and_directive_expressions_share_the_frontmatter_scope() {
        let script = "import { color, count, raw } from './props';";
        let body = r"<div class=`text-${color}`></div>
            <script define:vars={{count}}>console.log(count)</script>
            <code is:raw>{raw}</code>";
        let (nodes, warnings) = parse_template(body);
        assert!(warnings.is_empty());
        let result = analyze(script, body, &nodes).unwrap();
        assert_eq!(result.unused, ["raw".into()].into());
    }

    #[test]
    fn import_spans_exclude_neighboring_code_and_synthetic_template() {
        let script = "// Café\r\nimport A from './A'; import B from './B' // note\r\n";
        let result = analyze(script, script, &[]).unwrap();
        assert_eq!(result.imports.len(), 2);
        assert_eq!(result.imports[0].span.slice(script), "import A from './A';");
        assert_eq!(result.imports[1].span.slice(script), "import B from './B'");
    }
}
