//! Rule registry: the exhaustive set of shipped rules, keyed by stable id.

use crate::{Diagnostic, Error, RuleFilter, RuleId};

use super::{rules, AnalysisContext};
use crate::astro::{
    FactKind,
    FactKind::{
        BuiltSite, Frontmatter, Headings, Images, Imports, Interactivity, Islands, Links, Props,
        References, Routes, Warnings,
    },
    Needs,
};

pub(crate) struct Selection {
    pub(super) rules: Vec<&'static Rule>,
    pub(crate) needs: Needs,
}

pub(crate) fn select(filter: &RuleFilter) -> Result<Selection, Error> {
    let rules = selected_rules(filter)?;
    let needs = rules.iter().flat_map(|r| r.needs.iter().copied()).collect();
    Ok(Selection { rules, needs })
}

pub(super) struct Rule {
    needs: &'static [FactKind],
    pub(super) id: &'static str,
    description: &'static str,
    pub(super) check: fn(&AnalysisContext<'_>, &str, &mut Vec<Diagnostic>),
}

pub(super) const BROKEN_BUILT_LINK: &str = "broken-built-link";

static RULES: &[Rule] = &[
    Rule {
        id: "frontmatter-missing-title",
        needs: &[Frontmatter],
        description: "Content page is missing a `title` value in frontmatter.",
        check: rules::frontmatter::frontmatter_missing_title,
    },
    Rule {
        id: "broken-relative-link",
        needs: &[Links],
        description: "Markdown link points at a relative path that does not exist.",
        check: rules::links::broken_relative_link,
    },
    Rule {
        id: "island-without-client-directive",
        needs: &[Islands, Imports, Interactivity],
        description: "Imported JSX/TSX island is rendered without a `client:*` directive.",
        check: rules::islands::island_without_client_directive,
    },
    Rule {
        id: "too-many-hydrated-islands",
        needs: &[Islands],
        description: "Page hydrates more islands than the recommended budget.",
        check: rules::islands::too_many_hydrated_islands,
    },
    Rule {
        id: "client-load-overuse",
        needs: &[Islands],
        description: "Page uses `client:load` for more components than recommended; prefer \
            `client:idle` or `client:visible` where possible.",
        check: rules::islands::client_load_overuse,
    },
    Rule {
        id: "image-missing-dimensions",
        needs: &[Images, Imports],
        description: "`<img>` tag is missing explicit `width` and/or `height` attributes; \
            contributes to Cumulative Layout Shift (CLS).",
        check: rules::images::image_missing_dimensions,
    },
    Rule {
        id: "oversized-frontmatter",
        needs: &[Frontmatter],
        description: "Content page frontmatter has grown past the recommended size.",
        check: rules::frontmatter::oversized_frontmatter,
    },
    Rule {
        id: "unused-local-import",
        needs: &[Imports, References],
        description: "Local component/module import is never used in the file.",
        check: rules::imports::unused_local_import,
    },
    Rule {
        id: "image-missing-alt-text",
        needs: &[Images, Imports],
        description: "`<img>` tag is missing non-empty alt text.",
        check: rules::images::image_missing_alt_text,
    },
    Rule {
        id: "heading-level-skipped",
        needs: &[Headings],
        description: "Heading hierarchy skips a level (for example h1 followed by h3).",
        check: rules::headings::heading_level_skipped,
    },
    Rule {
        id: "duplicate-frontmatter-title",
        needs: &[Frontmatter],
        description: "Two or more pages share the same `title` value in frontmatter.",
        check: rules::frontmatter::duplicate_frontmatter_title,
    },
    Rule {
        id: "unused-component-prop",
        needs: &[Props, Imports, Islands],
        description: "A component declares a prop that no call site in the workspace ever passes.",
        check: rules::component_props::unused_component_prop,
    },
    Rule {
        id: "broken-absolute-link",
        needs: &[Links, Routes],
        description: "Absolute link does not match any statically known page route. Only \
            checked when the app's routes are fully enumerable (no content \
            collections, redirects, integrations, i18n, or base path).",
        check: rules::links::broken_absolute_link,
    },
    Rule {
        id: "broken-link-fragment",
        needs: &[Links, Headings, Warnings],
        description: "Link fragment (`#…`) does not match any heading slug or explicit \
            anchor id in the target markdown page. Only reported when every \
            heading in the target could be confidently slugged.",
        check: rules::links::broken_link_fragment,
    },
    Rule {
        id: BROKEN_BUILT_LINK,
        needs: &[BuiltSite],
        description: "Rendered internal link does not match a page, asset, or fragment in \
            fresh Astro build output.",
        check: rules::links::broken_built_link,
    },
    Rule {
        id: "parse-warning",
        needs: &[Warnings],
        description: "The parser recovered from malformed syntax (unclosed element, stray \
            closing tag, or invalid frontmatter); analysis of this file may be \
            incomplete.",
        check: rules::parse_warnings::parse_recovery_warning,
    },
];

pub(super) fn selected_rules(filter: &RuleFilter) -> Result<Vec<&'static Rule>, Error> {
    match filter {
        RuleFilter::All => Ok(RULES.iter().collect()),
        RuleFilter::Only(ids) => ids.iter().map(known_rule).collect(),
        RuleFilter::AllExcept(ids) => {
            let mut selected: Vec<_> = RULES.iter().collect();
            for id in ids {
                let excluded = known_rule(id)?;
                selected.retain(|rule| rule.id != excluded.id);
            }
            Ok(selected)
        }
    }
}

