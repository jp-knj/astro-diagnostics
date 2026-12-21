use astro_diagnostics::{
    analyze_file, analyze_workspace,
    facts::{Presence, Slot, StaticValue, UnknownReason},
};
use std::path::{Path, PathBuf};
fn app() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/astro-build")
}

#[test]
fn workspace_tracks_reexports_and_static_props() {
    let ws = analyze_workspace(&app()).unwrap();
    let path = Path::new("src/pages/index.astro");
    let f = ws.file(path).unwrap();
    assert!(f.issues.is_empty());
    let card = &f.elements[1];
    let target = ws.resolve(path, card.name_span).unwrap();
    assert_eq!(
        target.definition.path,
        Path::new("src/components/Card.astro")
    );
    assert_eq!(target.via.len(), 2);
    for hop in &target.via {
        assert_eq!(
            ws.resolve(&hop.path, hop.span).unwrap().definition,
            target.definition
        );
        assert!(ws.references_to(&target.definition).any(|r| r == hop));
    }
    assert_eq!(
        ws.resolve(&target.definition.path, target.definition.span)
            .unwrap()
            .definition,
        target.definition
    );
    assert_eq!(ws.callers(&target.definition).count(), 1);
    assert!(ws
        .references_to(&target.definition)
        .any(|l| l.span == card.name_span));
    let def = ws.file(&target.definition.path).unwrap();
    assert!(def.component.props[0].default.is_some());
    assert!(def.component.props[1].optional);
    assert!(matches!(
        def.astro.as_ref().unwrap().slots[0],
        Slot::Declaration { .. }
    ));
    assert_eq!(f.elements[2].parent, Some(card.id));
    assert_eq!(
        f.elements[2].value("href"),
        Some(&StaticValue::String("/guide/intro".into()))
    );
    let image = &f.elements[3];
    assert_eq!(
        image.value("width"),
        Some(&StaticValue::Number(40.0)),
        "{image:#?}"
    );
    assert_eq!(
        image.value("alt"),
        Some(&StaticValue::String("Example".into()))
    );
}

#[test]
fn unicode_component() {
    let source = "---\nimport 日本語 from './card';\n---\n<日本語 />";
    let f = analyze_file(Path::new("p.astro"), source).unwrap();
    assert_eq!(f.elements.len(), 1, "{f:#?}");
}

#[test]
fn uncertainty_does_not_erase_evidence() {
    let f = analyze_file(
        Path::new("a.astro"),
        r"---
const rest={};
const opts={ width: 10 };
opts.height=10;
---
<Card {...rest} />
<Card {...dynamic} title={user.name} />
<img {...opts} />
",
    )
    .unwrap();
    assert_eq!(f.elements[0].presence("title"), Presence::Absent);
    assert_eq!(f.elements[1].presence("title"), Presence::Present);
    assert!(matches!(
        f.elements[1].value("title"),
        Some(StaticValue::Unknown(_))
    ));
    assert!(matches!(
        f.elements[1].presence("other"),
        Presence::Unknown(_)
    ));
    assert_eq!(
        f.elements[2].presence("height"),
        Presence::Unknown(UnknownReason::MutatedOrEscaped)
    );
}

