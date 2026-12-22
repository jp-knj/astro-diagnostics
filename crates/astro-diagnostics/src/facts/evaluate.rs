//! A small, closed expression language. No JavaScript is run by the analyzer.
use super::*;
use oxc_ast::ast::{Expression, ObjectPropertyKind, PropertyKey, PropertyKind};
use oxc_semantic::Scoping;
use oxc_syntax::operator::BinaryOperator;
use std::collections::BTreeSet;
use StaticValue::{Object, PartialObject, Unknown};
use UnknownReason::{Dynamic, Limit, Unresolved};

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Expr {
    Value(StaticValue),
    Ref(Span),
    Member(Box<Self>, String),
    Object(Vec<(Option<String>, Self)>),
    Add(Box<Self>, Box<Self>),
    Template(Vec<Self>),
    Heading(Vec<Self>),
}
impl Expr {
    pub(super) fn dynamic() -> Self {
        Self::Value(Unknown(Dynamic))
    }
    pub(super) fn lower(expr: &Expression<'_>, s: &Scoping) -> Self {
        Self::lower_inner(expr, s, 0)
    }
    fn lower_inner(expr: &Expression<'_>, s: &Scoping, depth: usize) -> Self {
        if depth >= 64 {
            return Self::Value(Unknown(Limit));
        }
        let lower = |e: &Expression<'_>| Self::lower_inner(e, s, depth + 1);
        let string = |v: &str| Self::Value(StaticValue::String(v.into()));
        match expr.get_inner_expression() {
            Expression::StringLiteral(l) => string(&l.value),
            Expression::NumericLiteral(l) => Self::Value(StaticValue::Number(l.value)),
            Expression::BooleanLiteral(l) => Self::Value(StaticValue::Boolean(l.value)),
            Expression::NullLiteral(_) => Self::Value(StaticValue::Null),
            Expression::Identifier(id) => id
                .reference_id
                .get()
                .and_then(|r| s.get_reference(r).symbol_id())
                .map_or_else(Self::dynamic, |sym| {
                    Self::Ref(extract::range(s.symbol_span(sym)))
                }),
            Expression::StaticMemberExpression(m) => {
                Self::Member(Box::new(lower(&m.object)), m.property.name.to_string())
            }
            Expression::ComputedMemberExpression(m) => {
                if let Expression::StringLiteral(key) = &m.expression {
                    Self::Member(Box::new(lower(&m.object)), key.value.to_string())
                } else {
                    Self::dynamic()
                }
            }
            Expression::BinaryExpression(b) if b.operator == BinaryOperator::Addition => {
                Self::Add(Box::new(lower(&b.left)), Box::new(lower(&b.right)))
            }
            Expression::TemplateLiteral(t) => {
                let mut parts = Vec::new();
                for (index, quasi) in t.quasis.iter().enumerate() {
                    let Some(cooked) = quasi.value.cooked else {
                        return Self::dynamic();
                    };
                    parts.push(string(&cooked));
                    if let Some(e) = t.expressions.get(index) {
                        parts.push(lower(e));
                    }
                }
                Self::Template(parts)
            }
            Expression::ObjectExpression(o) => {
                let mut entries = Vec::new();
                for item in &o.properties {
                    match item {
                        ObjectPropertyKind::ObjectProperty(p) => {
                            if p.computed && !matches!(p.key, PropertyKey::StringLiteral(_)) {
                                entries.push((None, Self::dynamic()));
                                continue;
                            }
                            let Some(key) = p.key.static_name() else {
                                entries.push((None, Self::dynamic()));
                                continue;
                            };
                            if key == "__proto__" && !p.computed && !p.shorthand && !p.method {
                                entries.push((None, Self::dynamic()));
                                continue;
                            }
                            let value = if p.kind == PropertyKind::Init && !p.method {
                                lower(&p.value)
                            } else {
                                Self::dynamic()
                            };
                            entries.push((Some(key.to_string()), value));
                        }
                        ObjectPropertyKind::SpreadProperty(p) => {
                            entries.push((None, lower(&p.argument)));
                        }
                    }
                }
                Self::Object(entries)
            }
            _ => Self::dynamic(),
        }
    }
    pub(super) fn members(&self, out: &mut BTreeSet<(Span, String)>) {
        match self {
            Self::Member(obj, key) => {
                if let Self::Ref(span) = **obj {
                    out.insert((span, key.clone()));
                } else {
                    obj.members(out);
                }
            }
            Self::Object(items) => {
                for (_, e) in items {
                    e.members(out);
                }
            }
            Self::Template(items) | Self::Heading(items) => {
                for e in items {
                    e.members(out);
                }
            }
            Self::Add(l, r) => {
                l.members(out);
                r.members(out);
            }
            _ => {}
        }
    }
}