pub(super) fn known_rule(id: &RuleId) -> Result<&'static Rule, Error> {
    RULES
        .iter()
        .find(|rule| rule.id == id.as_str())
        .ok_or_else(|| Error::Analysis(format!("Unknown rule id `{id}`.")))
}

pub(crate) fn describe_rule(id: &RuleId) -> &'static str {
    known_rule(id).map_or("Unknown rule.", |rule| rule.description)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn rule_ids_are_unique_and_well_formed() {
        let mut seen = BTreeSet::new();
        for rule in RULES {
            let id = rule.id;
            assert!(seen.insert(id), "duplicate rule id {id}");
            assert!(!id.is_empty());
            assert!(id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'));
        }
    }

    #[test]
    fn descriptions_are_available_by_id() {
        for rule in RULES {
            assert!(!rule.description.is_empty());
            assert_eq!(describe_rule(&RuleId::new(rule.id)), rule.description);
        }
        assert_eq!(describe_rule(&RuleId::new("not-a-rule")), "Unknown rule.");
    }

    #[test]
    fn only_preserves_order_and_repeated_ids() {
        let ids = [
            "unused-local-import",
            "broken-relative-link",
            "unused-local-import",
        ];
        let filter = RuleFilter::Only(ids.map(RuleId::new).to_vec());
        let selected = selected_rules(&filter).unwrap();
        assert_eq!(selected.iter().map(|rule| rule.id).collect::<Vec<_>>(), ids);
    }

    #[test]
    fn all_except_excludes_only_the_requested_rules() {
        let disabled = RuleId::new(BROKEN_BUILT_LINK);
        let selected =
            selected_rules(&RuleFilter::AllExcept(vec![disabled.clone(), disabled])).unwrap();
        assert_eq!(selected.len(), RULES.len() - 1);
        assert!(selected.iter().all(|rule| rule.id != BROKEN_BUILT_LINK));
    }

    #[test]
    fn unknown_rules_are_rejected_even_when_disabled() {
        let unknown = RuleId::new("not-a-rule");
        for filter in [
            RuleFilter::Only(vec![unknown.clone()]),
            RuleFilter::AllExcept(vec![unknown]),
        ] {
            assert!(matches!(selected_rules(&filter), Err(Error::Analysis(_))));
        }
    }
}
