//! Diagnostic fingerprint generation for diff stability across checkouts.
//!
//! A fingerprint identifies the same diagnostic across two runs of `astro-diagnostics
//! check` over related source trees. The single-primitive design (no
//! hybrid fallback chain) is:
//!
//! ```text
//! fingerprint = "{rule_id}::{path}::{span_content_hash}"
//! span_content_hash = first 16 hex chars of blake3(normalize(source[span]))
//! normalize         = collapse whitespace, trim, drop CR
//! ```
//!
//! [`crate::diff_reports`] pairs repeated occurrences of the same fingerprint
//! across reports, starting with the most severe diagnostics.
//!
//! The wire format above survives serde round-tripping (`#[serde(into,
//! try_from = "String")]`) so the JSON schema stays a plain string —
//! consumers don't need to know about the typed inner structure.

use std::{
    fmt,
    path::{Path, PathBuf},
    str::FromStr,
};

use serde::{Deserialize, Serialize};

use crate::{span::Span, RuleId};

/// Typed diagnostic fingerprint. Internal structure is exposed so
/// consumers can filter by `rule_id` or `path` without parsing the
/// wire string — but the wire string is the stable serialisation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct DiagnosticFingerprint {
    pub rule_id: RuleId,
    pub path: PathBuf,
    pub span_hash: SpanHash,
}

/// 8-byte (16 hex chars) span content hash. The 64-bit width is more
/// than enough collision resistance for per-file diagnostic identity.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpanHash([u8; 8]);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseFingerprintError(String);

impl DiagnosticFingerprint {
    pub fn new(rule_id: RuleId, path: PathBuf, span_hash: SpanHash) -> Self {
        Self {
            rule_id,
            path,
            span_hash,
        }
    }
}

impl SpanHash {
    pub fn new(bytes: [u8; 8]) -> Self {
        Self(bytes)
    }

    pub fn from_blake3(input: &[u8]) -> Self {
        let hash = blake3::hash(input);
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&hash.as_bytes()[..8]);
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 8] {
        &self.0
    }

    pub fn as_hex(&self) -> String {
        let mut out = String::with_capacity(16);
        for byte in &self.0 {
            out.push(hex_digit(byte >> 4));
            out.push(hex_digit(byte & 0x0f));
        }
        out
    }

    pub fn from_hex(hex: &str) -> Result<Self, ParseFingerprintError> {
        if hex.len() != 16 {
            return Err(ParseFingerprintError(format!(
                "span hash must be exactly 16 hex chars, got {} ({hex})",
                hex.len()
            )));
        }
        let mut bytes = [0u8; 8];
        for (i, byte) in bytes.iter_mut().enumerate() {
            let hi = decode_hex_digit(hex.as_bytes()[i * 2])?;
            let lo = decode_hex_digit(hex.as_bytes()[i * 2 + 1])?;
            *byte = (hi << 4) | lo;
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for DiagnosticFingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path_text = self.path.to_string_lossy().replace('\\', "/");
        write!(
            f,
            "{}::{path_text}::{}",
            self.rule_id,
            self.span_hash.as_hex()
        )
    }
}

impl fmt::Debug for SpanHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SpanHash({})", self.as_hex())
    }
}

impl FromStr for DiagnosticFingerprint {
    type Err = ParseFingerprintError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let mut parts = s.split("::");
        let rule_id = parts
            .next()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| ParseFingerprintError(format!("missing rule_id in `{s}`")))?;
        let path = parts
            .next()
            .ok_or_else(|| ParseFingerprintError(format!("missing path in `{s}`")))?;
        let hash = parts
            .next()
            .ok_or_else(|| ParseFingerprintError(format!("missing span hash in `{s}`")))?;
        if parts.next().is_some() {
            return Err(ParseFingerprintError(format!(
                "expected exactly 3 segments separated by `::` in `{s}`"
            )));
        }
        Ok(Self {
            rule_id: RuleId::new(rule_id),
            path: PathBuf::from(path),
            span_hash: SpanHash::from_hex(hash)?,
        })
    }
}

impl From<DiagnosticFingerprint> for String {
    fn from(value: DiagnosticFingerprint) -> Self {
        value.to_string()
    }
}

impl TryFrom<String> for DiagnosticFingerprint {
    type Error = ParseFingerprintError;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        value.parse()
    }
}

impl fmt::Display for ParseFingerprintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseFingerprintError {}

/// Compute the diagnostic fingerprint for a span inside a source file.
///
/// Pass [`Span::empty`] when the diagnostic has no natural source range
/// (for example, "frontmatter is missing a title"); the resulting hash
/// is the hash of the empty string, so all such diagnostics for the
/// same `(rule_id, path)` collapse to one — which is the desired
/// behaviour for absent-thing diagnostics.
pub fn compute(rule_id: &str, path: &Path, source: &str, span: Span) -> DiagnosticFingerprint {
    let slice = source.get(span.start..span.end).unwrap_or("");
    let normalized = normalize(slice);
    DiagnosticFingerprint::new(
        RuleId::new(rule_id),
        path.to_path_buf(),
        SpanHash::from_blake3(normalized.as_bytes()),
    )
}

/// Normalize source text for stable hashing: collapse runs of whitespace
/// (any kind, including CR/LF/tabs) to a single space, then trim.
fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'a' + nibble - 10) as char,
        _ => unreachable!(),
    }
}

