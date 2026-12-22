//! Borrow page data for a rule without retaining a second set of Astro facts.

use std::num::NonZeroU32;

use super::{
    images::{ComponentImageSrc, ImageTagFact},
    Facts, ParseWarning,
};
use crate::facts::{ElementFact, FileFacts, Presence, StaticValue};

/// The rule-facing view borrows a single source of truth for each format.
/// Astro elements always come from the latest evaluated module.
#[derive(Clone, Copy)]
pub(crate) enum PageView<'a> {
    Markdown(&'a Facts),
    Astro(&'a FileFacts, &'a super::native::Metadata),
}

pub(crate) struct IslandView<'a> {
    pub(crate) component_name: &'a str,
    pub(crate) span: crate::Span,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) directive: Option<&'a str>,
}

/// A component image with statically known attributes. A spread can
/// supply any missing attribute, so these uses are omitted from both rules.
pub(crate) struct ComponentImageView<'a> {
    pub(crate) component: &'a str,
    pub(crate) literal_src: Option<&'a str>,
    pub(crate) has_alt: bool,
    pub(crate) has_dimensions: bool,
    pub(crate) span: crate::Span,
    pub(crate) line: Option<NonZeroU32>,
}

impl<'a> PageView<'a> {
    pub(crate) fn markdown(self) -> Option<&'a Facts> {
        match self {
            Self::Markdown(f) => Some(f),
            Self::Astro(..) => None,
        }
    }
    pub(crate) fn native(self) -> Option<&'a FileFacts> {
        match self {
            Self::Astro(f, _) => Some(f),
            Self::Markdown(_) => None,
        }
    }
    pub(crate) fn warnings(self) -> &'a [ParseWarning] {
        match self {
            Self::Astro(_, meta) => &meta.warnings,
            Self::Markdown(f) => &f.parse_warnings,
        }
    }
    fn native_images(self) -> impl Iterator<Item = (&'a FileFacts, &'a ElementFact)> {
        self.native().into_iter().flat_map(|f| {
            f.astro
                .iter()
                .flat_map(|a| &a.images)
                .map(move |&id| (f, &f.elements[id]))
        })
    }

    pub(crate) fn images(self) -> impl Iterator<Item = ImageTagFact> + 'a {
        let markdown = self
            .markdown()
            .into_iter()
            .flat_map(|f| f.images.iter().copied());
        let native = self
            .native_images()
            .filter(|(_, el)| el.name == "img")
            .map(|(f, el)| {
                let nonempty_alt = match el.value("alt") {
                    Some(StaticValue::String(s)) => Presence::known(!s.trim().is_empty()),
                    Some(StaticValue::Null | StaticValue::Boolean(_)) => Presence::Absent,
                    Some(StaticValue::Unknown(reason)) => Presence::Unknown(*reason),
                    _ => el.presence("alt"),
                };
                ImageTagFact {
                    width: el.presence("width"),
                    height: el.presence("height"),
                    nonempty_alt,
                    line: f.line(el.opening.start),
                    span: el.opening,
                }
            });
        markdown.chain(native)
    }

    pub(crate) fn component_images(self) -> impl Iterator<Item = ComponentImageView<'a>> + 'a {
        let markdown = self
            .markdown()
            .into_iter()
            .flat_map(|f| &f.component_images)
            .filter(|image| !image.has_spread)
            .map(|image| ComponentImageView {
                component: &image.component,
                literal_src: match &image.src {
                    ComponentImageSrc::Literal(s) => Some(s),
                    _ => None,
                },
                has_alt: image.has_alt,
                has_dimensions: image.has_infer_size || (image.has_width && image.has_height),
                line: image.line,
                span: image.span,
            });
        let native = self
            .native_images()
            .filter(|(_, el)| el.name != "img" && el.uncertainty.is_none())
            .map(|(f, el)| {
                let has = |name| !el.presence(name).report_missing(true);
                ComponentImageView {
                    component: &el.name,
                    literal_src: match el.value("src") {
                        Some(StaticValue::String(s)) => Some(s),
                        _ => None,
                    },
                    has_alt: has("alt"),
                    has_dimensions: has("inferSize") || (has("width") && has("height")),
                    line: f.line(el.opening.start),
                    span: el.opening,
                }
            });
        markdown.chain(native)
    }

    pub(crate) fn headings(self) -> impl Iterator<Item = (u8, Option<NonZeroU32>)> + 'a {
        let markdown = self
            .markdown()
            .into_iter()
            .flat_map(|f| f.headings.iter().map(|h| (h.level, h.line)));
        let native = self.native().into_iter().flat_map(|f| {
            f.astro
                .iter()
                .flat_map(|a| &a.headings)
                .map(move |h| (h.level, f.line(f.elements[h.element].opening.start)))
        });
        markdown.chain(native)
    }

    pub(crate) fn islands(self) -> impl Iterator<Item = IslandView<'a>> + 'a {
        let markdown = self.markdown().into_iter().flat_map(|f| {
            f.islands.iter().map(|i| IslandView {
                component_name: &i.component_name,
                span: i.span,
                line: i.line,
                directive: i
                    .client_directive
                    .as_ref()
                    .map(super::ClientDirective::suffix),
            })
        });
        let native = self.native().into_iter().flat_map(|f| {
            f.elements.iter().filter_map(move |e| {
                if super::template::TagKind::classify(&e.name)
                    != super::template::TagKind::ComponentCandidate
                {
                    return None;
                }
                let directive = e
                    .directives()
                    .find_map(|a| a.name.as_deref()?.strip_prefix("client:"));
                Some(IslandView {
                    component_name: &e.name,
                    span: e.opening,
                    line: f.line(e.opening.start),
                    directive,
                })
            })
        });
        markdown.chain(native)
    }
}
