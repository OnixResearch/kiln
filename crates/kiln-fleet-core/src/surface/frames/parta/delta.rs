//! Validated hexadecimal content identity and tenant identifier newtypes.

use alloc::string::ToString;

/// Validated 64-character lowercase ASCII hexadecimal identity (BLAKE3 digest).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HexIdentity(pub(super) alloc::string::String);

impl HexIdentity {
    /// Exact ASCII hex length of a BLAKE3 content identity.
    pub const LEN: usize = 64;

    /// Validate `raw` as a 64-character lowercase hexadecimal [`HexIdentity`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not exact 64-char lowercase hex.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        if raw.len() != Self::LEN
            || !raw
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(alloc::format!(
                "identity must be exactly {} lowercase hexadecimal characters",
                Self::LEN
            ));
        }
        Ok(Self(raw.to_string()))
    }
}

/// Validated lowercase tenant identifier: `[a-z0-9][a-z0-9._@-]{0,95}`.
///
/// Canonicalizes ASCII uppercase to lowercase and rejects empty strings, `..`,
/// path separators (`/`, `\`), whitespace, control characters, invalid leading
/// punctuation, and lengths exceeding [`TenantId::MAX_BYTES`] (`96`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TenantId(pub(super) alloc::string::String);

impl TenantId {
    /// Maximum byte length of a tenant identifier.
    pub const MAX_BYTES: usize = 96;

    const SPEC: super::SlugIdSpec = super::SlugIdSpec {
        field: "tenant_id",
        max_bytes: Self::MAX_BYTES,
        normalize_lowercase: true,
        reject_path_separators: true,
        extra_bytes: b"._@-",
        pattern: "[a-z0-9][a-z0-9._@-]{0,95}",
    };

    /// Validate and lowercase-normalize `raw` into a [`TenantId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9._@-]{0,95}`
    /// (after ASCII lowercasing) or contains `..`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        super::parse_slug_id(raw, &Self::SPEC).map(Self)
    }
}
