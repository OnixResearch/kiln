//! Validated `hc` connection identifier newtype.

use alloc::string::ToString;

/// Validated lowercase `hc` connection identifier: `[a-z0-9][a-z0-9._-]{0,63}`.
///
/// Canonicalizes ASCII uppercase to lowercase and rejects empty strings, `..`,
/// path separators (`/`, `\`), whitespace, control characters, invalid leading
/// punctuation, and lengths exceeding [`HcConnectionId::MAX_BYTES`] (`64`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HcConnectionId(alloc::string::String);

impl HcConnectionId {
    /// Maximum byte length of an `hc` connection identifier.
    pub const MAX_BYTES: usize = 64;

    /// Validate and lowercase-normalize `raw` into an [`HcConnectionId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9._-]{0,63}`
    /// (after ASCII lowercasing) or contains path separators / `..`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(alloc::format!(
                "hc_connection_id must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
            return Err("hc_connection_id must not contain path separators or `..`".to_string());
        }
        let normalized = raw.to_ascii_lowercase();
        let is_first_ok = normalized
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let is_rest_ok = normalized.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        });
        if !is_first_ok || !is_rest_ok {
            return Err("hc_connection_id must match `[a-z0-9][a-z0-9._-]{0,63}`".to_string());
        }
        Ok(Self(normalized))
    }

    /// Construct a validated [`HcConnectionId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates `hc` connection identifier constraints.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
        Self::parse(raw.as_ref())
    }

    /// Construct the reserved shared `"all"` fleet connection identifier.
    #[must_use]
    pub fn all() -> Self {
        Self(super::alpha::HC_CONNECTION_ALL_ID.to_string())
    }

    /// Validated lowercase connection identifier string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identifier and return the owned lowercase `String`.
    #[must_use]
    pub fn into_inner(self) -> alloc::string::String {
        self.0
    }

    /// Return `true` when this identifier is the reserved shared `"all"` connection.
    #[must_use]
    pub fn is_all(&self) -> bool {
        self.0 == super::alpha::HC_CONNECTION_ALL_ID
    }
}

impl AsRef<str> for HcConnectionId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for HcConnectionId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for HcConnectionId {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for HcConnectionId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for HcConnectionId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}
