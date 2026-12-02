//! Validated hexadecimal content identity and tenant identifier newtypes.

use alloc::string::ToString;

/// Validated 64-character lowercase ASCII hexadecimal identity (BLAKE3 digest).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HexIdentity(alloc::string::String);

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

    /// Construct a validated [`HexIdentity`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not exact 64-char lowercase hex.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
        Self::parse(raw.as_ref())
    }

    /// Validated 64-character lowercase hex slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identity and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> alloc::string::String {
        self.0
    }
}

impl AsRef<str> for HexIdentity {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for HexIdentity {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for HexIdentity {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for HexIdentity {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for HexIdentity {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated lowercase tenant identifier: `[a-z0-9][a-z0-9._@-]{0,95}`.
///
/// Canonicalizes ASCII uppercase to lowercase and rejects empty strings, `..`,
/// path separators (`/`, `\`), whitespace, control characters, invalid leading
/// punctuation, and lengths exceeding [`TenantId::MAX_BYTES`] (`96`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TenantId(alloc::string::String);

impl TenantId {
    /// Maximum byte length of a tenant identifier.
    pub const MAX_BYTES: usize = 96;

    /// Validate and lowercase-normalize `raw` into a [`TenantId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9._@-]{0,95}`
    /// (after ASCII lowercasing) or contains `..`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(alloc::format!(
                "tenant_id must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
            return Err("tenant_id must not contain path separators or `..`".to_string());
        }
        let normalized = raw.to_ascii_lowercase();
        let is_first_ok = normalized
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let is_rest_ok = normalized.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'.' | b'_' | b'@' | b'-')
        });
        if !is_first_ok || !is_rest_ok {
            return Err("tenant_id must match `[a-z0-9][a-z0-9._@-]{0,95}`".to_string());
        }
        Ok(Self(normalized))
    }

    /// Construct a validated [`TenantId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates tenant identifier constraints.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
        Self::parse(raw.as_ref())
    }

    /// Validated lowercase tenant identifier string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identifier and return the owned lowercase `String`.
    #[must_use]
    pub fn into_inner(self) -> alloc::string::String {
        self.0
    }
}

impl AsRef<str> for TenantId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for TenantId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for TenantId {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for TenantId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for TenantId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}