pub(super) fn standalone(file: FileFacts) -> FileFacts {
    let mut analysis = WorkspaceAnalysis::from_files(vec![file]);
    workspace(&mut analysis);
    analysis.files.pop().unwrap()
}

type Site = (FileId, Span);

/// Number of references that can mutate or escape each resolved object.
/// Several consumers can contribute to the same definition through re-exports.
#[derive(Debug, Default)]
pub(super) struct EscapeIndex(BTreeMap<Site, usize>);

fn escape_sites(ws: &WorkspaceAnalysis, id: usize) -> impl Iterator<Item = Site> + '_ {
    ws.files[id]
        .module
        .references
        .iter()
        .filter(|r| !r.type_only && r.escapes_object)
        .filter_map(|r| r.binding)
        .map(move |span| match ws.links[id].targets.get(&span) {
            Some(Ok(r)) => (
                ws.index.id(&r.definition.path).expect("resolved module"),
                r.definition.span,
            ),
            _ => (FileId(id), span),
        })
}

pub(super) fn rebuild_escapes(ws: &mut WorkspaceAnalysis) {
    let mut counts = BTreeMap::new();
    for id in 0..ws.files.len() {
        for site in escape_sites(ws, id) {
            *counts.entry(site).or_default() += 1;
        }
    }
    ws.escapes = EscapeIndex(counts);
}

/// Subtract old edges before edits or relinking replace their bindings.
/// Apply the net change for a batch so moving an escape between consumers
/// does not transiently make the object safe to evaluate.
#[derive(Default)]
pub(super) struct EscapeChanges(BTreeMap<Site, isize>);

impl EscapeChanges {
    pub(super) fn remove(&mut self, ws: &WorkspaceAnalysis, id: usize) {
        for site in escape_sites(ws, id) {
            *self.0.entry(site).or_default() -= 1;
        }
    }

    pub(super) fn apply(
        mut self,
        ws: &mut WorkspaceAnalysis,
        relinked: &BTreeSet<usize>,
        reevaluate: &mut BTreeSet<usize>,
    ) {
        for &id in relinked {
            for site in escape_sites(ws, id) {
                *self.0.entry(site).or_default() += 1;
            }
        }
        for (site, delta) in self.0 {
            if delta == 0 {
                continue;
            }
            let counts = &mut ws.escapes.0;
            let old = counts.get(&site).copied().unwrap_or_default();
            let new = old
                .checked_add_signed(delta)
                .expect("balanced escape edges");
            if (old == 0) != (new == 0) {
                let (file, _) = site;
                reevaluate.insert(file.0);
            }
            if new == 0 {
                counts.remove(&site);
            } else {
                counts.insert(site, new);
            }
        }
    }
}

pub(super) fn workspace(ws: &mut WorkspaceAnalysis) {
    rebuild_escapes(ws);
    selected(ws, &vec![true; ws.files.len()]);
}

