//! Validated terminal pane handle and machine label newtypes.

use alloc::string::ToString;

/// Validated native terminal pane handle: legacy `w1:p1` or `hc` ASCII
/// alphanumeric handle (e.g. `t2p`).
///
/// Rejects leading `-`, `/`, `\`, `..`, whitespace, control characters, and
/// lengths exceeding [`PaneHandle::MAX_BYTES`] (`128`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PaneHandle(alloc::string::String);

impl PaneHandle {
    /// Maximum byte length of a pane handle.
    pub const MAX_BYTES: usize = 128;

    /// Validate `raw` as a [`PaneHandle`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not a valid legacy or `hc` pane handle.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(alloc::format!(
                "pane handle must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        if raw.starts_with('-')
            || raw.contains('/')
            || raw.contains('\\')
            || raw.contains("..")
            || raw
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
        {
            return Err(
                "pane handle must not start with `-` or contain path separators, `..`, whitespace, or control characters"
                    .to_string(),
            );
        }
        let is_legacy = raw.split_once(":p").is_some_and(|(workspace, pane)| {
            !workspace.is_empty()
                && !workspace.contains(':')
                && workspace
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
                && !pane.is_empty()
                && pane.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
        let is_hc = raw.bytes().all(|byte| byte.is_ascii_alphanumeric());
        let is_rex = raw.strip_prefix("block:").is_some_and(|rest| {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
        if !is_legacy && !is_hc && !is_rex {
            return Err(
                "pane handle must be legacy `<workspace>:p<id>`, ASCII alphanumeric `hc`, or Rex `block:<id>` handle"
                    .to_string(),
            );
        }
        Ok(Self(raw.to_string()))
    }

    /// Construct a validated [`PaneHandle`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not a valid pane handle.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
        Self::parse(raw.as_ref())
    }

    /// Validated handle string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this handle and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> alloc::string::String {
        self.0
    }
}

impl AsRef<str> for PaneHandle {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for PaneHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for PaneHandle {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for PaneHandle {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for PaneHandle {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated lowercase fleet machine label: `[a-z0-9][a-z0-9-]{0,62}`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct MachineLabel(alloc::string::String);

impl MachineLabel {
    /// Maximum byte length of a DNS/Tailscale-compatible machine label.
    pub const MAX_BYTES: usize = 63;

    /// Validate `raw` as a [`MachineLabel`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,62}`.
    pub fn parse(raw: &str) -> Result<Self, alloc::string::String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(alloc::format!(
                "machine label must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        let is_first_ok = raw
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let is_rest_ok = raw
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if !is_first_ok || !is_rest_ok {
            return Err("machine label must match `[a-z0-9][a-z0-9-]{0,62}`".to_string());
        }
        Ok(Self(raw.to_string()))
    }

    /// Construct a validated [`MachineLabel`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,62}`.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, alloc::string::String> {
        Self::parse(raw.as_ref())
    }

    /// Validated label string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this label and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> alloc::string::String {
        self.0
    }
}

impl AsRef<str> for MachineLabel {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::fmt::Display for MachineLabel {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

impl core::str::FromStr for MachineLabel {
    type Err = alloc::string::String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl serde::Serialize for MachineLabel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> serde::Deserialize<'de> for MachineLabel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <alloc::string::String as serde::Deserialize>::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}
