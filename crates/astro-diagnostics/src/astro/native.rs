//! Project the public snapshot into the rule inputs shared with Markdown.
use super::{
    images::{ComponentImageFact, ImageTagFact},
    imports::ImportFact,
    islands::IslandUse,
    *,
};
use crate::{
    facts::{FileFacts, Presence, StaticValue},
    repo::{App, WorkspaceFile},
};

fn unused(f: &FileFacts) -> BTreeSet<Box<str>> {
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
        .map(|b| b.name.as_str().into())
        .collect()
}

pub(crate) fn project(app: &App, file: &WorkspaceFile, source: &str, f: &FileFacts) -> Facts {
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
    let imports = imports(f);
    let headings = astro
        .headings
        .iter()
        .map(|h| HeadingFact {
            start: f.elements[h.element].opening.start,
            level: h.level,
            text: h.text.as_deref().unwrap_or_default().into(),
            dynamic: h.text.is_none(),
            line: f.line(f.elements[h.element].opening.start),
        })
        .collect();
    let islands = f
        .elements
        .iter()
        .filter(|e| template::TagKind::classify(&e.name) == template::TagKind::ComponentCandidate)
        .map(|e| IslandUse {
            component_name: e.name.as_str().into(),
            client_directive: e
                .directives()
                .find_map(|a| ClientDirective::from_attribute_name(a.name.as_deref()?)),
            span: e.opening,
            line: f.line(e.opening.start),
        })
        .collect();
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
    let links = links(f, astro);
    let (images, component_images) = images(f, astro);
    Facts {
        frontmatter: BTreeMap::new(),
        frontmatter_non_empty_lines: 0,
        imports,
        unused_imports: unused(f).into(),
        anchors: std::sync::OnceLock::new(),
        headings,
        islands,
        links,
        images,
        component_images,
        mdx_calls: vec![],
        prop_declarations: PropDeclarations {
            props: f.component.props.clone(),
            bail: f.component.incomplete_props || !f.server_complete(),
        },
        slug: derive_slug(app, file),
        parse_warnings: warnings,
        suppressions,
    }
}

fn imports(f: &FileFacts) -> Vec<ImportFact> {
    f.module
        .imports
        .iter()
        .map(|i| ImportFact {
            span: i.span,
            line: f.line(i.span.start),
            source: i.source.as_str().into(),
            local_names: i.bindings.iter().map(|b| b.name.as_str().into()).collect(),
        })
        .collect()
}
fn links(f: &FileFacts, astro: &crate::facts::AstroFacts) -> Vec<LinkFact> {
    let mut links = vec![];
    for &id in &astro.links {
        let el = &f.elements[id];
        for name in ["href", "link"] {
            if let Some(StaticValue::String(target)) = el.value(name) {
                if target.trim().is_empty() {
                    continue;
                }
                let span = el.origin(name).unwrap_or(el.opening);
                links.push(LinkFact {
                    target: LinkTarget::classify(target),
                    line: f.line(span.start),
                    span,
                });
            }
        }
    }

    links
}
fn images(
    f: &FileFacts,
    astro: &crate::facts::AstroFacts,
) -> (Vec<ImageTagFact>, Vec<ComponentImageFact>) {
    let mut images = vec![];
    let mut component_images = vec![];
    for &id in &astro.images {
        let el = &f.elements[id];
        let span = el.opening;
        let line = f.line(span.start);
        if el.name == "img" {
            let nonempty_alt = match el.value("alt") {
                Some(StaticValue::String(s)) => Presence::known(!s.trim().is_empty()),
                Some(StaticValue::Null | StaticValue::Boolean(_)) => Presence::Absent,
                Some(StaticValue::Unknown(reason)) => Presence::Unknown(*reason),
                _ => el.presence("alt"),
            };
            images.push(ImageTagFact {
                width: el.presence("width"),
                height: el.presence("height"),
                nonempty_alt,
                line,
                span,
            });
        } else {
            let has = |name| !el.presence(name).report_missing(true);
            let src = match el.value("src") {
                Some(StaticValue::String(s)) => ComponentImageSrc::Literal(s.as_str().into()),
                None => ComponentImageSrc::Missing,
                _ => ComponentImageSrc::Expression,
            };
            component_images.push(ComponentImageFact {
                component: el.name.as_str().into(),
                has_width: has("width"),
                has_height: has("height"),
                has_alt: has("alt"),
                has_infer_size: has("inferSize"),
                has_spread: el.uncertainty.is_some(),
                src,
                line,
                span,
            });
        }
    }

    (images, component_images)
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
        assert_eq!(unused(&parse(source).unwrap()), ["raw".into()].into());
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