#[test]
fn matches_lean_escape_batches() {
    fn writer(name: &str, count: usize) -> FileFacts {
        let assignments = "obj.x = 1;\n".repeat(count);
        analyze_file(
            Path::new(name),
            &format!("import {{obj}} from './data';\n{assignments}"),
        )
        .unwrap()
    }

    let workspace = crate::repo::Workspace {
        root: std::env::current_dir().unwrap(),
        apps: vec![],
    };
    let mut cases = 0;
    for line in include_str!("incremental.txt")
        .lines()
        .filter_map(|l| l.strip_prefix("escape "))
    {
        let (inputs, dirty) = line.rsplit_once(' ').unwrap();
        let [kept, removed, added, expected]: [usize; 4] = inputs
            .split_whitespace()
            .map(|n| n.parse().unwrap())
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let data = analyze_file(Path::new("data.ts"), "export const obj = {};").unwrap();
        let site = (FileId(0), data.module.declarations[0].span);
        let mut ws = WorkspaceAnalysis::from_files(vec![
            data,
            writer("keep.ts", kept),
            writer("replace.ts", removed),
        ]);
        ws.relink(&workspace, std::iter::empty(), 0..3);
        rebuild_escapes(&mut ws);
        assert_eq!(
            ws.escapes.0.get(&site).copied().unwrap_or(0),
            kept + removed
        );
        let mut changes = EscapeChanges::default();
        changes.remove(&ws, 2);
        ws.files[2] = writer("replace.ts", added);
        ws.relink(&workspace, std::iter::empty(), std::iter::once(2));
        let mut affected = BTreeSet::new();
        changes.apply(&mut ws, &BTreeSet::from([2]), &mut affected);
        assert_eq!(
            ws.escapes.0.get(&site),
            (expected > 0).then_some(&expected),
            "{line}"
        );
        assert_eq!(
            affected.contains(&0),
            dirty.parse::<bool>().unwrap(),
            "{line}"
        );
        let incremental = ws.escapes.0.clone();
        rebuild_escapes(&mut ws);
        assert_eq!(incremental, ws.escapes.0, "{line}");
        cases += 1;
    }
    assert_eq!(cases, 27);
}

pub(super) fn selected(ws: &mut WorkspaceAnalysis, dirty: &[bool]) {
    let mut evaluator = Evaluator {
        dirty,
        ws,
        visiting: BTreeSet::new(),
        cache: ws.files.iter().map(|_| BTreeMap::new()).collect(),
    };
    let mut changed_count = 0;
    for (id, file) in ws.files.iter().enumerate() {
        if !dirty[id] {
            continue;
        }
        changed_count += 1;
        for &span in ws.recipes[id].keys() {
            // Top-level results are consumed by assemble, so populate the
            // cache without cloning the complete value for a discarded return.
            if !evaluator.cache[id].contains_key(&span) {
                evaluator.populate(id, span, 0).expect("root recipe");
            }
        }
        for binding in file
            .module
            .imports
            .iter()
            .flat_map(|i| &i.bindings)
            .filter(|b| !b.type_only)
        {
            let result = evaluator.reference(id, binding.span, 0);
            evaluator.cache[id].insert(binding.span, result);
        }
    }
    let cache = evaluator.cache;
    let finish = |((f, values), &changed): ((&mut FileFacts, _), &bool)| {
        if changed {
            f.values = values;
            assemble(f);
        }
    };
    // Keep recursive evaluation in source order (cycles and depth limits).
    // Once all values are fixed, rendering attributes is file-local.
    if parallel_batch(changed_count) {
        use rayon::prelude::*;
        ws.files
            .par_iter_mut()
            .zip(cache)
            .zip(dirty)
            .for_each(finish);
    } else {
        ws.files.iter_mut().zip(cache).zip(dirty).for_each(finish);
    }
}

struct Evaluator<'a> {
    ws: &'a WorkspaceAnalysis,
    dirty: &'a [bool],
    visiting: BTreeSet<(usize, Span)>,
    cache: Vec<BTreeMap<Span, StaticValue>>,
}

