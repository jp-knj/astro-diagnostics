//! `astro-diagnostics.toml` workspace configuration.
//!
//! Loaded from the workspace root; every field is optional and CLI flags win
//! over config values. Unknown keys are errors (typo safety), and unknown rule
//! ids in `disabled-rules` are rejected by rule selection, not silently
//! ignored.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{Error, GlobPattern, RuleId, Severity};

pub const CONFIG_FILE_NAME: &str = "astro-diagnostics.toml";

/// Parsed `astro-diagnostics.toml`.
///
/// ```toml
/// fail-on = "warning"
/// disabled-rules = ["heading-level-skipped"]
///
/// [thresholds]
/// hydrated-islands-warning = 8
/// client-load-warning = 4
/// frontmatter-max-lines = 30
///
/// [[overrides]]
/// paths = ["src/content/legacy/**"]
/// disabled-rules = ["broken-relative-link"]
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields, default)]
pub struct Config {
    /// Overrides the default `--fail-on` threshold (CLI flag still wins).
    pub fail_on: Option<Severity>,
    /// Rules to skip when no explicit `--rule` selection is given.
    pub disabled_rules: Vec<RuleId>,
    pub thresholds: Thresholds,
    /// Path-scoped rule suppression: a diagnostic whose path matches any of an
    /// override's globs and whose rule is listed is dropped from the report.
    pub overrides: Vec<Override>,
}

/// One `[[overrides]]` entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields, default)]
pub struct Override {
    pub paths: Vec<GlobPattern>,
    pub disabled_rules: Vec<RuleId>,
}

/// Numeric rule thresholds; each field defaults to the rule's built-in value,
/// so a config may override just one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields, default)]
pub struct Thresholds {
    /// `too-many-hydrated-islands` warns above this count.
    pub hydrated_islands_warning: usize,
    /// `too-many-hydrated-islands` errors above this count.
    pub hydrated_islands_error: usize,
    /// `client-load-overuse` warns above this count.
    pub client_load_warning: usize,
    /// `client-load-overuse` errors above this count.
    pub client_load_error: usize,
    /// `oversized-frontmatter` warns above this many non-empty lines.
    pub frontmatter_max_lines: usize,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            hydrated_islands_warning: 5,
            hydrated_islands_error: 10,
            client_load_warning: 3,
            client_load_error: 6,
            frontmatter_max_lines: 20,
        }
    }
}

impl Config {
    /// Reads `astro-diagnostics.toml` from `root`; `Ok(None)` when the file does not exist.
    pub fn load(root: &Path) -> Result<Option<Self>, Error> {
        let path = root.join(CONFIG_FILE_NAME);
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(Error::Io {
                    path,
                    message: error.to_string(),
                })
            }
        };
        toml::from_str(&text)
            .map(Some)
            .map_err(|error| Error::Parse {
                path,
                message: error.to_string(),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_config_yields_defaults() {
        let config: Config = toml::from_str("").expect("empty config should parse");
        assert_eq!(config, Config::default());
        assert_eq!(config.thresholds.hydrated_islands_warning, 5);
        assert_eq!(config.thresholds.frontmatter_max_lines, 20);
    }

    #[test]
    fn partial_thresholds_keep_other_defaults() {
        let config: Config = toml::from_str("[thresholds]\nclient-load-warning = 9\n")
            .expect("partial thresholds should parse");
        assert_eq!(config.thresholds.client_load_warning, 9);
        assert_eq!(config.thresholds.client_load_error, 6);
    }

    #[test]
    fn fail_on_and_disabled_rules_parse() {
        let config: Config =
            toml::from_str("fail-on = \"warning\"\ndisabled-rules = [\"heading-level-skipped\"]\n")
                .expect("config should parse");
        assert_eq!(config.fail_on, Some(Severity::Warning));
        assert_eq!(
            config.disabled_rules,
            vec![RuleId::new("heading-level-skipped")]
        );
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(toml::from_str::<Config>("no-such-key = 1\n").is_err());
        assert!(toml::from_str::<Config>("[thresholds]\ntypo-key = 1\n").is_err());
    }
}
