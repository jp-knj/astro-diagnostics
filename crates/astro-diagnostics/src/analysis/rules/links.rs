use crate::{
    analysis::{has_file_derived_route, AnalysisContext, Rule, RuleKind},
    astro::{LinkFact, LinkTarget},
    fingerprint,
    repo::{WorkspaceFile, WorkspaceFileKind},
    Diagnostic, Severity,
};

pub(crate) struct BrokenRelativeLinkRule;
pub(crate) struct BrokenAbsoluteLinkRule;

pub(crate) static BROKEN_RELATIVE_LINK_RULE: BrokenRelativeLinkRule = BrokenRelativeLinkRule;
pub(crate) static BROKEN_ABSOLUTE_LINK_RULE: BrokenAbsoluteLinkRule = BrokenAbsoluteLinkRule;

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
                    diagnostics.push(make_broken_link_diagnostic(
                        self.id(),
                        entry.file,
                        entry.source,
                        link,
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

        for entry in context.analyzed_files() {
            if !matches!(
                entry.file.kind,
                WorkspaceFileKind::Markdown | WorkspaceFileKind::Mdx
            ) {
                continue;
            }

            for link in &entry.facts.links {
                let LinkTarget::Absolute(target) = &link.target else {
                    continue;
                };
                if context.resolve_absolute_link(&entry.file.relative_path, target) {
                    continue;
                }

                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    // Warning (not Error like the relative rule): route
                    // verification is newer and gated, keep the blast radius
                    // small until it has real-world mileage.
                    severity: Severity::Warning,
                    path: Some(entry.file.relative_path.clone()),
                    line: link.line,
                    message: format!("Absolute link `{target}` does not match any page route."),
                    help: Some(
                        "No file under src/pages produces this route. Fix the path, or \
                         silence with `<!-- astro-diagnostics-ignore broken-absolute-link -->` if it is \
                         served some other way."
                            .into(),
                    ),
                    fingerprint: fingerprint::compute(
                        self.id(),
                        &entry.file.relative_path,
                        entry.source,
                        link.span,
                    ),
                });
            }
        }

        diagnostics
    }
}

fn make_broken_link_diagnostic(
    rule_id: &str,
    file: &WorkspaceFile,
    source: &str,
    link: &LinkFact,
) -> Diagnostic {
    Diagnostic {
        rule: rule_id.into(),
        severity: Severity::Error,
        path: Some(file.relative_path.clone()),
        line: link.line,
        message: format!("Broken relative link to `{}`.", link.target),
        help: Some("Update the link target or create the missing page.".into()),
        fingerprint: fingerprint::compute(rule_id, &file.relative_path, source, link.span),
    }
}