impl Evaluator<'_> {
    fn reference(&mut self, file: usize, span: Span, depth: usize) -> StaticValue {
        match self.ws.links[file].targets.get(&span) {
            Some(Ok(r))
                if r.definition.span != span || r.definition.path != self.ws.files[file].path =>
            {
                self.value(
                    self.ws
                        .index
                        .module(&r.definition.path)
                        .expect("resolved module"),
                    r.definition.span,
                    depth + 1,
                )
            }
            Some(Err(reason)) => Unknown(*reason),
            _ => self.value(file, span, depth + 1),
        }
    }
    fn value(&mut self, file: usize, span: Span, depth: usize) -> StaticValue {
        if !self.dirty[file] {
            return self.ws.files[file]
                .values
                .get(&span)
                .cloned()
                .unwrap_or(Unknown(Unresolved));
        }
        if let Some(value) = self.cache[file].get(&span) {
            return value.clone();
        }
        match self.populate(file, span, depth) {
            Ok(()) => self.cache[file][&span].clone(),
            Err(reason) => Unknown(reason),
        }
    }
    fn populate(&mut self, file: usize, span: Span, depth: usize) -> Result<(), UnknownReason> {
        if depth > 64 {
            return Err(Limit);
        }
        // A lookup from another module must not add a synthetic value to
        // this file. Explicit import values are recorded separately.
        let expr = self.ws.recipes[file].get(&span).ok_or(Unresolved)?;
        let site = (file, span);
        if !self.visiting.insert(site) {
            return Err(UnknownReason::Cycle);
        }
        let mut result = self.expr(file, expr, depth);
        if matches!(result, Object(_) | PartialObject { .. })
            && self.ws.escapes.0.contains_key(&(FileId(file), span))
        {
            result = Unknown(UnknownReason::MutatedOrEscaped);
        }
        self.visiting.remove(&site);
        self.cache[file].insert(span, result);
        Ok(())
    }
    fn expr(&mut self, file: usize, expr: &Expr, depth: usize) -> StaticValue {
        if depth > 64 {
            return Unknown(Limit);
        }
        let next = depth + 1;
        match expr {
            Expr::Value(v) => v.clone(),
            Expr::Ref(span) => self.reference(file, *span, depth),
            Expr::Member(obj, key) => {
                if let Expr::Ref(binding) = **obj {
                    if let Some(target) = self.ws.links[file]
                        .members
                        .get(&binding)
                        .and_then(|m| m.get(key))
                    {
                        return match target {
                            Ok(r) => self.value(
                                self.ws
                                    .index
                                    .module(&r.definition.path)
                                    .expect("resolved module"),
                                r.definition.span,
                                next,
                            ),
                            Err(reason) => Unknown(*reason),
                        };
                    }
                }
                match self.expr(file, obj, next) {
                    Object(mut entries) => entries.remove(key).unwrap_or(Unknown(Unresolved)),
                    PartialObject {
                        mut properties,
                        unknown,
                    } => properties.remove(key).unwrap_or(Unknown(unknown)),
                    Unknown(r) => Unknown(r),
                    _ => Unknown(Dynamic),
                }
            }
            Expr::Object(items) => {
                let mut out = BTreeMap::new();
                let mut uncertainty = None;
                let mut length = 0;
                for (key, value) in items {
                    let v = self.expr(file, value, next);
                    length += weight(&v);
                    if length > 65536 {
                        return Unknown(Limit);
                    }
                    if let Some(name) = key {
                        out.insert(name.clone(), v);
                    } else {
                        let (entries, unknown) = spread(v);
                        if let Some(reason) = unknown {
                            uncertainty = Some(reason);
                            for previous in out.values_mut() {
                                *previous = Unknown(reason);
                            }
                        }
                        out.extend(entries);
                    }
                }
                match uncertainty {
                    Some(unknown) => PartialObject {
                        properties: out,
                        unknown,
                    },
                    None => Object(out),
                }
            }
            Expr::Add(left, right) => {
                let a = self.expr(file, left, next);
                let b = self.expr(file, right, next);
                match (&a, &b) {
                    (StaticValue::String(_), _) | (_, StaticValue::String(_)) => {
                        concatenate([a, b])
                    }
                    (StaticValue::Number(x), StaticValue::Number(y)) => StaticValue::Number(x + y),
                    (Unknown(r), _) | (_, Unknown(r)) => Unknown(*r),
                    _ => Unknown(Dynamic),
                }
            }
            Expr::Heading(parts) => {
                concatenate(parts.iter().map(|item| match self.expr(file, item, next) {
                    StaticValue::Null | StaticValue::Boolean(_) => {
                        StaticValue::String(String::new())
                    }
                    v => v,
                }))
            }
            Expr::Template(parts) => {
                concatenate(parts.iter().map(|item| self.expr(file, item, next)))
            }
        }
    }
}
fn spread(value: StaticValue) -> (BTreeMap<String, StaticValue>, Option<UnknownReason>) {
    match value {
        Object(properties) => (properties, None),
        PartialObject {
            properties,
            unknown,
        } => (properties, Some(unknown)),
        Unknown(reason) => (BTreeMap::new(), Some(reason)),
        StaticValue::Null | StaticValue::Boolean(_) | StaticValue::Number(_) => {
            (BTreeMap::new(), None)
        }
        StaticValue::String(_) => (BTreeMap::new(), Some(Dynamic)),
    }
}

