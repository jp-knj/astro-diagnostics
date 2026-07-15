use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{
    analysis::{has_file_derived_route, AnalysisContext, AnalyzedFile, Rule, RuleKind},
    astro::{percent_decode, AnchorSet, AnchorVerdict, LinkFact, LinkTarget},
    Diagnostic, Severity,
};

pub(crate) struct BrokenRelativeLinkRule;
pub(crate) struct BrokenAbsoluteLinkRule;
pub(crate) struct BrokenLinkFragmentRule;
pub(crate) struct BrokenBuiltLinkRule;

pub(crate) static BROKEN_RELATIVE_LINK_RULE: BrokenRelativeLinkRule = BrokenRelativeLinkRule;
pub(crate) static BROKEN_ABSOLUTE_LINK_RULE: BrokenAbsoluteLinkRule = BrokenAbsoluteLinkRule;
pub(crate) static BROKEN_LINK_FRAGMENT_RULE: BrokenLinkFragmentRule = BrokenLinkFragmentRule;
pub(crate) static BROKEN_BUILT_LINK_RULE: BrokenBuiltLinkRule = BrokenBuiltLinkRule;

impl Rule for BrokenRelativeLinkRule {
    fn kind(&self) -> RuleKind {
        RuleKind::BrokenRelativeLink
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            // Relative links resolve against the file tree, which only mirrors
            // the site's routes for files whose route derives from their path.
            if !has_file_derived_route(entry.file) {
                continue;
            }

            for link in &entry.facts.links {
                if !context.resolve_doc_link(&entry.file.relative_path, &link.target) {
                    diagnostics.push(entry.diagnostic(
                        self.id(),
                        Severity::Error,
                        link.line,
                        link.span,
                        format!("Broken relative link to `{}`.", link.target),
                        "Update the link target or create the missing page.",
                    ));
                }
            }
        }

        diagnostics
    }
}

impl Rule for BrokenAbsoluteLinkRule {
    fn kind(&self) -> RuleKind {
        RuleKind::BrokenAbsoluteLink
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.markdown_files() {
            for link in &entry.facts.links {
                let LinkTarget::Absolute(target) = &link.target else {
                    continue;
                };
                if context.resolve_absolute_link(&entry.file.relative_path, target) {
                    continue;
                }

                diagnostics.push(entry.diagnostic(
                    self.id(),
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

        diagnostics
    }
}

impl Rule for BrokenLinkFragmentRule {
    fn kind(&self) -> RuleKind {
        RuleKind::BrokenLinkFragment
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();
        // Anchor sets are built once per target file, shared across all the
        // source files that link into it. `None` caches "cannot verify this
        // target" (recovered parse, non-extracted file).
        let mut anchor_sets: BTreeMap<PathBuf, Option<AnchorSet>> = BTreeMap::new();

        for entry in context.markdown_files() {
            for link in &entry.facts.links {
                let Some((target_path, raw_fragment)) = fragment_target(context, &entry, link)
                else {
                    continue;
                };
                let Some(fragment) = percent_decode(raw_fragment) else {
                    continue;
                };
                if fragment.is_empty() {
                    continue;
                }

                let set = anchor_sets
                    .entry(target_path.clone())
                    .or_insert_with(|| anchor_set_for(context, &target_path));
                let Some(set) = set else {
                    continue;
                };

                if set.verdict(&fragment) == AnchorVerdict::Missing {
                    diagnostics.push(entry.diagnostic(
                        self.id(),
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
                    ));
                }
            }
        }

        diagnostics
    }
}

impl Rule for BrokenBuiltLinkRule {
    fn kind(&self) -> RuleKind {
        RuleKind::BrokenBuiltLink
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        context
            .built_sites()
            .iter()
            .flat_map(|site| site.diagnostics(self.id()))
            .filter(|diagnostic| {
                diagnostic
                    .path
                    .as_deref()
                    .is_none_or(|path| context.path_is_included(path))
            })
            .collect()
    }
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
