//! Validated repository slug and Cairn change identifier newtypes.

use alloc::string::ToString;

/// Canonical lowercase `owner/repo` repository identifier.
///
/// Rejects empty strings, `..`, backslashes, whitespace, control characters,
/// leading/trailing dots on either segment, multi-slash paths, and lengths
/// exceeding [`RepoSlug::MAX_BYTES`] (`128`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct RepoSlug(alloc::string::String);

impl RepoSlug {
    /// Maximum byte length of a canonical repository slug.
    pub const MAX_BYTES: usize = 128;

    /// Validate and canonicalize `raw` into a lowercase `owner/repo` [`RepoSlug`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates repository slug constraints.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(alloc::format!(
                "repository must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        if raw
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace() || byte == b'\\')
            || raw.chars().any(char::is_control)
        {
            return Err(
                "repository must not contain whitespace, backslashes, or control characters"
                    .to_string(),
            );
        }
        if raw.contains("..") {
            return Err("repository must not contain `..`".to_string());
        }
        let Some((owner, repo)) = raw.split_once('/') else {
            return Err("repository must be formatted as `owner/repo`".to_string());
        };
        if repo.contains('/') {
            return Err("repository must contain exactly one `/`".to_string());
        }
        if !is_valid_repo_segment(owner) || !is_valid_repo_segment(repo) {
            return Err(
                "repository owner and name must be non-empty ASCII segments `[a-z0-9._-]` without leading/trailing `.`"
                    .to_string(),
            );
        }
        Ok(Self(alloc::format!(
            "{}/{}",
            owner.to_ascii_lowercase(),
            repo.to_ascii_lowercase()
        )))
    }

    /// Construct a validated [`RepoSlug`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates repository slug constraints.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
        Self::parse(raw.as_ref())
    }

    /// Canonical lowercase `owner/repo` string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this slug and return the owned canonical `String`.
    #[must_use]
    pub fn into_inner(self) -> alloc::string::String {
        self.0
    }
}

fn is_valid_repo_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.starts_with('.')
        && !segment.ends_with('.')
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

impl AsRef<str> for RepoSlug {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for RepoSlug {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for RepoSlug {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for RepoSlug {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated Cairn change identifier: `[a-z0-9][a-z0-9-]{0,95}`.
///
/// Rejects path separators (`/`, `\`), `..`, uppercase ASCII, control
/// characters, whitespace, and lengths exceeding [`CairnChangeId::MAX_BYTES`].
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CairnChangeId(alloc::string::String);

impl CairnChangeId {
    /// Maximum byte length of a Cairn change identifier.
    pub const MAX_BYTES: usize = 96;

    /// Validate `raw` as a [`CairnChangeId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,95}`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(alloc::format!(
                "change_id must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
            return Err("change_id must not contain path separators or `..`".to_string());
        }
        let is_first_ok = raw
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let is_rest_ok = raw
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if !is_first_ok || !is_rest_ok {
            return Err("change_id must match `[a-z0-9][a-z0-9-]{0,95}`".to_string());
        }
        Ok(Self(raw.to_string()))
    }

    /// Construct a validated [`CairnChangeId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,95}`.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
        Self::parse(raw.as_ref())
    }

    /// Validated identifier string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identifier and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> alloc::string::String {
        self.0
    }
}

impl AsRef<str> for CairnChangeId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for CairnChangeId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for CairnChangeId {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for CairnChangeId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for CairnChangeId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}
