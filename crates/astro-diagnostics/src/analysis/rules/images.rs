use crate::{
    analysis::{AnalysisContext, Rule, RuleKind},
    astro::{ComponentImageFact, ComponentImageSrc},
    fingerprint, Diagnostic, Severity,
};

pub(crate) struct ImageMissingDimensionsRule;
pub(crate) struct ImageMissingAltTextRule;

pub(crate) static IMAGE_MISSING_DIMENSIONS_RULE: ImageMissingDimensionsRule =
    ImageMissingDimensionsRule;
pub(crate) static IMAGE_MISSING_ALT_TEXT_RULE: ImageMissingAltTextRule = ImageMissingAltTextRule;

impl Rule for ImageMissingDimensionsRule {
    fn kind(&self) -> RuleKind {
        RuleKind::ImageMissingDimensions
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            for image in &entry.facts.images {
                if image.has_width && image.has_height {
                    continue;
                }

                let missing = match (image.has_width, image.has_height) {
                    (false, false) => "width and height",
                    (false, true) => "width",
                    (true, false) => "height",
                    (true, true) => unreachable!(),
                };

                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    severity: Severity::Warning,
                    path: Some(entry.file.relative_path.clone()),
                    line: image.line,
                    message: format!(
                        "`<img>` is missing {missing}; the browser cannot reserve \
                         layout space and the page will shift when the image loads (CLS)."
                    ),
                    help: Some(
                        "Add explicit `width` and `height` attributes in pixels \
                         (e.g. `width=\"640\" height=\"480\"`) so the browser can \
                         reserve the correct slot before the image arrives."
                            .into(),
                    ),
                    fingerprint: fingerprint::compute(
                        self.id(),
                        &entry.file.relative_path,
                        entry.source,
                        image.span,
                    ),
                });
            }

            for image in &entry.facts.component_images {
                // Only a string-literal `src` (public path / remote URL) lacks
                // intrinsic dimensions; imported assets infer them, spreads and
                // `inferSize` make the attributes unknowable — skip all those.
                if image.has_spread || image.has_infer_size || (image.has_width && image.has_height)
                {
                    continue;
                }
                let ComponentImageSrc::Literal(src) = &image.src else {
                    continue;
                };

                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    severity: Severity::Warning,
                    path: Some(entry.file.relative_path.clone()),
                    line: image.line,
                    message: format!(
                        "`<{}>` with a string `src` (\"{src}\") cannot infer dimensions; \
                         add explicit `width`/`height` (or `inferSize` for remote images).",
                        image.component
                    ),
                    help: Some(
                        "astro:assets only infers dimensions for imported assets. For \
                         `public/` paths or remote URLs, set `width` and `height`, or use \
                         `inferSize` on remote images."
                            .into(),
                    ),
                    fingerprint: fingerprint::compute(
                        self.id(),
                        &entry.file.relative_path,
                        entry.source,
                        image.span,
                    ),
                });
            }
        }

        diagnostics
    }
}

impl Rule for ImageMissingAltTextRule {
    fn kind(&self) -> RuleKind {
        RuleKind::ImageMissingAltText
    }

    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic> {
        let mut diagnostics = Vec::new();

        for entry in context.analyzed_files() {
            for image in &entry.facts.images {
                if image
                    .alt
                    .as_deref()
                    .is_some_and(|alt| !alt.trim().is_empty())
                {
                    continue;
                }

                diagnostics.push(Diagnostic {
                    rule: self.id().into(),
                    severity: Severity::Warning,
                    path: Some(entry.file.relative_path.clone()),
                    line: image.line,
                    message: "`<img>` is missing non-empty alt text.".into(),
                    help: Some(
                        "Add descriptive `alt` text for meaningful images; decorative image \
                         handling is not modeled yet."
                            .into(),
                    ),
                    fingerprint: fingerprint::compute(
                        self.id(),
                        &entry.file.relative_path,
                        entry.source,
                        image.span,
                    ),
                });
            }

            for image in &entry.facts.component_images {
                // `alt=""` is a valid decorative marker for astro:assets, so
                // only a fully absent `alt` is flagged; spreads may carry it.
                if image.has_spread || image.has_alt {
                    continue;
                }

                diagnostics.push(component_image_missing_alt(self.id(), &entry, image));
            }
        }

        diagnostics
    }
}

fn component_image_missing_alt(
    rule_id: &'static str,
    entry: &crate::analysis::AnalyzedFile<'_>,
    image: &ComponentImageFact,
) -> Diagnostic {
    Diagnostic {
        rule: rule_id.into(),
        severity: Severity::Warning,
        path: Some(entry.file.relative_path.clone()),
        line: image.line,
        message: format!(
            "`<{}>` is missing the required `alt` attribute (astro:assets fails \
             the build without it).",
            image.component
        ),
        help: Some("Add descriptive `alt` text, or `alt=\"\"` for a decorative image.".into()),
        fingerprint: fingerprint::compute(
            rule_id,
            &entry.file.relative_path,
            entry.source,
            image.span,
        ),
    }
}