#[test]
#[ignore = "requires the pinned Astro build and reference.mjs"]
fn compare_static_output_with_astro() {
    use serde_json::{json, Value};
    let data = std::fs::read(std::env::var_os("ASTRO_REFERENCE").unwrap()).unwrap();
    let expected: Value = serde_json::from_slice(&data).unwrap();
    let ws = analyze_workspace(&app()).unwrap();
    let page = ws.file(Path::new("src/pages/index.astro")).unwrap();
    let astro = page.astro.as_ref().unwrap();
    let heading = &astro.headings[0];
    let owner = match astro.slots[0] {
        Slot::Assignment { owner: Some(i), .. } => &page.elements[i],
        _ => panic!("expected assigned slot"),
    };
    let target = ws.resolve(&page.path, owner.name_span).unwrap();
    let card = ws.file(&target.definition.path).unwrap();
    let body = card.astro.as_ref().unwrap();
    let slot = match body.slots[0] {
        Slot::Declaration { element, .. } => &card.elements[element],
        Slot::Assignment { .. } => panic!("expected slot"),
    };
    let link = &page.elements[astro.links[0]];
    let img = &page.elements[astro.images[0]];
    assert_eq!(link.value("slot"), slot.value("name"));
    let attr =
        |el: &astro_diagnostics::facts::ElementFact, name: &str| match el.value(name).unwrap() {
            StaticValue::String(s) => s.clone(),
            StaticValue::Number(n) => n.to_string(),
            v => panic!("unexpected value {v:?}"),
        };
    let result = json!([
        [page.elements[heading.element].name, heading.text],
        [
            card.elements[body.headings[0].element].name,
            attr(owner, "title")
        ],
        [
            link.name,
            card.elements[slot.parent.unwrap()].name,
            attr(link, "id"),
            attr(link, "href")
        ],
        [
            img.name,
            attr(img, "src"),
            attr(img, "alt"),
            attr(img, "width"),
            attr(img, "height")
        ]
    ]);
    assert_eq!(result, expected);
}

#[test]
fn scope_positions_blocks_and_directives() {
    use astro_diagnostics::facts::AttributeKind;
    let source = r#"---
import Card from './Card.astro';
const title = "東京";
---
<!-- astro-diagnostics-ignore unused-local-import -->
<section><Card {title} client:load class:list={["bold"]} />
{rows.map(Card => <Card title={Card.name} />)}</section>
<code is:raw>{title}</code>
<script>const title = "ignored"; console.log(title)</script>
<style>h1 { color: red }</style>"#
        .replace('\n', "\r\n");
    let file = analyze_file(Path::new("page.astro"), &source).unwrap();
    let astro = file.astro.as_ref().unwrap();
    assert!(file.issues.is_empty(), "{:?}", file.issues);
    assert_eq!(astro.suppressions.len(), 1);
    assert_eq!(astro.scripts.len(), 1);
    assert!(astro.scripts[0].isolated);
    assert_eq!(astro.styles[0].content.slice(&source), "h1 { color: red }");
    assert_eq!(file.elements[1].parent, Some(0));
    let card = &file.elements[1];
    assert_eq!(card.attributes[0].kind, AttributeKind::Shorthand);
    assert_eq!(
        card.value("title"),
        Some(&StaticValue::String("東京".into()))
    );
    assert_eq!(card.directives().count(), 2);
    assert_eq!(file.line(card.name_span.start).unwrap().get(), 6);
    let inner = &file.elements[2];
    assert_ne!(card.binding, inner.binding);
    assert_eq!(inner.expressions.len(), 1);
    assert_eq!(inner.opening.slice(&source), "<Card title={Card.name} />");
    assert_eq!(
        file.module
            .declarations
            .iter()
            .filter(|d| d.name == "title")
            .count(),
        2
    );
    assert!(file
        .module
        .references
        .iter()
        .all(|r| r.span.slice(&source) == r.name));
}

#[test]
fn isolated_files_and_recovery() {
    let src = "---\nconst x = ;\n---\n<img width={3} />";
    let f = analyze_file(Path::new("page.astro"), src).unwrap();
    assert_eq!(f.line(f.issues[0].span.start).unwrap().get(), 2);
    assert_eq!(
        f.elements[0].value("width"),
        Some(&StaticValue::Number(3.0))
    );
    assert!(analyze_file(Path::new("unknown.css"), "").is_err());
    let text = "---\nimport {props} from './not-read';\n---\n<Card {...props}/>";
    let f = analyze_file(Path::new("missing/entry.astro"), text).unwrap();
    assert_eq!(
        f.elements[0].presence("title"),
        Presence::Unknown(UnknownReason::Unresolved)
    );
}

#[test]
fn asset_bindings_and_shadowed_uses() {
    let src = r#"---
import { Image as Photo } from "astro:assets";
import * as Media from "astro:assets";
---
<Photo src="/a.png" />
{items.map(Photo => <Photo src="/b.png" />)}
<Media.Picture src="/c.png" />"#;
    let file = analyze_file(Path::new("page.astro"), src).unwrap();
    assert_eq!(file.elements.len(), 3);
    assert_eq!(file.astro.unwrap().images, [0, 2]);
}

