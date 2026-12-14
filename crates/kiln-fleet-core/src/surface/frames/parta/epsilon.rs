//! Validated `hc` connection identifier newtype.

use alloc::string::ToString;

/// Validated lowercase `hc` connection identifier: `[a-z0-9][a-z0-9._-]{0,63}`.
///
/// Canonicalizes ASCII uppercase to lowercase and rejects empty strings, `..`,
/// path separators (`/`, `\`), whitespace, control characters, invalid leading
/// punctuation, and lengths exceeding [`HcConnectionId::MAX_BYTES`] (`64`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HcConnectionId(pub(super) alloc::string::String);

impl HcConnectionId {
    /// Maximum byte length of an `hc` connection identifier.
    pub const MAX_BYTES: usize = 64;

    const SPEC: super::SlugIdSpec = super::SlugIdSpec {
        field: "hc_connection_id",
        max_bytes: Self::MAX_BYTES,
        normalize_lowercase: true,
        reject_path_separators: true,
        extra_bytes: b"._-",
        pattern: "[a-z0-9][a-z0-9._-]{0,63}",
    };

    /// Validate and lowercase-normalize `raw` into an [`HcConnectionId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9._-]{0,63}`
    /// (after ASCII lowercasing) or contains path separators / `..`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        super::parse_slug_id(raw, &Self::SPEC).map(Self)
    }

    /// Construct the reserved shared `"all"` fleet connection identifier.
    #[must_use]
    pub fn all() -> Self {
        Self(super::alpha::HC_CONNECTION_ALL_ID.to_string())
    }

    /// Return `true` when this identifier is the reserved shared `"all"` connection.
    #[must_use]
    pub fn is_all(&self) -> bool {
        self.0 == super::alpha::HC_CONNECTION_ALL_ID
    }
}
