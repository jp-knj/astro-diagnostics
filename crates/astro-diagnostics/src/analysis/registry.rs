//! Rule registry: the exhaustive set of shipped rules, keyed by stable id.

use crate::{Diagnostic, Error, RuleFilter, RuleId};

use super::{rules, AnalysisContext};

pub(crate) trait Rule: Sync {
    fn kind(&self) -> RuleKind;
    fn run(&self, context: &AnalysisContext<'_>) -> Vec<Diagnostic>;

    /// Stable rule id (CLI flags, JSON, fingerprints); defaulted from `kind()`.
    fn id(&self) -> &'static str {
        self.kind().id()
    }
}

/// Declares [`RuleKind`] from one entry per rule: the enum variant, `ALL`,
/// `id`, and `description` are generated together, so a rule cannot appear in
/// one and be silently missing from another. Adding a rule here without wiring
/// its singleton in [`rule_instance`] is a compile error (exhaustive match).
macro_rules! declare_rule_kinds {
    ($($variant:ident => $id:literal, $description:literal;)+) => {
        /// Every rule the analysis layer ships.
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(crate) enum RuleKind {
            $($variant,)+
        }

        impl RuleKind {
            pub(crate) const ALL: &'static [Self] = &[$(Self::$variant,)+];

            pub(crate) fn id(self) -> &'static str {
                match self {
                    $(Self::$variant => $id,)+
                }
            }

            pub(crate) fn description(self) -> &'static str {
                match self {
                    $(Self::$variant => $description,)+
                }
            }
        }
    };
}

declare_rule_kinds! {
    FrontmatterMissingTitle => "frontmatter-missing-title",
        "Content page is missing a `title` value in frontmatter.";
    BrokenRelativeLink => "broken-relative-link",
        "Markdown link points at a relative path that does not exist.";
    IslandWithoutClientDirective => "island-without-client-directive",
        "Imported JSX/TSX island is rendered without a `client:*` directive.";
    TooManyHydratedIslands => "too-many-hydrated-islands",
        "Page hydrates more islands than the recommended budget.";
    ClientLoadOveruse => "client-load-overuse",
        "Page uses `client:load` for more components than recommended; prefer \
         `client:idle` or `client:visible` where possible.";
    ImageMissingDimensions => "image-missing-dimensions",
        "`<img>` tag is missing explicit `width` and/or `height` attributes; \
         contributes to Cumulative Layout Shift (CLS).";
    OversizedFrontmatter => "oversized-frontmatter",
        "Content page frontmatter has grown past the recommended size.";
    UnusedLocalImport => "unused-local-import",
        "Local component/module import is never used in the file.";
    ImageMissingAltText => "image-missing-alt-text",
        "`<img>` tag is missing non-empty alt text.";
    HeadingLevelSkipped => "heading-level-skipped",
        "Heading hierarchy skips a level (for example h1 followed by h3).";
    DuplicateFrontmatterTitle => "duplicate-frontmatter-title",
        "Two or more pages share the same `title` value in frontmatter.";
    UnusedComponentProp => "unused-component-prop",
        "A component declares a prop that no call site in the workspace ever passes.";
    BrokenAbsoluteLink => "broken-absolute-link",
        "Absolute link does not match any statically known page route. Only \
         checked when the app's routes are fully enumerable (no content \
         collections, redirects, integrations, i18n, or base path).";
    BrokenLinkFragment => "broken-link-fragment",
        "Link fragment (`#…`) does not match any heading slug or explicit \
         anchor id in the target markdown page. Only reported when every \
         heading in the target could be confidently slugged.";
    BrokenBuiltLink => "broken-built-link",
        "Rendered internal link does not match a page, asset, or fragment in fresh Astro build output.";
    ParseRecoveryWarning => "parse-warning",
        "The parser recovered from malformed syntax (unclosed element, stray \
         closing tag, or invalid frontmatter); analysis of this file may be \
         incomplete.";
}

impl RuleKind {
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|kind| kind.id() == id)
    }
}