#[test]
fn deterministic_analysis_on_different_thread_counts() {
    let run = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
            .install(|| {
                let ws = analyze_workspace(&app()).unwrap();
                ws.files().cloned().collect::<Vec<_>>()
            })
    };
    assert_eq!(run(1), run(4));
}

#[test]
fn namespace_and_uncertain_targets() {
    use astro_diagnostics::facts::InteractionKind;
    let ws = analyze_workspace(&app().parent().unwrap().join("fixtures/fact-graph")).unwrap();
    let path = Path::new("src/demo.astro");
    let page = ws.file(path).unwrap();
    let def = ws.resolve(path, page.elements[0].name_span).unwrap();
    let ui = ws.file(&def.definition.path).unwrap();
    assert_eq!(ws.callers(&def.definition).count(), 1);
    assert!(ui
        .component
        .interactions
        .iter()
        .all(|signal| signal.declaration == def.definition.span));
    assert_eq!(
        ui.component
            .interactions
            .iter()
            .map(|signal| signal.kind)
            .collect::<Vec<_>>(),
        [
            InteractionKind::Hook,
            InteractionKind::Event,
            InteractionKind::Browser
        ]
    );
    assert!(ws.resolve(path, page.elements[2].name_span).is_err());
    let div = &page.elements[3];
    assert_eq!(
        div.value("title"),
        Some(&StaticValue::String("Astro!".into()))
    );
    assert_eq!(
        div.value("data-a"),
        Some(&StaticValue::Unknown(UnknownReason::Ambiguous))
    );
    assert_eq!(
        div.value("data-b"),
        Some(&StaticValue::Unknown(UnknownReason::Cycle))
    );
    assert_eq!(
        div.value("data-c"),
        Some(&StaticValue::Unknown(UnknownReason::Ambiguous))
    );
    assert_eq!(div.value("data-d"), Some(&StaticValue::String("ts".into())));
    assert_eq!(
        div.value("data-e"),
        Some(&StaticValue::Unknown(UnknownReason::Unresolved))
    );
    let hidden = &page.module.imports.last().unwrap().bindings[0];
    assert!(hidden.type_only);
    assert!(ws.resolve(path, hidden.span).is_err());
}

#[test]
fn partial_props_and_directive_visibility() {
    let source = r"---
interface Props extends Base { title?: string }
const { title: heading = 'home', ...rest } = Astro.props;
---
<Card {...{ 'client:load': true }} />
";
    let f = analyze_file(Path::new("demo.astro"), source).unwrap();
    assert!(f.component.incomplete_props);
    let prop = &f.component.props[0];
    assert_eq!(prop.binding.unwrap().slice(source), "heading");
    assert_eq!(prop.default.unwrap().slice(source), "'home'");
    assert_eq!(f.elements[0].directives().count(), 0);
}

#[test]
fn bad_frontmatter_is_not_proof_of_a_missing_title() {
    let report = astro_diagnostics::check(&astro_diagnostics::CheckRequest {
        root: app().parent().unwrap().join("fixtures/facts-app"),
        options: astro_diagnostics::CheckOptions::default(),
    })
    .unwrap();
    let rules = report
        .diagnostics
        .iter()
        .filter(|d| {
            d.path
                .as_ref()
                .is_some_and(|p| p.ends_with("broken-frontmatter.mdx"))
        })
        .map(|d| d.rule.as_str())
        .collect::<Vec<_>>();
    assert_eq!(rules, ["parse-warning"]);
}

