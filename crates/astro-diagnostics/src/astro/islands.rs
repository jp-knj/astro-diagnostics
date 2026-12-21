//! Component island usage and `client:*` directive extraction.

use std::{fmt, num::NonZeroU32};

use crate::span::Span;

use super::{
    offset::line_number,
    tree::{self, TagKind},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct IslandUse {
    pub(crate) shadowed: bool,
    pub(crate) component_name: Box<str>,
    pub(crate) client_directive: Option<ClientDirective>,
    pub(crate) line: Option<NonZeroU32>,
    pub(crate) span: Span,
}

/// `Unknown` preserves any unrecognized `client:*` so new directives don't break parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClientDirective {
    Load,
    Idle,
    Visible,
    Media,
    Only,
    Unknown(Box<str>),
}

impl ClientDirective {
    pub(crate) fn from_attribute_name(name: &str) -> Option<Self> {
        let rest = name.strip_prefix("client:")?;
        Some(match rest {
            "load" => Self::Load,
            "idle" => Self::Idle,
            "visible" => Self::Visible,
            "media" => Self::Media,
            "only" => Self::Only,
            other => Self::Unknown(other.into()),
        })
    }

    pub(crate) fn is_load(&self) -> bool {
        matches!(self, Self::Load)
    }
}

impl fmt::Display for ClientDirective {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Load => f.write_str("client:load"),
            Self::Idle => f.write_str("client:idle"),
            Self::Visible => f.write_str("client:visible"),
            Self::Media => f.write_str("client:media"),
            Self::Only => f.write_str("client:only"),
            Self::Unknown(name) => write!(f, "client:{name}"),
        }
    }
}

pub(super) fn extract_islands_from_tree(nodes: &[tree::Node], source: &str) -> Vec<IslandUse> {
    let mut islands = Vec::new();
    collect_islands_from_tree(nodes, source, &mut islands);
    islands
}

fn collect_islands_from_tree(nodes: &[tree::Node], source: &str, islands: &mut Vec<IslandUse>) {
    for node in nodes {
        let tree::Node::Element(element) = node else {
            continue;
        };

        if element.kind == TagKind::ComponentCandidate {
            islands.push(IslandUse {
                component_name: element.name.clone(),
                shadowed: element.shadowed,
                client_directive: element
                    .attributes
                    .iter()
                    .find_map(client_directive_from_attr),
                line: line_number(source, element.open_tag_span.start),
                span: element.open_tag_span,
            });
        }

        collect_islands_from_tree(&element.children, source, islands);
    }
}

fn client_directive_from_attr(attr: &tree::AttributeOrSpread) -> Option<ClientDirective> {
    let tree::AttributeOrSpread::Attribute(attr) = attr else {
        return None;
    };
    ClientDirective::from_attribute_name(attr.name.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn island_span_covers_opening_tag() {
        let source = "<Counter client:load />";
        let (nodes, _) = tree::parse_template(source);
        let islands = extract_islands_from_tree(&nodes, source);
        assert_eq!(islands.len(), 1);
        let island = &islands[0];
        assert_eq!(island.component_name.as_ref(), "Counter");
        assert_eq!(island.span.slice(source), "<Counter client:load />");
    }

    #[test]
    fn island_span_covers_only_opening_tag_when_followed_by_text() {
        let source = "before <Counter client:idle>child</Counter> after";
        let (nodes, _) = tree::parse_template(source);
        let islands = extract_islands_from_tree(&nodes, source);
        assert_eq!(islands.len(), 1);
        assert_eq!(islands[0].span.slice(source), "<Counter client:idle>");
    }

    #[test]
    fn island_span_uses_source_absolute_coordinates() {
        // The assembler parses a full-length masked source (frontmatter blanked
        // in place), so tree spans are source-absolute without shifting.
        let frontmatter = "---\nconst x = 1;\n---\n";
        let body = "<Counter client:load />";
        let source = format!("{frontmatter}{body}");
        let masked = format!("{}{body}", frontmatter.replace(|c| c != '\n', " "));
        let (nodes, _) = tree::parse_template(&masked);
        let islands = extract_islands_from_tree(&nodes, &source);
        assert_eq!(islands.len(), 1);
        assert_eq!(islands[0].span.slice(&source), "<Counter client:load />");
    }

    #[test]
    fn client_directive_recognises_each_documented_kind() {
        assert_eq!(
            ClientDirective::from_attribute_name("client:load"),
            Some(ClientDirective::Load)
        );
        assert_eq!(
            ClientDirective::from_attribute_name("client:idle"),
            Some(ClientDirective::Idle)
        );
        assert_eq!(
            ClientDirective::from_attribute_name("client:visible"),
            Some(ClientDirective::Visible)
        );
        assert_eq!(
            ClientDirective::from_attribute_name("client:media"),
            Some(ClientDirective::Media)
        );
        assert_eq!(
            ClientDirective::from_attribute_name("client:only"),
            Some(ClientDirective::Only)
        );
    }

    #[test]
    fn client_directive_preserves_unknown_directive_name() {
        let directive =
            ClientDirective::from_attribute_name("client:experimental").expect("client:* prefix");
        assert_eq!(directive, ClientDirective::Unknown("experimental".into()));
        assert_eq!(directive.to_string(), "client:experimental");
    }

    #[test]
    fn client_directive_rejects_non_client_prefix() {
        assert!(ClientDirective::from_attribute_name("foo").is_none());
        assert!(ClientDirective::from_attribute_name("server:defer").is_none());
        assert!(ClientDirective::from_attribute_name("").is_none());
    }

    #[test]
    fn client_directive_display_round_trips() {
        for original in [
            "client:load",
            "client:idle",
            "client:visible",
            "client:media",
            "client:only",
            "client:exotic",
        ] {
            let parsed = ClientDirective::from_attribute_name(original).unwrap();
            assert_eq!(parsed.to_string(), original);
        }
    }

    #[test]
    fn client_directive_is_load_helper() {
        assert!(ClientDirective::Load.is_load());
        assert!(!ClientDirective::Idle.is_load());
        assert!(!ClientDirective::Visible.is_load());
    }
}
