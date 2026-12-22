//! Inline suppression comments.
//!
//! `<!-- astro-diagnostics-ignore [rule-id…] -->` suppresses the listed rules (all rules if
//! none listed) on the comment's line and the next line. `<!-- astro-diagnostics-ignore-file
//! [rule-id…] -->` suppresses them for the whole file. Extraction runs on the
//! masked source, so example comments inside code fences and inline code do
//! not count.

use std::num::NonZeroU32;

use super::offset::LineCursor;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Suppression {
    /// Rule ids this suppression covers; empty means every rule.
    pub(crate) rules: Vec<Box<str>>,
    pub(crate) scope: SuppressionScope,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SuppressionScope {
    File,
    /// Suppresses diagnostics reported on this line or the one after it.
    Line(NonZeroU32),
}

impl Suppression {
    pub(crate) fn matches(&self, rule_id: &str, diagnostic_line: Option<NonZeroU32>) -> bool {
        if !self.rules.is_empty() && !self.rules.iter().any(|rule| rule.as_ref() == rule_id) {
            return false;
        }
        match self.scope {
            SuppressionScope::File => true,
            SuppressionScope::Line(comment_line) => diagnostic_line
                .is_some_and(|line| line == comment_line || line.get() == comment_line.get() + 1),
        }
    }
}

pub(super) fn extract_suppressions(masked: &str) -> Vec<Suppression> {
    let mut suppressions = Vec::new();
    let mut cursor = 0;
    let mut lines = LineCursor::new(masked);

    while let Some(open_rel) = memchr::memmem::find(&masked.as_bytes()[cursor..], b"<!--") {
        let comment_start = cursor + open_rel;
        let body_start = comment_start + "<!--".len();
        let Some(close_rel) = masked[body_start..].find("-->") else {
            break;
        };
        cursor = body_start + close_rel + "-->".len();

        let body = masked[body_start..body_start + close_rel].trim();
        suppressions.extend(comment(body, lines.at(comment_start)));
    }

    suppressions
}

pub(super) fn comment(body: &str, line: Option<NonZeroU32>) -> Option<Suppression> {
    let mut tokens = body.split_whitespace();
    let scope = match tokens.next()? {
        "astro-diagnostics-ignore-file" => SuppressionScope::File,
        "astro-diagnostics-ignore" => SuppressionScope::Line(line?),
        _ => return None,
    };
    Some(Suppression {
        rules: tokens.map(Box::from).collect(),
        scope,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(n: u32) -> Option<NonZeroU32> {
        NonZeroU32::new(n)
    }

    #[test]
    fn line_scoped_ignore_covers_own_and_next_line() {
        let masked =
            "first\n<!-- astro-diagnostics-ignore broken-relative-link -->\n[x](./gone.md)\n";
        let suppressions = extract_suppressions(masked);
        assert_eq!(suppressions.len(), 1);
        let suppression = &suppressions[0];
        assert!(suppression.matches("broken-relative-link", line(2)));
        assert!(suppression.matches("broken-relative-link", line(3)));
        assert!(!suppression.matches("broken-relative-link", line(4)));
        assert!(!suppression.matches("other-rule", line(3)));
    }

    #[test]
    fn bare_ignore_suppresses_every_rule() {
        let suppressions = extract_suppressions("<!-- astro-diagnostics-ignore -->\ncontent\n");
        assert_eq!(suppressions.len(), 1);
        assert!(suppressions[0].matches("any-rule", line(1)));
        assert!(suppressions[0].matches("any-rule", line(2)));
    }

    #[test]
    fn file_scoped_ignore_matches_any_line_including_none() {
        let suppressions = extract_suppressions(
            "intro\n<!-- astro-diagnostics-ignore-file heading-level-skipped -->\n",
        );
        assert_eq!(suppressions.len(), 1);
        assert!(suppressions[0].matches("heading-level-skipped", line(40)));
        assert!(suppressions[0].matches("heading-level-skipped", None));
        assert!(!suppressions[0].matches("other-rule", line(40)));
    }

    #[test]
    fn unrelated_comments_and_prefixed_words_are_not_suppressions() {
        let masked = "<!-- note -->\n<!-- astro-diagnostics-ignored-thing -->\n<!--astro-diagnostics-ignore x -->\n";
        // The third comment has no space after `<!--`, but `astro-diagnostics-ignore` is
        // still the first whitespace-separated token, so it counts.
        let suppressions = extract_suppressions(masked);
        assert_eq!(suppressions.len(), 1);
        assert_eq!(suppressions[0].rules, vec![Box::from("x")]);
    }

    #[test]
    fn line_scoped_ignore_does_not_match_unlined_diagnostics() {
        let suppressions = extract_suppressions("<!-- astro-diagnostics-ignore -->\n");
        assert!(!suppressions[0].matches("any-rule", None));
    }
}
