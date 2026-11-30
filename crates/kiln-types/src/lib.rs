#![no_std]
//! Pure `no_std + alloc` foundational identifiers, diagnostics, and bounds for Kiln.
//!
//! Extracted from `kiln-core::types` so downstream codecs, providers, and UI cores
//! can depend on stable identity types without compiling the full 100k-LOC domain crate.

extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

pub const CONTRACT_VERSION_V1: u16 = 1;
pub const BLAKE3_HEX_BYTES: usize = 64;
pub const DEFAULT_MAX_ID_BYTES: usize = 128;
pub const DEFAULT_MAX_ALIAS_BYTES: usize = 256;
pub const DEFAULT_MAX_REPOSITORY_BYTES: usize = 256;
pub const DEFAULT_MAX_DIAGNOSTIC_BYTES: usize = 512;
pub const DEFAULT_MAX_COLLECTION_ITEMS: usize = 256;
pub const DEFAULT_MAX_TRANSITION_ITEMS: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub code: String,
    pub field: String,
    pub message: String,
}

impl Diagnostic {
    #[must_use]
    pub fn new(code: &str, field: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            field: field.to_string(),
            message: message.to_string(),
        }
    }
}

pub type CoreResult<T> = Result<T, Diagnostic>;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct BoundedText(String);

