//! Borrow evaluated Astro facts. Only syntax recovery and derived caches live beside the snapshot.
use super::*;
use crate::{facts::FileFacts, Span};

pub(crate) fn unused(f: &FileFacts) -> BTreeSet<Span> {
    let used = f
        .module
        .references
        .iter()
        .filter_map(|r| r.binding)
        .chain(f.elements.iter().filter_map(|e| e.binding))
        .collect::<BTreeSet<_>>();
    f.module
        .imports
        .iter()
        .flat_map(|i| &i.bindings)
        .filter(|b| {
            !used.contains(&b.span)
                && !f
                    .elements
                    .iter()
                    .any(|e| e.binding.is_none() && e.name == b.name)
        })
        .map(|b| b.span)
        .collect()
}

#[derive(Debug, Default)]
pub(crate) struct Metadata {
    pub(crate) warnings: Vec<ParseWarning>,
    pub(crate) suppressions: Vec<suppress::Suppression>,
    pub(crate) unused_imports: std::sync::OnceLock<BTreeSet<Span>>,
}

pub(super) fn metadata(source: &str, f: &FileFacts) -> Metadata {
    let astro = f.astro.as_ref().expect("Astro snapshot");
    let mut warnings = Vec::new();
    if let Some(issue) = f.issues.first() {
        let (_, _, body, front) = frontmatter::split_astro_frontmatter(source);
        warnings.extend(front);
        template::scan_template(&splice_masked_body(source, body), &mut warnings, |_| {});
        if warnings.is_empty() {
            warnings.push(ParseWarning::AstroSyntax {
                line: f.line(issue.span.start),
            });
        }
    }
    let suppressions = astro
        .suppressions
        .iter()
        .filter_map(|s| {
            suppress::comment(
                s.slice(source).strip_prefix("<!--")?.strip_suffix("-->")?,
                f.line(s.start),
            )
        })
        .collect();
    Metadata {
        warnings,
        suppressions,
        ..Metadata::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Error;
    use std::path::Path;

    fn parse(source: &str) -> Result<FileFacts, Error> {
        crate::analyze_file(Path::new("page.astro"), source)
    }

    #[test]
    fn template_literals_and_directive_expressions_share_the_frontmatter_scope() {
        let source = r"---
import { color, count, raw } from './props';
---
<div class=`text-${color}`></div>
<script define:vars={{count}}>console.log(count)</script>
<code is:raw>{raw}</code>";
        let unused = unused(&parse(source).unwrap());
        assert_eq!(unused.len(), 1);
        assert_eq!(unused.first().unwrap().slice(source), "raw");
    }

    #[test]
    fn import_spans_exclude_neighboring_code_and_template() {
        let source =
            "---\r\n// Café\r\nimport A from './A'; import B from './B' // note\r\n---\r\n";
        let result = parse(source).unwrap();
        assert_eq!(result.module.imports.len(), 2);
        assert_eq!(
            result.module.imports[0].span.slice(source),
            "import A from './A';"
        );
        assert_eq!(
            result.module.imports[1].span.slice(source),
            "import B from './B'"
        );
    }

    #[test]
    fn nested_jsx_keeps_coordinates_and_respects_parameter_scope() {
        let source = "---\nimport Row from './Row.astro'\n---\n{xs.map(x => <Row title={x} />)}{xs.map(Row => <Row />)}";
        let module = parse(source).unwrap();
        assert!(unused(&module).is_empty());
        assert_eq!(module.elements.len(), 2);
        assert_ne!(module.elements[0].binding, module.elements[1].binding);
        assert_eq!(
            module.elements[0].opening.slice(source),
            "<Row title={x} />"
        );
    }
}