fn weight(value: &StaticValue) -> usize {
    match value {
        Object(items)
        | PartialObject {
            properties: items, ..
        } => {
            1 + items
                .iter()
                .map(|(k, v)| k.len() + weight(v))
                .sum::<usize>()
        }
        StaticValue::String(s) => 1 + s.len(),
        _ => 1,
    }
}
fn concatenate(items: impl IntoIterator<Item = StaticValue>) -> StaticValue {
    let mut text = String::new();
    for value in items {
        match value {
            StaticValue::String(s) => text.push_str(&s),
            StaticValue::Number(n) if n.fract() == 0.0 && n.abs() < 1e21 => {
                text.push_str(&if n == 0.0 { "0".into() } else { n.to_string() });
            }
            StaticValue::Boolean(b) => text.push_str(if b { "true" } else { "false" }),
            StaticValue::Null => text.push_str("null"),
            Unknown(reason) => return Unknown(reason),
            _ => return Unknown(Dynamic),
        }
        if text.len() > 65536 {
            return Unknown(Limit);
        }
    }
    StaticValue::String(text)
}

fn assemble(file: &mut FileFacts) {
    if let Some(astro) = &mut file.astro {
        astro.images.clear();
        astro.links.clear();
        astro.ids.clear();
    }
    for el in &mut file.elements {
        el.effective.clear();
        el.origins.clear();
        el.uncertainty = None;
        // Astro renders duplicate HTML attributes literally. HTML parsing keeps
        // the first occurrence, whereas JSX/component props use the last one.
        let html = file.astro.is_some() && el.name.starts_with(char::is_lowercase);
        for attr in &el.attributes {
            let value = file.values.get(&attr.span).unwrap_or(&Unknown(Dynamic));
            let (properties, unknown) = if attr.name.is_some() {
                (BTreeMap::new(), None)
            } else {
                spread(value.clone())
            };
            if let Some(reason) = unknown.filter(|_| !html) {
                el.origins.clear();
                for v in el.effective.values_mut() {
                    *v = Unknown(reason);
                }
            }
            let mut assign = |name: String, value: StaticValue| {
                if html && el.effective.contains_key(&name) {
                    return;
                }
                if let Some(reason) = el.uncertainty.filter(|_| html) {
                    el.effective.insert(name, Unknown(reason));
                } else {
                    el.origins.insert(name.clone(), attr.span);
                    el.effective.insert(name, value);
                }
            };
            if let Some(name) = &attr.name {
                assign(name.clone(), value.clone());
            } else {
                for (name, value) in properties {
                    assign(name, value);
                }
            }
            el.uncertainty = unknown.or(el.uncertainty);
        }
        if file
            .issues
            .iter()
            .any(|issue| issue.span.start >= el.opening.start && issue.span.start < el.opening.end)
        {
            el.uncertainty = Some(UnknownReason::Syntax);
        }
        if let Some(astro) = &mut file.astro {
            if el.name == "img"
                || file.module.imports.iter().any(|i| {
                    i.source == "astro:assets"
                        && i.bindings.iter().any(|b| {
                            !b.type_only
                                && Some(b.span) == el.binding
                                && (matches!(b.exported.as_str(), "Image" | "Picture")
                                    || (b.exported == "*"
                                        && matches!(
                                            el.name.split_once('.'),
                                            Some((_, "Image" | "Picture"))
                                        )))
                        })
                })
            {
                astro.images.push(el.id);
            }
            if el.effective.contains_key("href") || el.effective.contains_key("link") {
                astro.links.push(el.id);
            }
            if el.effective.contains_key("id") {
                astro.ids.push(el.id);
            }
        }
    }
    if let Some(astro) = &mut file.astro {
        for heading in &mut astro.headings {
            let el = &file.elements[heading.element];
            let value = if el
                .directives()
                .any(|a| a.name.as_deref() == Some("set:text"))
            {
                el.value("set:text")
            } else {
                file.values.get(&el.span)
            };
            heading.text = None;
            if let Some(StaticValue::String(s)) = value {
                heading.text = Some(s.split_whitespace().collect::<Vec<_>>().join(" "));
            }
        }
    }
}
