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
mod scalars;
#[cfg(test)]
mod tests;

pub use crate::digest::{Alias, ContentId, ExternalRef, encode_framed_parts, push_framed_bytes};
pub use crate::scalars::{
    BoundedText, ByteBound, bound_equals_u16, bounded_ascii_token, bounded_line, decode_hex_32,
    decode_hex_nibble, decode_lowercase_hex_nibble, is_ascii_hex_in_range, is_ascii_hex_len,
    is_hex40, is_hex64, is_lowercase_hex_in_range, is_lowercase_hex_len, is_nonzero_bound,
    is_valid_ascii_identifier_with_extra, is_valid_blake3_hex, is_valid_lowercase_blake3_hex,
    is_valid_repository_slug, is_valid_safe_id, is_valid_segment, is_valid_slug_id, short_id,
    slice_get, slice_get_mut, truncate_utf8, truncate_utf8_str, validate_bounded_ascii_token,
    validate_bounded_line, validate_repository_slug,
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
