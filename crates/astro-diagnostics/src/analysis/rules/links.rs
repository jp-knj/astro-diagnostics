use rayon::prelude::*;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use crate::{
    analysis::{has_file_derived_route, AnalysisContext, AnalyzedFile},
    astro::{percent_decode, AnchorSet, AnchorVerdict, LinkFact, LinkTarget},
    Diagnostic, Severity,
};

pub(crate) fn broken_relative_link(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context.analyzed_files() {
        // Relative links resolve against the file tree, which only mirrors
        // the site's routes for files whose route derives from their path.
        if !has_file_derived_route(entry.file) {
            continue;
        }

        for link in &entry.facts.links {
            if !context.resolve_doc_link(&entry.file.relative_path, &link.target) {
                diagnostics.push(entry.diagnostic(
                    rule_id,
                    Severity::Error,
                    link.line,
                    link.span,
                    format!("Broken relative link to `{}`.", link.target),
                    "Update the link target or create the missing page.",
                ));
            }
        }
    }
}

pub(crate) fn broken_absolute_link(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for entry in context.markdown_files() {
        for link in &entry.facts.links {
            let LinkTarget::Absolute(target) = &link.target else {
                continue;
            };
            if context.resolve_absolute_link(&entry.file.relative_path, target) {
                continue;
            }

            diagnostics.push(entry.diagnostic(
                rule_id,
                // Warning (not Error like the relative rule): route
                // verification is newer and gated, keep the blast radius
                // small until it has real-world mileage.
                Severity::Warning,
                link.line,
                link.span,
                format!("Absolute link `{target}` does not match any page route."),
                "No file under src/pages produces this route. Fix the path, or \
                 silence with `<!-- astro-diagnostics-ignore broken-absolute-link -->` if it is \
                 served some other way.",
            ));
        }
    }
}

pub(crate) fn broken_link_fragment(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let sources: Vec<_> = context.markdown_files().collect();
    if sources.is_empty() {
        return;
    }
    // Filtered-out pages can still be targets. Build each anchor set lazily,
    // once across all workers, including the unverifiable (None) case.
    let anchors: HashMap<_, _> = context
        .all_files()
        .map(|entry| (entry.file.relative_path.as_path(), OnceLock::new()))
        .collect();
    let findings: Vec<_> = sources
        .par_iter()
        .flat_map_iter(|entry| {
            entry.facts.links.iter().filter_map(|link| {
                let (target_path, raw_fragment) = fragment_target(context, entry, link)?;
                let fragment = percent_decode(raw_fragment)?;
                if fragment.is_empty() {
                    return None;
                }
                let set = anchors
                    .get(target_path.as_path())?
                    .get_or_init(|| anchor_set_for(context, &target_path))
                    .as_ref()?;
                if set.verdict(&fragment) != AnchorVerdict::Missing {
                    return None;
                }
                Some(entry.diagnostic(
                    rule_id,
                    // Warning: slug reconstruction is newer than path
                    // verification — keep the blast radius small until it
                    // has real-world mileage.
                    Severity::Warning,
                    link.line,
                    link.span,
                    format!(
                        "Link fragment `#{fragment}` does not match any heading or \
                         anchor id in `{}`.",
                        target_path.display()
                    ),
                    "Fix the fragment or add the missing heading/id, or silence with \
                     `<!-- astro-diagnostics-ignore broken-link-fragment -->`.",
                ))
            })
        })
        .collect();
    diagnostics.extend(findings);
}

pub(crate) fn broken_built_link(
    context: &AnalysisContext<'_>,
    rule_id: &str,
    diagnostics: &mut Vec<Diagnostic>,
) {
    diagnostics.extend(
        context
            .built_sites()
            .iter()
            .flat_map(|site| site.diagnostics(rule_id))
            .filter(|diagnostic| {
                diagnostic
                    .path
                    .as_deref()
                    .is_none_or(|path| context.path_is_included(path))
            }),
    );
}

/// The workspace file a link's fragment points into, plus the raw fragment.
/// `None` when the link carries no checkable fragment: no `#`, an unresolvable
/// or non-markdown target (`.astro` headings get no generated ids), or a path
/// break that is `broken-relative-link`'s finding, not ours.
fn fragment_target<'l>(
    context: &AnalysisContext<'_>,
    entry: &AnalyzedFile<'_>,
    link: &'l LinkFact,
) -> Option<(PathBuf, &'l str)> {
    match &link.target {
        LinkTarget::Anchor(raw) => {
            let fragment = raw.trim_start_matches('#');
            Some((entry.file.relative_path.clone(), fragment))
        }
        LinkTarget::Relative(raw) => {
            let (path_part, fragment) = raw.split_once('#')?;
            let clean = path_part.split('?').next().unwrap_or(path_part);
            if clean.is_empty() {
                return None;
            }
            let target = context.resolve_relative_doc_path(&entry.file.relative_path, clean)?;
            let is_markdown = target
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext == "md" || ext == "mdx");
            is_markdown.then_some((target, fragment))
        }
        LinkTarget::Absolute(_) | LinkTarget::External(_) => None,
    }
}

/// `None` when the target's anchors can't be trusted: the parser had to
/// recover (headings may be incomplete) or the file wasn't fact-extracted.
fn anchor_set_for(context: &AnalysisContext<'_>, path: &Path) -> Option<AnchorSet> {
    let (facts, source) = context.file_facts(path)?;
    if !facts.parse_warnings.is_empty() {
        return None;
    }
    Some(AnchorSet::build(&facts.headings, source))
}