fn decode_hex_digit(byte: u8) -> Result<u8, ParseFingerprintError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(ParseFingerprintError(format!(
            "invalid hex digit byte `{}`",
            char::from(byte)
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn normalize_collapses_runs_of_whitespace() {
        assert_eq!(normalize("  hello   world  "), "hello world");
    }

    #[test]
    fn normalize_drops_crlf_and_tabs() {
        assert_eq!(normalize("hello\r\n\tworld"), "hello world");
    }

    #[test]
    fn normalize_empty_string_stays_empty() {
        assert_eq!(normalize(""), "");
        assert_eq!(normalize("   \r\n\t  "), "");
    }

    #[test]
    fn whitespace_only_diff_yields_same_fingerprint() {
        let path = PathBuf::from("src/page.astro");
        let source_a = "<Counter client:load />";
        let source_b = "<Counter   client:load\n  />";
        let span_a = Span::new(0, source_a.len());
        let span_b = Span::new(0, source_b.len());

        let fp_a = compute("rule", &path, source_a, span_a);
        let fp_b = compute("rule", &path, source_b, span_b);
        assert_eq!(fp_a, fp_b);
    }

    #[test]
    fn different_content_yields_different_fingerprint() {
        let path = PathBuf::from("src/page.astro");
        let source = "<Counter client:load /><Counter client:idle />";
        let fp_a = compute("rule", &path, source, Span::new(0, 23));
        let fp_b = compute("rule", &path, source, Span::new(23, 46));
        assert_ne!(fp_a, fp_b);
    }

    #[test]
    fn different_path_yields_different_fingerprint() {
        let source = "<Counter client:load />";
        let span = Span::new(0, source.len());
        let fp_a = compute("rule", &PathBuf::from("a.astro"), source, span);
        let fp_b = compute("rule", &PathBuf::from("b.astro"), source, span);
        assert_ne!(fp_a, fp_b);
    }

    #[test]
    fn different_rule_id_yields_different_fingerprint() {
        let path = PathBuf::from("src/page.astro");
        let source = "<Counter client:load />";
        let span = Span::new(0, source.len());
        let fp_a = compute("rule-a", &path, source, span);
        let fp_b = compute("rule-b", &path, source, span);
        assert_ne!(fp_a, fp_b);
    }

    #[test]
    fn empty_span_uses_hash_of_empty_string() {
        let path = PathBuf::from("src/page.md");
        let source = "anything";
        let fp_a = compute("rule", &path, source, Span::empty(0));
        let fp_b = compute("rule", &path, source, Span::empty(5));
        assert_eq!(
            fp_a, fp_b,
            "empty spans at different offsets must collapse to the same fingerprint"
        );
    }

    #[test]
    fn windows_style_path_separators_normalize() {
        let source = "x";
        let span = Span::new(0, 1);
        let unix = compute("rule", &PathBuf::from("a/b.astro"), source, span);
        let windows = compute("rule", &PathBuf::from("a\\b.astro"), source, span);
        assert_eq!(unix.to_string(), windows.to_string());
    }

    #[test]
    fn fingerprint_display_is_rule_path_hash() {
        let path = PathBuf::from("src/page.astro");
        let source = "<X />";
        let span = Span::new(0, source.len());
        let fp = compute("my-rule", &path, source, span);
        let s = fp.to_string();
        let mut parts = s.split("::");
        assert_eq!(parts.next(), Some("my-rule"));
        assert_eq!(parts.next(), Some("src/page.astro"));
        let hash = parts
            .next()
            .expect("fingerprint should have a hash segment");
        assert_eq!(hash.len(), 16, "hash should be 16 hex chars (8 bytes)");
        assert!(parts.next().is_none(), "fingerprint should have 3 parts");
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn fingerprint_round_trips_through_wire_string() {
        let path = PathBuf::from("src/page.astro");
        let source = "<Counter client:load />";
        let span = Span::new(0, source.len());
        let original = compute("my-rule", &path, source, span);
        let wire = original.to_string();
        let parsed: DiagnosticFingerprint = wire.parse().expect("wire form should parse");
        assert_eq!(parsed, original);
    }

    #[test]
    fn fingerprint_rejects_malformed_wire_strings() {
        assert!("no_separators".parse::<DiagnosticFingerprint>().is_err());
        assert!("a::b".parse::<DiagnosticFingerprint>().is_err());
        assert!("a::b::not_a_hash".parse::<DiagnosticFingerprint>().is_err());
        assert!("a::b::1234567890abcdef::extra"
            .parse::<DiagnosticFingerprint>()
            .is_err());
        assert!("::path::1234567890abcdef"
            .parse::<DiagnosticFingerprint>()
            .is_err());
    }

    #[test]
    fn span_hash_hex_round_trip() {
        let original = SpanHash::new([0xde, 0xad, 0xbe, 0xef, 0x01, 0x23, 0x45, 0x67]);
        let hex = original.as_hex();
        assert_eq!(hex, "deadbeef01234567");
        let parsed = SpanHash::from_hex(&hex).expect("valid hex");
        assert_eq!(parsed, original);
    }

    #[test]
    fn span_hash_from_hex_rejects_wrong_length_or_non_hex() {
        assert!(SpanHash::from_hex("short").is_err());
        assert!(SpanHash::from_hex(&"a".repeat(15)).is_err());
        assert!(SpanHash::from_hex(&"a".repeat(17)).is_err());
        assert!(SpanHash::from_hex(&"z".repeat(16)).is_err());
    }
}
