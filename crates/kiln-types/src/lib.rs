#![no_std]
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation
)]
//! Pure `no_std + alloc` foundational identifiers, diagnostics, and bounds for Kiln.
//!
//! Extracted from `kiln-core::types` so downstream codecs, providers, and UI cores
//! can depend on stable identity types without compiling the full 100k-LOC domain crate.

extern crate alloc;

mod digest;
mod domain;
mod scalars;
#[cfg(test)]
mod tests;

pub use crate::digest::{Alias, ContentId, ExternalRef, encode_framed_parts, push_framed_bytes};
pub use crate::domain::{B3Digest, Blake3Hex, GitRevision, contains_secret_pattern};
pub use crate::scalars::{
    BoundedText, ByteBound, bound_equals_u16, bounded_ascii_token, bounded_line,
    bounded_no_ws_or_control, bounded_nonblank_no_nul, bounded_nonblank_text, bounded_principal,
    bounded_printable_ascii, bounded_text, bounded_trimmed_printable_ascii, decode_hex_32,
    decode_hex_nibble, decode_lowercase_hex_nibble, encode_lowercase_hex, escape_chars,
    is_ascii_hex_in_range, is_ascii_hex_len, is_hex40, is_hex64, is_hyphenated_uuid,
    is_lowercase_commit_hex, is_lowercase_hex_in_range, is_lowercase_hex_len,
    is_lowercase_hyphenated_uuid, is_nonzero_bound, is_strictly_ascending,
    is_valid_ascii_identifier_with_extra, is_valid_ascii_slash_path, is_valid_blake3_hex,
    is_valid_git_ref_tail, is_valid_lowercase_blake3_hex, is_valid_lowercase_token,
    is_valid_repository_slug, is_valid_safe_id, is_valid_safe_relative_path, is_valid_segment,
    is_valid_slug_id, is_valid_uppercase_token, percent_encode_unreserved, sanitize_bounded_text,
    short_id, slice_get, slice_get_mut, truncate_utf8, truncate_utf8_str,
    validate_bounded_ascii_token, validate_bounded_line, validate_repository_slug,
};
pub use content_identity_core::{
    is_blake3_hex, is_git_oid_hex, is_lower_hex, is_lower_hex_len, is_prefixed_blake3,
};

pub const CONTRACT_VERSION_V1: u16 = 1;
pub const BLAKE3_HEX_BYTES: usize = 64;
pub const DEFAULT_MAX_ID_BYTES: usize = 128;
pub const DEFAULT_MAX_ALIAS_BYTES: usize = 256;
pub const DEFAULT_MAX_REPOSITORY_BYTES: usize = 256;
pub const DEFAULT_MAX_DIAGNOSTIC_BYTES: usize = 512;
pub const DEFAULT_MAX_COLLECTION_ITEMS: usize = 256;
pub const DEFAULT_MAX_TRANSITION_ITEMS: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Diagnostic {
    pub code: alloc::string::String,
    pub field: alloc::string::String,
    pub message: alloc::string::String,
}

impl Diagnostic {
    #[must_use]
    pub fn new(code: &str, field: &str, message: &str) -> Self {
        Self {
            code: crate::scalars::into_owned_string(code),
            field: crate::scalars::into_owned_string(field),
            message: crate::scalars::into_owned_string(message),
        }
    }
}

pub type CoreResult<T> = Result<T, Diagnostic>;

/// Sort diagnostics canonically by `(code, field, message)`, deduplicate, and
/// cap at `max_diagnostics` with a trailing `diagnostics_truncated` sentinel.
#[must_use]
pub fn sort_and_bound_diagnostics(
    mut diagnostics: alloc::vec::Vec<Diagnostic>,
    max_diagnostics: usize,
) -> alloc::vec::Vec<Diagnostic> {
    diagnostics
        .sort_by(|a, b| (&a.code, &a.field, &a.message).cmp(&(&b.code, &b.field, &b.message)));
    diagnostics.dedup();
    if diagnostics.len() > max_diagnostics {
        diagnostics.truncate(max_diagnostics);
        diagnostics.push(Diagnostic::new(
            "diagnostics_truncated",
            "diagnostics",
            "further diagnostics were omitted at the named bound",
        ));
    }
    diagnostics
}

macro_rules! id_type {
    ($name:ident) => {
        #[derive(
            Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
        )]
        pub struct $name(BoundedText);

        impl $name {
            pub fn new(value: impl Into<alloc::string::String>) -> CoreResult<Self> {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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

#[must_use]
pub fn is_canonical_blake3_hex(value: &str) -> bool {
    content_identity_core::is_blake3_hex(value)
}

#[must_use]
pub const fn decode_lower_hex_nibble(byte: u8) -> Option<u8> {
    content_identity_core::lower_hex_nibble(byte)
}

pub fn text_bound(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

pub const fn is_nix_base32_byte(b: u8) -> bool {
    matches!(
        b,
        b'0'..=b'9' | b'a'..=b'd' | b'f'..=b'n' | b'p'..=b's' | b'v'..=b'z'
    )
}

pub fn require(condition: bool, refusal: &'static str) -> Result<(), &'static str> {
    if condition { Ok(()) } else { Err(refusal) }
}