/// Singleton per rule kind; the exhaustive match makes missing wiring a compile error.
fn rule_instance(kind: RuleKind) -> &'static dyn Rule {
    match kind {
        RuleKind::FrontmatterMissingTitle => &rules::FRONTMATTER_MISSING_TITLE_RULE,
        RuleKind::BrokenRelativeLink => &rules::BROKEN_RELATIVE_LINK_RULE,
        RuleKind::IslandWithoutClientDirective => &rules::ISLAND_WITHOUT_CLIENT_DIRECTIVE_RULE,
        RuleKind::TooManyHydratedIslands => &rules::TOO_MANY_HYDRATED_ISLANDS_RULE,
        RuleKind::ClientLoadOveruse => &rules::CLIENT_LOAD_OVERUSE_RULE,
        RuleKind::ImageMissingDimensions => &rules::IMAGE_MISSING_DIMENSIONS_RULE,
        RuleKind::OversizedFrontmatter => &rules::OVERSIZED_FRONTMATTER_RULE,
        RuleKind::UnusedLocalImport => &rules::UNUSED_LOCAL_IMPORT_RULE,
        RuleKind::ImageMissingAltText => &rules::IMAGE_MISSING_ALT_TEXT_RULE,
        RuleKind::HeadingLevelSkipped => &rules::HEADING_LEVEL_SKIPPED_RULE,
        RuleKind::DuplicateFrontmatterTitle => &rules::DUPLICATE_FRONTMATTER_TITLE_RULE,
        RuleKind::UnusedComponentProp => &rules::UNUSED_COMPONENT_PROP_RULE,
        RuleKind::BrokenAbsoluteLink => &rules::BROKEN_ABSOLUTE_LINK_RULE,
        RuleKind::BrokenLinkFragment => &rules::BROKEN_LINK_FRAGMENT_RULE,
        RuleKind::BrokenBuiltLink => &rules::BROKEN_BUILT_LINK_RULE,
        RuleKind::ParseRecoveryWarning => &rules::PARSE_RECOVERY_WARNING_RULE,
    }
}

pub(super) fn selected_rules(filter: &RuleFilter) -> Result<Vec<&'static dyn Rule>, Error> {
    match filter {
        RuleFilter::All => Ok(RuleKind::ALL.iter().copied().map(rule_instance).collect()),
        RuleFilter::Only(rule_ids) => {
            let mut selected = Vec::with_capacity(rule_ids.len());
            for rule_id in rule_ids {
                selected.push(rule_instance(known_rule_kind(rule_id)?));
            }
            Ok(selected)
        }
        RuleFilter::AllExcept(rule_ids) => {
            let mut excluded = Vec::with_capacity(rule_ids.len());
            for rule_id in rule_ids {
                excluded.push(known_rule_kind(rule_id)?);
            }
            Ok(RuleKind::ALL
                .iter()
                .copied()
                .filter(|kind| !excluded.contains(kind))
                .map(rule_instance)
                .collect())
        }
    }
}

pub(super) fn known_rule_kind(rule_id: &RuleId) -> Result<RuleKind, Error> {
    RuleKind::from_id(rule_id.as_str())
        .ok_or_else(|| Error::Analysis(format!("Unknown rule id `{rule_id}`.")))
}

pub(crate) fn describe_rule(rule_id: &RuleId) -> &'static str {
    RuleKind::from_id(rule_id.as_str()).map_or("Unknown rule.", RuleKind::description)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_kind_ids_are_unique_and_well_formed() {
        use std::collections::BTreeSet;
        let ids: Vec<&'static str> = RuleKind::ALL.iter().copied().map(RuleKind::id).collect();
        let unique: BTreeSet<&str> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "rule ids must be unique: {ids:?}");
        for id in ids {
            assert!(
                id.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "rule id `{id}` must be lowercase-with-hyphens"
            );
            assert!(!id.is_empty());
        }
    }

    #[test]
    fn rule_kind_from_id_round_trips() {
        for kind in RuleKind::ALL.iter().copied() {
            assert_eq!(RuleKind::from_id(kind.id()), Some(kind));
        }
        assert_eq!(RuleKind::from_id("not-a-real-rule"), None);
    }

    #[test]
    fn rule_kind_descriptions_are_non_empty() {
        for kind in RuleKind::ALL.iter().copied() {
            assert!(
                !kind.description().is_empty(),
                "{kind:?} has empty description"
            );
        }
    }

    #[test]
    fn rule_instance_id_matches_rule_kind_id() {
        for kind in RuleKind::ALL.iter().copied() {
            assert_eq!(rule_instance(kind).id(), kind.id());
            assert_eq!(rule_instance(kind).kind(), kind);
        }
    }

    #[test]
    fn describe_rule_known_and_unknown() {
        assert_eq!(
            describe_rule(&RuleId::new("frontmatter-missing-title")),
            RuleKind::FrontmatterMissingTitle.description()
        );
        assert_eq!(describe_rule(&RuleId::new("not-a-rule")), "Unknown rule.");
    }
}
