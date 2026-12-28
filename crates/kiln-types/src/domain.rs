use alloc::string::String;
use core::fmt;
use core::ops::Deref;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize};

/// Canonical 64-character lowercase hexadecimal BLAKE3 digest.
///
/// Enforces `content_identity_core::is_blake3_hex` at construction and
/// deserialization boundaries so invalid digests cannot enter domain state.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct Blake3Hex(String);

impl Blake3Hex {
    /// Parse and validate a canonical lowercase 64-character BLAKE3 hex digest.
    pub fn new(value: impl Into<String>) -> crate::CoreResult<Self> {
        let value = value.into();
        if !content_identity_core::is_blake3_hex(&value) {
            return Err(crate::Diagnostic::new(
                "invalid_blake3_hex",
                "blake3",
                "BLAKE3 digest must be 64 lowercase hexadecimal characters",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl Deref for Blake3Hex {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for Blake3Hex {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Blake3Hex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for Blake3Hex {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for Blake3Hex {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<String> for Blake3Hex {
    fn eq(&self, other: &String) -> bool {
        self.0 == *other
    }
}

impl PartialEq<Blake3Hex> for str {
    fn eq(&self, other: &Blake3Hex) -> bool {
        self == other.0
    }
}

impl PartialEq<Blake3Hex> for &str {
    fn eq(&self, other: &Blake3Hex) -> bool {
        *self == other.0
    }
}

impl PartialEq<Blake3Hex> for String {
    fn eq(&self, other: &Blake3Hex) -> bool {
        *self == other.0
    }
}

impl TryFrom<String> for Blake3Hex {
    type Error = crate::Diagnostic;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for Blake3Hex {
    type Error = crate::Diagnostic;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl FromStr for Blake3Hex {
    type Err = crate::Diagnostic;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl From<Blake3Hex> for String {
    fn from(value: Blake3Hex) -> Self {
        value.0
    }
}

impl<'de> Deserialize<'de> for Blake3Hex {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(|diag| serde::de::Error::custom(diag.message))
    }
}

/// Canonical lowercase hexadecimal Git commit revision (40-char SHA-1 or 64-char SHA-256).
///
/// Enforces lowercase hexadecimal commit revision syntax at construction and
/// deserialization boundaries.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct GitRevision(String);

impl GitRevision {
    /// Parse and validate a canonical lowercase 40- or 64-character Git revision hex string.
    pub fn new(value: impl Into<String>) -> crate::CoreResult<Self> {
        let value = value.into();
        if !crate::is_lowercase_commit_hex(&value) {
            return Err(crate::Diagnostic::new(
                "invalid_git_revision",
                "commit_sha",
                "Git revision must be 40 or 64 lowercase hexadecimal characters",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl Deref for GitRevision {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for GitRevision {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GitRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl PartialEq<str> for GitRevision {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for GitRevision {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl PartialEq<String> for GitRevision {
    fn eq(&self, other: &String) -> bool {
        self.0 == *other
    }
}

impl PartialEq<GitRevision> for str {
    fn eq(&self, other: &GitRevision) -> bool {
        self == other.0
    }
}

impl PartialEq<GitRevision> for &str {
    fn eq(&self, other: &GitRevision) -> bool {
        *self == other.0
    }
}

impl PartialEq<GitRevision> for String {
    fn eq(&self, other: &GitRevision) -> bool {
        *self == other.0
    }
}

impl TryFrom<String> for GitRevision {
    type Error = crate::Diagnostic;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for GitRevision {
    type Error = crate::Diagnostic;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl FromStr for GitRevision {
    type Err = crate::Diagnostic;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl From<GitRevision> for String {
    fn from(value: GitRevision) -> Self {
        value.0
    }
}

impl<'de> Deserialize<'de> for GitRevision {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(|diag| serde::de::Error::custom(diag.message))
    }
}

/// Canonical `b3:`-prefixed 64-character lowercase hexadecimal BLAKE3 digest.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct B3Digest(String);

impl B3Digest {
    /// Parse and validate a `b3:`-prefixed canonical lowercase BLAKE3 digest.
    pub fn new(value: impl Into<String>) -> crate::CoreResult<Self> {
        let value = value.into();
        if !content_identity_core::is_prefixed_blake3(&value, "b3:") {
            return Err(crate::Diagnostic::new(
                "invalid_b3_digest",
                "digest",
                "digest must be `b3:` followed by 64 lowercase hexadecimal characters",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl Deref for B3Digest {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<str> for B3Digest {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for B3Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for B3Digest {
    type Error = crate::Diagnostic;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<&str> for B3Digest {
    type Error = crate::Diagnostic;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl FromStr for B3Digest {
    type Err = crate::Diagnostic;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::new(s)
    }
}

impl From<B3Digest> for String {
    fn from(value: B3Digest) -> Self {
        value.0
    }
}

impl<'de> Deserialize<'de> for B3Digest {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::new(raw).map_err(|diag| serde::de::Error::custom(diag.message))
    }
}

/// Return `true` if `value` matches a disallowed secret or credential pattern.
///
/// Shared across factory event and patchgate admission screening to keep
/// fail-closed secret-leak detection identical across adapters without
/// duplicating marker lists.
#[must_use]
pub fn contains_secret_pattern(value: &str) -> bool {
    const LITERAL_MARKERS: [&str; 17] = [
        "-----BEGIN ",
        "PRIVATE KEY-----",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AKIA",
        "ASIA",
        "sk-ant-",
        "sk-proj-",
        "xoxb-",
        "xoxp-",
        "AIza",
        "glpat-",
        "Bearer ",
    ];
    if LITERAL_MARKERS.iter().any(|marker| value.contains(marker)) {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    for key in [
        "password=",
        "passwd=",
        "secret=",
        "api_key=",
        "apikey=",
        "access_token=",
        "auth_token=",
        "private_key=",
        "authorization: basic ",
        "authorization: bearer ",
    ] {
        if lower.contains(key) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blake3_hex_validates_lowercase_64_hex() {
        let valid = "a".repeat(64);
        let parsed = Blake3Hex::new(valid.clone()).unwrap_or_else(|_| unreachable!());
        assert_eq!(parsed.as_str(), valid);
        assert_eq!(parsed, valid);
        assert_eq!(parsed, valid.as_str());
        assert!(Blake3Hex::new("A".repeat(64)).is_err());
        assert!(Blake3Hex::new("a".repeat(63)).is_err());

        let json = serde_json::to_string(&parsed).unwrap_or_else(|_| unreachable!());
        let roundtrip: Blake3Hex = serde_json::from_str(&json).unwrap_or_else(|_| unreachable!());
        assert_eq!(roundtrip, parsed);
        assert!(serde_json::from_str::<Blake3Hex>("\"not-a-digest\"").is_err());
    }

    #[test]
    fn git_revision_validates_40_or_64_lowercase_hex() {
        let sha1 = "deadbeef0123456789abcdef0123456789abcdef";
        let sha256 = "0".repeat(64);
        assert!(GitRevision::new(sha1).is_ok());
        assert!(GitRevision::new(sha256).is_ok());
        assert!(GitRevision::new("DEAD".repeat(10)).is_err());
        assert!(GitRevision::new("short").is_err());
        assert!(serde_json::from_str::<GitRevision>("\"   \"").is_err());
    }

    #[test]
    fn b3_digest_validates_prefix_and_hex() {
        let valid = alloc::format!("b3:{}", "f".repeat(64));
        assert!(B3Digest::new(valid).is_ok());
        assert!(B3Digest::new("f".repeat(64)).is_err());
        assert!(B3Digest::new(alloc::format!("b3:{}", "F".repeat(64))).is_err());
    }

    #[test]
    fn secret_pattern_detects_credentials_and_allows_benign_text() {
        assert!(contains_secret_pattern("ghp_1234567890"));
        assert!(contains_secret_pattern("Authorization: Bearer tok"));
        assert!(!contains_secret_pattern("normal commit summary"));
    }
}
