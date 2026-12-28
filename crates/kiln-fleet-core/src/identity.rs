//! Validated domain identity newtypes for fleet orchestration (`no_std + alloc`).

use alloc::string::String;
use core::fmt;

/// Maximum byte length accepted for a [`GitRevision`] token.
pub const MAX_GIT_REVISION_BYTES: usize = 128;

/// Validated Git revision / commit SHA token.
///
/// Serializes transparently as a JSON string so wire schemas remain unchanged
/// while Rust APIs enforce domain typing at boundaries.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(transparent)]
pub struct GitRevision(String);

impl GitRevision {
    /// Parse a non-empty bounded ASCII Git revision / commit SHA token.
    ///
    /// # Errors
    /// Returns a static diagnostic message if `value` is empty, exceeds
    /// [`MAX_GIT_REVISION_BYTES`], or contains whitespace/control/non-ASCII bytes.
    pub fn parse(value: impl Into<String>) -> Result<Self, &'static str> {
        let raw = value.into();
        if !crate::support::bounded_token(&raw, MAX_GIT_REVISION_BYTES) {
            return Err("git revision must be a non-empty bounded ASCII token");
        }
        Ok(Self(raw))
    }

    /// Borrow the underlying revision token.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Borrow the underlying UTF-8 bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        self.0.as_bytes()
    }

    /// Consume into the owned string representation.
    #[must_use]
    pub fn into_string(self) -> String {
        self.0
    }

    /// Re-check bounded token validity (useful after `serde` deserialization).
    #[must_use]
    pub fn is_valid_token(&self) -> bool {
        crate::support::bounded_token(&self.0, MAX_GIT_REVISION_BYTES)
    }
}

impl AsRef<str> for GitRevision {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::borrow::Borrow<str> for GitRevision {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl core::ops::Deref for GitRevision {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.as_str()
    }
}

impl fmt::Display for GitRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<&str> for GitRevision {
    type Error = &'static str;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl TryFrom<String> for GitRevision {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(value)
    }
}

impl PartialEq<str> for GitRevision {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for GitRevision {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for GitRevision {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn git_revision_accepts_bounded_tokens_and_rejects_empty_or_whitespace() {
        assert!(GitRevision::parse("deadbeef01234567").is_ok());
        assert!(GitRevision::parse("").is_err());
        assert!(GitRevision::parse("bad sha").is_err());
        assert!(GitRevision::parse("bad\nsha").is_err());
    }
}