#[test]
fn nested_spreads_keep_keys_and_respect_override_order() {
    let source = r#"---
const partial = { width: 100, ...runtime, ["height"]: 50 };
const props = { ...partial, [key]: 1, title: 'known' };
---
<Card {...partial} />
<Card {...props} width={20} />
<img alt="first" {...partial} height={10} />
<div title={props.title} />
"#;
    let f = analyze_file(Path::new("partial.astro"), source).unwrap();
    assert!(f.issues.is_empty(), "{:?}", f.issues);
    let first = &f.elements[0];
    assert_eq!(first.presence("width"), Presence::Present);
    assert!(matches!(
        first.value("width"),
        Some(StaticValue::Unknown(_))
    ));
    assert_eq!(first.value("height"), Some(&StaticValue::Number(50.0)));
    assert!(matches!(first.presence("alt"), Presence::Unknown(_)));
    let second = &f.elements[1];
    assert_eq!(second.value("width"), Some(&StaticValue::Number(20.0)));
    assert!(matches!(
        second.value("height"),
        Some(StaticValue::Unknown(_))
    ));
    assert_eq!(second.origin("title").unwrap().slice(source), "{...props}");
    assert_eq!(
        second.value("title"),
        Some(&StaticValue::String("known".into()))
    );
    let img = &f.elements[2];
    assert_eq!(img.value("alt"), Some(&StaticValue::String("first".into())));
    assert_eq!(img.value("height"), Some(&StaticValue::Number(50.0)));
    assert_eq!(f.elements[3].value("title"), second.value("title"));
}

#[test]
fn inline_heading_expressions_and_local_bindings() {
    let source = r#"---
const title = "記事";
---
<h1>My <em>{title}</em> {2 + 1}</h1>
<h2 set:text={title} />
<h3>{getTitle()}</h3>
<h4><slot>Fallback</slot></h4>
<h5 set:html={title} />
"#;
    let f = analyze_file(Path::new("headings.astro"), source).unwrap();
    let headings = f
        .astro
        .as_ref()
        .unwrap()
        .headings
        .iter()
        .map(|h| h.text.as_deref())
        .collect::<Vec<_>>();
    assert_eq!(
        headings,
        [Some("My 記事 3"), Some("記事"), None, None, None]
    );
    let file = analyze_file(
        Path::new("component.tsx"),
        r#"
const title = "outer";
export function Label() {
    const title = "inner";
    return <span title={title} />;
}
"#,
    )
    .unwrap();
    assert_eq!(
        file.elements[0].value("title"),
        Some(&StaticValue::String("inner".into()))
    );
}

#[test]
fn namespace_reexports_resolve_components_and_values() {
    let ws = analyze_workspace(&app().parent().unwrap().join("fixtures/fact-graph")).unwrap();
    let f = ws.file(Path::new("src/namespaces.astro")).unwrap();
    let label = &f.elements[0];
    let resolution = ws.resolve(&f.path, label.name_span).unwrap();
    assert_eq!(resolution.definition.path, Path::new("src/ui.tsx"));
    assert_eq!(resolution.via.len(), 2);
    assert_eq!(resolution.via[1].path, Path::new("src/bundle.ts"));
    let astro = f.astro.as_ref().unwrap();
    assert_eq!(
        ws.value(&f.path, astro.expressions[0]),
        Some(&StaticValue::String("Astro".into()))
    );
    assert_eq!(label.value("text"), ws.value(&f.path, astro.expressions[0]));
}

#[test]
fn reverse_queries_preserve_path_order_and_skip_the_definition() {
    let ws = analyze_workspace(&app().parent().unwrap().join("fixtures/fact-graph")).unwrap();
    let path = Path::new("src/namespaces.astro");
    let label = &ws.file(path).unwrap().elements[0];
    let def = &ws.resolve(path, label.name_span).unwrap().definition;
    for _ in 0..2 {
        let callers = ws
            .callers(def)
            .map(|(file, element)| (file, element.name.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            callers,
            [
                (Path::new("src/demo.astro"), "UI.Label"),
                (path, "UI.Label")
            ]
        );
        let refs = ws.references_to(def).collect::<Vec<_>>();
        assert!(refs.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(!refs.contains(&def));
        assert!(refs
            .iter()
            .any(|r| r.path == path && r.span == label.name_span));
        assert!(refs
            .iter()
            .all(|r| &ws.resolve(&r.path, r.span).unwrap().definition == def));
    }
}