impl BoundedText {
    pub fn new(
        value: impl Into<String>,
        max_bytes: usize,
        field: &'static str,
    ) -> CoreResult<Self> {
        let value = value.into();
        if value.is_empty() {
            return Err(Diagnostic::new("empty", field, "value must not be empty"));
        }
        if value.len() > max_bytes {
            return Err(Diagnostic::new(
                "bound_exceeded",
                field,
                "value exceeds its named byte bound",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Return `true` when the text is non-empty, within `max_bytes`, and free of control characters.
    #[must_use]
    pub fn is_valid(&self, max_bytes: usize) -> bool {
        self.bounded(max_bytes)
    }

    fn bounded(&self, max_bytes: usize) -> bool {
        !self.0.is_empty() && self.0.len() <= max_bytes && !self.0.chars().any(char::is_control)
    }
}

/// Return `true` when `value` is non-empty, within `max_bytes`, trimmed of leading
/// and trailing whitespace, and free of control characters.
#[must_use]
pub fn bounded_line(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.trim() == value
        && !value.chars().any(char::is_control)
}

/// Validate that `value` satisfies [`bounded_line`], returning a structured [`Diagnostic`] on failure.
pub fn validate_bounded_line(value: &str, max_bytes: usize, field: &'static str) -> CoreResult<()> {
    if value.is_empty() {
        return Err(Diagnostic::new("empty", field, "value must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(Diagnostic::new(
            "bound_exceeded",
            field,
            "value exceeds its named byte bound",
        ));
    }
    if value.trim() != value || value.chars().any(char::is_control) {
        return Err(Diagnostic::new(
            "invalid_line",
            field,
            "value must not contain control characters or surrounding whitespace",
        ));
    }
    Ok(())
}

/// Return `true` when `value` is non-empty, within `max_bytes`, and composed solely
/// of ASCII graphic characters (no whitespace, control characters, or non-ASCII bytes).
#[must_use]
pub fn bounded_ascii_token(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Validate that `value` satisfies [`bounded_ascii_token`], returning a structured [`Diagnostic`] on failure.
pub fn validate_bounded_ascii_token(
    value: &str,
    max_bytes: usize,
    field: &'static str,
) -> CoreResult<()> {
    if value.is_empty() {
        return Err(Diagnostic::new("empty", field, "value must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(Diagnostic::new(
            "bound_exceeded",
            field,
            "value exceeds its named byte bound",
        ));
    }
    if !value.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(Diagnostic::new(
            "invalid_ascii_token",
            field,
            "value must contain only printable non-whitespace ASCII characters",
        ));
    }
    Ok(())
}

fn is_valid_repo_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

/// Return `true` when `value` is a bounded `owner/repo` slug free of path traversal.
#[must_use]
pub fn is_valid_repository_slug(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value.split_once('/').is_some_and(|(owner, repo)| {
            is_valid_repo_segment(owner) && is_valid_repo_segment(repo) && !repo.contains('/')
        })
}

/// Validate that `value` satisfies [`is_valid_repository_slug`].
pub fn validate_repository_slug(
    value: &str,
    max_bytes: usize,
    field: &'static str,
) -> CoreResult<()> {
    if value.is_empty() {
        return Err(Diagnostic::new("empty", field, "value must not be empty"));
    }
    if value.len() > max_bytes {
        return Err(Diagnostic::new(
            "bound_exceeded",
            field,
            "value exceeds its named byte bound",
        ));
    }
    if !is_valid_repository_slug(value, max_bytes) {
        return Err(Diagnostic::new(
            "invalid_repository_slug",
            field,
            "repository must be a valid `owner/repo` ASCII slug",
        ));
    }
    Ok(())
}

/// Return `true` when `value` is a 64-character hexadecimal BLAKE3 digest string.
#[must_use]
pub fn is_valid_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_BYTES && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Return at most the first `max_chars` Unicode scalar values of `value` without panicking.
#[must_use]
pub fn short_id(value: &str, max_chars: usize) -> &str {
    match value.char_indices().nth(max_chars) {
        Some((byte_idx, _)) => value.get(..byte_idx).unwrap_or(value),
        None => value,
    }
}

/// Append one length-prefixed (`u32` big-endian) byte slice for collision-free hashing.
pub fn push_framed_bytes(
    buffer: &mut Vec<u8>,
    value: &[u8],
    field: &'static str,
) -> CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        Diagnostic::new(
            "encoding_bound_exceeded",
            field,
            "framed input exceeds u32 byte length bound",
        )
    })?;
    buffer.extend_from_slice(&length.to_be_bytes());
    buffer.extend_from_slice(value);
    Ok(())
}

/// Encode a domain-separated, length-prefixed byte buffer ready for deterministic BLAKE3 hashing.
///
/// Rejects an empty `domain` so callers cannot accidentally produce unseparated digests.
pub fn encode_framed_parts(domain: &[u8], parts: &[&[u8]]) -> CoreResult<Vec<u8>> {
    if domain.is_empty() {
        return Err(Diagnostic::new(
            "empty_domain",
            "domain",
            "framing domain tag must not be empty",
        ));
    }
    let total_capacity =
        domain
            .len()
            .saturating_add(4)
            .saturating_add(parts.iter().fold(0_usize, |acc, part| {
                acc.saturating_add(part.len().saturating_add(4))
            }));
    let mut buffer = Vec::with_capacity(total_capacity);
    push_framed_bytes(&mut buffer, domain, "domain")?;
    for part in parts {
        push_framed_bytes(&mut buffer, part, "part")?;
    }
    Ok(buffer)
}

macro_rules! id_type {
    ($name:ident) => {
        #[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
        pub struct $name(BoundedText);

        impl $name {
            pub fn new(value: impl Into<String>) -> CoreResult<Self> {
                BoundedText::new(value, DEFAULT_MAX_ID_BYTES, stringify!($name)).map(Self)
            }

            #[must_use]
            pub fn as_str(&self) -> &str {
                self.0.as_str()
            }
        }
    };
}

id_type!(ProjectId);
id_type!(PipelineRevisionId);
id_type!(EvaluationId);
id_type!(RunId);
id_type!(TaskId);
id_type!(AttemptId);
id_type!(CommandId);
id_type!(EffectId);
id_type!(ProviderProfileId);
id_type!(CandidateId);
id_type!(StreamId);
id_type!(PolicyId);
id_type!(CobProfileId);
id_type!(CobObjectId);
id_type!(CobSemanticStateId);
id_type!(NativeEventId);

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ContentId(BoundedText);

impl ContentId {
    pub fn from_blake3_hex(value: impl Into<String>) -> CoreResult<Self> {
        let text = BoundedText::new(value, BLAKE3_HEX_BYTES, "content_id")?;
        if text.as_str().len() != BLAKE3_HEX_BYTES {
            return Err(Diagnostic::new(
                "invalid_blake3_length",
                "content_id",
                "BLAKE3 identity must have 64 hexadecimal characters",
            ));
        }
        if !text.as_str().bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Diagnostic::new(
                "invalid_blake3_hex",
                "content_id",
                "BLAKE3 identity must be hexadecimal",
            ));
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Revalidate an identity that may have arrived through serde.
    pub fn validate(&self) -> CoreResult<()> {
        if self.0.as_str().len() != BLAKE3_HEX_BYTES
            || !self.0.as_str().bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(Diagnostic::new(
                "invalid_blake3_identity",
                "content_id",
                "BLAKE3 identity must be 64 hexadecimal characters",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct Alias(BoundedText);

impl Alias {
    pub fn new(value: impl Into<String>) -> CoreResult<Self> {
        BoundedText::new(value, DEFAULT_MAX_ALIAS_BYTES, "alias").map(Self)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ExternalRef {
    pub contract_version: u16,
    pub provider_namespace: BoundedText,
    pub native_kind: BoundedText,
    pub native_id: BoundedText,
}

impl ExternalRef {
    pub fn new(namespace: &str, native_kind: &str, native_id: &str) -> CoreResult<Self> {
        Ok(Self {
            contract_version: CONTRACT_VERSION_V1,
            provider_namespace: BoundedText::new(
                namespace.to_string(),
                DEFAULT_MAX_ID_BYTES,
                "provider_namespace",
            )?,
            native_kind: BoundedText::new(
                native_kind.to_string(),
                DEFAULT_MAX_ID_BYTES,
                "native_kind",
            )?,
            native_id: BoundedText::new(native_id.to_string(), DEFAULT_MAX_ID_BYTES, "native_id")?,
        })
    }

    pub fn validate(&self) -> CoreResult<()> {
        if self.contract_version != CONTRACT_VERSION_V1 {
            return Err(Diagnostic::new(
                "unsupported_version",
                "external_ref.contract_version",
                "external reference version is unsupported",
            ));
        }
        if !self.provider_namespace.bounded(DEFAULT_MAX_ID_BYTES)
            || !self.native_kind.bounded(DEFAULT_MAX_ID_BYTES)
            || !self.native_id.bounded(DEFAULT_MAX_ID_BYTES)
        {
            return Err(Diagnostic::new(
                "invalid_external_ref",
                "external_ref",
                "external reference fields are empty, oversized or contain control characters",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub max_collection_items: usize,
    pub max_transition_items: usize,
    pub max_diagnostic_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_collection_items: DEFAULT_MAX_COLLECTION_ITEMS,
            max_transition_items: DEFAULT_MAX_TRANSITION_ITEMS,
            max_diagnostic_bytes: DEFAULT_MAX_DIAGNOSTIC_BYTES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::format;

    const TOO_LONG_ID_BYTES: usize = DEFAULT_MAX_ID_BYTES + 1;

    #[test]
    fn accepts_namespaced_external_identity() {
        let external = ExternalRef::new("provider-a", "run", "same-text");
        assert!(external.is_ok());
    }

    #[test]
    fn revalidates_identities_after_deserialization() {
        let forged: ContentId =
            serde_json::from_str("\"not-a-blake3-identity\"").unwrap_or_else(|_| unreachable!());
        assert!(forged.validate().is_err());
        let valid: ContentId = serde_json::from_str(&format!("\"{}\"", "a".repeat(64)))
            .unwrap_or_else(|_| unreachable!());
        assert!(valid.validate().is_ok());
        let forged_ref: ExternalRef = serde_json::from_str(
            "{\"contract_version\":1,\"provider_namespace\":\"\",\"native_kind\":\"run\",\"native_id\":\"id\"}",
        )
        .unwrap_or_else(|_| unreachable!());
        assert!(forged_ref.validate().is_err());
    }

    #[test]
    fn rejects_malformed_content_identity() {
        let invalid = ContentId::from_blake3_hex("not-a-hash");
        assert_eq!(
            invalid.map(|_| ()),
            Err(Diagnostic::new(
                "invalid_blake3_length",
                "content_id",
                "BLAKE3 identity must have 64 hexadecimal characters"
            ))
        );
    }

    #[test]
    fn rejects_oversized_identifier() {
        let invalid = ProjectId::new("x".repeat(TOO_LONG_ID_BYTES));
        assert!(invalid.is_err());
    }

    #[test]
    fn bounded_line_and_ascii_token_validate_positive_and_negative_inputs() {
        assert!(bounded_line("kiln fleet control", 64));
        assert!(validate_bounded_line("kiln fleet control", 64, "label").is_ok());
        assert!(!bounded_line("", 64));
        assert!(!bounded_line(" padded", 64));
        assert!(!bounded_line("line1\nline2", 64));
        assert!(!bounded_line("too-long", 4));
        assert_eq!(
            validate_bounded_line(" padded", 64, "label").map_err(|d| d.code),
            Err(String::from("invalid_line"))
        );
        assert_eq!(
            validate_bounded_line("too-long", 4, "label").map_err(|d| d.code),
            Err(String::from("bound_exceeded"))
        );

        assert!(bounded_ascii_token("kiln_tok-01.v1", 64));
        assert!(validate_bounded_ascii_token("kiln_tok-01.v1", 64, "token").is_ok());
        assert!(!bounded_ascii_token("", 64));
        assert!(!bounded_ascii_token("has space", 64));
        assert!(!bounded_ascii_token("non-ascii-é", 64));
        assert_eq!(
            validate_bounded_ascii_token("has space", 64, "token").map_err(|d| d.code),
            Err(String::from("invalid_ascii_token"))
        );
    }

    #[test]
    fn repository_slug_and_blake3_helpers_enforce_bounds() {
        assert!(is_valid_repository_slug(
            "OnixResearch/kiln",
            DEFAULT_MAX_REPOSITORY_BYTES
        ));
        assert!(
            validate_repository_slug("OnixResearch/kiln", DEFAULT_MAX_REPOSITORY_BYTES, "repo")
                .is_ok()
        );
        assert!(!is_valid_repository_slug(
            "../kiln",
            DEFAULT_MAX_REPOSITORY_BYTES
        ));
        assert!(!is_valid_repository_slug(
            "a/b/c",
            DEFAULT_MAX_REPOSITORY_BYTES
        ));
        assert!(!is_valid_repository_slug(
            "owner/..",
            DEFAULT_MAX_REPOSITORY_BYTES
        ));
        assert!(!is_valid_repository_slug(
            "owner/",
            DEFAULT_MAX_REPOSITORY_BYTES
        ));
        assert!(
            validate_repository_slug("owner/..", DEFAULT_MAX_REPOSITORY_BYTES, "repo").is_err()
        );

        assert!(is_valid_blake3_hex(&"a".repeat(BLAKE3_HEX_BYTES)));
        assert!(!is_valid_blake3_hex(&"z".repeat(BLAKE3_HEX_BYTES)));
        assert!(!is_valid_blake3_hex("abcd"));
        assert_eq!(short_id("abcdef1234", 6), "abcdef");
        assert_eq!(short_id("short", 12), "short");
        assert_eq!(short_id("αβγδ", 2), "αβ");
    }

    #[test]
    fn encode_framed_parts_is_injective_and_rejects_empty_domain() -> CoreResult<()> {
        let left = encode_framed_parts(b"kiln.test.v1", &[b"ab", b"c"])?;
        let right = encode_framed_parts(b"kiln.test.v1", &[b"a", b"bc"])?;
        assert_ne!(left, right);

        let empty_domain = encode_framed_parts(b"", &[b"a"]);
        assert_eq!(
            empty_domain.map_err(|d| d.code),
            Err(String::from("empty_domain"))
        );
        Ok(())
    }
}
