//! Shared `#![no_std]` + `alloc` typed wire DTOs and bounded parse-don't-validate
//! newtypes for the Fleet `/v1/*` HTTP/JSON API.
//!
//! Both the `kiln-fleet` server and external clients (such as `kiln-cockpit-gui`
//! and `kiln-web-service`) compile against these exact types so wire schemas,
//! numeric/string bounds, and field omissions (such as never serializing raw
//! `terminal_title`) are enforced at compile time rather than drifted at runtime.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;
use core::num::NonZeroU8;
use core::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::tokens::TokenRole;

/// Default operator work priority (`1..=255`).
pub const DEFAULT_OPERATOR_WORK_PRIORITY: u8 = 50;
/// Default operator attempt budget (`1..=10`).
pub const DEFAULT_OPERATOR_ATTEMPT_BUDGET: u32 = 2;
/// Reserved connection identifier for the shared fleet-wide `hc` connection.
pub const HC_CONNECTION_ALL_ID: &str = "all";

const fn default_true() -> bool {
    true
}

// ---------------------------------------------------------------------------
// Bounded parse-don't-validate newtypes
// ---------------------------------------------------------------------------

/// Bounded work queue priority (`1..=255`), backed by [`NonZeroU8`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct WorkPriority(NonZeroU8);

impl WorkPriority {
    /// Minimum valid work priority.
    pub const MIN: u8 = 1;
    /// Maximum valid work priority.
    pub const MAX: u8 = 255;

    /// Construct a validated [`WorkPriority`] from a `u8` (`1..=255`).
    ///
    /// # Errors
    /// Returns a diagnostic when `value == 0`.
    pub fn new(value: u8) -> Result<Self, String> {
        NonZeroU8::new(value)
            .map(Self)
            .ok_or_else(|| format!("work priority must be within {}..={}", Self::MIN, Self::MAX))
    }

    /// Construct a validated [`WorkPriority`] from a `u16` (`1..=255`).
    ///
    /// # Errors
    /// Returns a diagnostic when `value` is outside `1..=255`.
    pub fn from_u16(value: u16) -> Result<Self, String> {
        let byte = u8::try_from(value).map_err(|_| {
            format!(
                "work priority {value} must be within {}..={}",
                Self::MIN,
                Self::MAX
            )
        })?;
        Self::new(byte)
    }

    /// Parse a decimal string into a validated [`WorkPriority`] (`1..=255`).
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not an integer within `1..=255`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let parsed = raw.trim().parse::<u16>().map_err(|_| {
            format!(
                "work priority must be an integer within {}..={}",
                Self::MIN,
                Self::MAX
            )
        })?;
        Self::from_u16(parsed)
    }

    /// Construct from a [`NonZeroU8`] without runtime failure.
    #[must_use]
    pub const fn from_non_zero(value: NonZeroU8) -> Self {
        Self(value)
    }

    /// Default priority (`50`) for operator-admitted work items.
    #[must_use]
    pub const fn default_operator() -> Self {
        match NonZeroU8::new(DEFAULT_OPERATOR_WORK_PRIORITY) {
            Some(value) => Self(value),
            None => Self(NonZeroU8::MIN),
        }
    }

    /// Underlying priority value (`1..=255`).
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0.get()
    }

    /// Underlying priority value widened to `u16`.
    #[must_use]
    pub const fn as_u16(self) -> u16 {
        self.0.get() as u16
    }

    /// Underlying [`NonZeroU8`].
    #[must_use]
    pub const fn into_non_zero(self) -> NonZeroU8 {
        self.0
    }
}

impl Default for WorkPriority {
    fn default() -> Self {
        Self::default_operator()
    }
}

impl fmt::Display for WorkPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for WorkPriority {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<u8> for WorkPriority {
    type Error = String;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl TryFrom<u16> for WorkPriority {
    type Error = String;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        Self::from_u16(value)
    }
}

impl Serialize for WorkPriority {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u8(self.0.get())
    }
}

impl<'de> Deserialize<'de> for WorkPriority {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u64::deserialize(deserializer)?;
        let narrow = u16::try_from(raw).map_err(|_| {
            serde::de::Error::custom(format!(
                "work priority {raw} must be within {}..={}",
                Self::MIN,
                Self::MAX
            ))
        })?;
        Self::from_u16(narrow).map_err(serde::de::Error::custom)
    }
}

/// Bounded attempt budget (`1..=10`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct AttemptBudget(u32);

impl AttemptBudget {
    /// Minimum valid attempt budget.
    pub const MIN: u32 = 1;
    /// Maximum valid attempt budget.
    pub const MAX: u32 = 10;

    /// Construct a validated [`AttemptBudget`] (`1..=10`).
    ///
    /// # Errors
    /// Returns a diagnostic when `value` is outside `1..=10`.
    pub fn new(value: u32) -> Result<Self, String> {
        if (Self::MIN..=Self::MAX).contains(&value) {
            Ok(Self(value))
        } else {
            Err(format!(
                "attempt budget {value} must be within {}..={}",
                Self::MIN,
                Self::MAX
            ))
        }
    }

    /// Parse a decimal string into a validated [`AttemptBudget`] (`1..=10`).
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not an integer within `1..=10`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let parsed = raw.trim().parse::<u32>().map_err(|_| {
            format!(
                "attempt budget must be an integer within {}..={}",
                Self::MIN,
                Self::MAX
            )
        })?;
        Self::new(parsed)
    }

    /// Default attempt budget (`2`) for operator-admitted work items.
    #[must_use]
    pub const fn default_operator() -> Self {
        Self(DEFAULT_OPERATOR_ATTEMPT_BUDGET)
    }

    /// Underlying attempt count (`1..=10`).
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl Default for AttemptBudget {
    fn default() -> Self {
        Self::default_operator()
    }
}

impl fmt::Display for AttemptBudget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl FromStr for AttemptBudget {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl TryFrom<u32> for AttemptBudget {
    type Error = String;

    fn try_from(value: u32) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl Serialize for AttemptBudget {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(self.0)
    }
}

impl<'de> Deserialize<'de> for AttemptBudget {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = u32::deserialize(deserializer)?;
        Self::new(raw).map_err(serde::de::Error::custom)
    }
}

/// Canonical lowercase `owner/repo` repository identifier.
///
/// Rejects empty strings, `..`, backslashes, whitespace, control characters,
/// leading/trailing dots on either segment, multi-slash paths, and lengths
/// exceeding [`RepoSlug::MAX_BYTES`] (`128`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct RepoSlug(String);

impl RepoSlug {
    /// Maximum byte length of a canonical repository slug.
    pub const MAX_BYTES: usize = 128;

    /// Validate and canonicalize `raw` into a lowercase `owner/repo` [`RepoSlug`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates repository slug constraints.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(format!("repository must be 1..={} bytes", Self::MAX_BYTES));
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
        Ok(Self(format!(
            "{}/{}",
            owner.to_ascii_lowercase(),
            repo.to_ascii_lowercase()
        )))
    }

    /// Construct a validated [`RepoSlug`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates repository slug constraints.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        Self::parse(raw.as_ref())
    }

    /// Canonical lowercase `owner/repo` string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this slug and return the owned canonical `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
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

impl fmt::Display for RepoSlug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for RepoSlug {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for RepoSlug {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for RepoSlug {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated Cairn change identifier: `[a-z0-9][a-z0-9-]{0,95}`.
///
/// Rejects path separators (`/`, `\`), `..`, uppercase ASCII, control
/// characters, whitespace, and lengths exceeding [`CairnChangeId::MAX_BYTES`].
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CairnChangeId(String);

impl CairnChangeId {
    /// Maximum byte length of a Cairn change identifier.
    pub const MAX_BYTES: usize = 96;

    /// Validate `raw` as a [`CairnChangeId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,95}`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(format!("change_id must be 1..={} bytes", Self::MAX_BYTES));
        }
        if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
            return Err("change_id must not contain path separators or `..`".to_string());
        }
        let first_ok = raw
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let rest_ok = raw
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if !first_ok || !rest_ok {
            return Err("change_id must match `[a-z0-9][a-z0-9-]{0,95}`".to_string());
        }
        Ok(Self(raw.to_string()))
    }

    /// Construct a validated [`CairnChangeId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,95}`.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        Self::parse(raw.as_ref())
    }

    /// Validated identifier string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identifier and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for CairnChangeId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for CairnChangeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for CairnChangeId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for CairnChangeId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for CairnChangeId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated native terminal pane handle: legacy `w1:p1` or `hc` ASCII
/// alphanumeric handle (e.g. `t2p`).
///
/// Rejects leading `-`, `/`, `\`, `..`, whitespace, control characters, and
/// lengths exceeding [`PaneHandle::MAX_BYTES`] (`128`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PaneHandle(String);

impl PaneHandle {
    /// Maximum byte length of a pane handle.
    pub const MAX_BYTES: usize = 128;

    /// Validate `raw` as a [`PaneHandle`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not a valid legacy or `hc` pane handle.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(format!("pane handle must be 1..={} bytes", Self::MAX_BYTES));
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
        if !is_legacy && !is_hc {
            return Err(
                "pane handle must be legacy `<workspace>:p<id>` or ASCII alphanumeric `hc` handle"
                    .to_string(),
            );
        }
        Ok(Self(raw.to_string()))
    }

    /// Construct a validated [`PaneHandle`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not a valid pane handle.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        Self::parse(raw.as_ref())
    }

    /// Validated handle string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this handle and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for PaneHandle {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for PaneHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for PaneHandle {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for PaneHandle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PaneHandle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated lowercase fleet machine label: `[a-z0-9][a-z0-9-]{0,62}`.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct MachineLabel(String);

impl MachineLabel {
    /// Maximum byte length of a DNS/Tailscale-compatible machine label.
    pub const MAX_BYTES: usize = 63;

    /// Validate `raw` as a [`MachineLabel`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,62}`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(format!(
                "machine label must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        let first_ok = raw
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let rest_ok = raw
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');
        if !first_ok || !rest_ok {
            return Err("machine label must match `[a-z0-9][a-z0-9-]{0,62}`".to_string());
        }
        Ok(Self(raw.to_string()))
    }

    /// Construct a validated [`MachineLabel`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9-]{0,62}`.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        Self::parse(raw.as_ref())
    }

    /// Validated label string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this label and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for MachineLabel {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for MachineLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for MachineLabel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for MachineLabel {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for MachineLabel {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated 64-character lowercase ASCII hexadecimal identity (BLAKE3 digest).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HexIdentity(String);

impl HexIdentity {
    /// Exact ASCII hex length of a BLAKE3 content identity.
    pub const LEN: usize = 64;

    /// Validate `raw` as a 64-character lowercase hexadecimal [`HexIdentity`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` is not exact 64-char lowercase hex.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.len() != Self::LEN
            || !raw
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(format!(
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
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        Self::parse(raw.as_ref())
    }

    /// Validated 64-character lowercase hex slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identity and return the owned `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for HexIdentity {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for HexIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for HexIdentity {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for HexIdentity {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for HexIdentity {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated lowercase tenant identifier: `[a-z0-9][a-z0-9._@-]{0,95}`.
///
/// Canonicalizes ASCII uppercase to lowercase and rejects empty strings, `..`,
/// path separators (`/`, `\`), whitespace, control characters, invalid leading
/// punctuation, and lengths exceeding [`TenantId::MAX_BYTES`] (`96`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TenantId(String);

impl TenantId {
    /// Maximum byte length of a tenant identifier.
    pub const MAX_BYTES: usize = 96;

    /// Validate and lowercase-normalize `raw` into a [`TenantId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9._@-]{0,95}`
    /// (after ASCII lowercasing) or contains `..`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(format!("tenant_id must be 1..={} bytes", Self::MAX_BYTES));
        }
        if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
            return Err("tenant_id must not contain path separators or `..`".to_string());
        }
        let normalized = raw.to_ascii_lowercase();
        let first_ok = normalized
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let rest_ok = normalized.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || matches!(byte, b'.' | b'_' | b'@' | b'-')
        });
        if !first_ok || !rest_ok {
            return Err("tenant_id must match `[a-z0-9][a-z0-9._@-]{0,95}`".to_string());
        }
        Ok(Self(normalized))
    }

    /// Construct a validated [`TenantId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates tenant identifier constraints.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        Self::parse(raw.as_ref())
    }

    /// Validated lowercase tenant identifier string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identifier and return the owned lowercase `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }
}

impl AsRef<str> for TenantId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for TenantId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for TenantId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for TenantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// Validated lowercase `hc` connection identifier: `[a-z0-9][a-z0-9._-]{0,63}`.
///
/// Canonicalizes ASCII uppercase to lowercase and rejects empty strings, `..`,
/// path separators (`/`, `\`), whitespace, control characters, invalid leading
/// punctuation, and lengths exceeding [`HcConnectionId::MAX_BYTES`] (`64`).
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HcConnectionId(String);

impl HcConnectionId {
    /// Maximum byte length of an `hc` connection identifier.
    pub const MAX_BYTES: usize = 64;

    /// Validate and lowercase-normalize `raw` into an [`HcConnectionId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` does not match `[a-z0-9][a-z0-9._-]{0,63}`
    /// (after ASCII lowercasing) or contains path separators / `..`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > Self::MAX_BYTES {
            return Err(format!(
                "hc_connection_id must be 1..={} bytes",
                Self::MAX_BYTES
            ));
        }
        if raw.contains("..") || raw.contains('/') || raw.contains('\\') {
            return Err("hc_connection_id must not contain path separators or `..`".to_string());
        }
        let normalized = raw.to_ascii_lowercase();
        let first_ok = normalized
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        let rest_ok = normalized.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'_' | b'-')
        });
        if !first_ok || !rest_ok {
            return Err("hc_connection_id must match `[a-z0-9][a-z0-9._-]{0,63}`".to_string());
        }
        Ok(Self(normalized))
    }

    /// Construct a validated [`HcConnectionId`].
    ///
    /// # Errors
    /// Returns a diagnostic when `raw` violates `hc` connection identifier constraints.
    pub fn new(raw: impl AsRef<str>) -> Result<Self, String> {
        Self::parse(raw.as_ref())
    }

    /// Construct the reserved shared `"all"` fleet connection identifier.
    #[must_use]
    pub fn all() -> Self {
        Self(HC_CONNECTION_ALL_ID.to_string())
    }

    /// Validated lowercase connection identifier string slice.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume this identifier and return the owned lowercase `String`.
    #[must_use]
    pub fn into_inner(self) -> String {
        self.0
    }

    /// Return `true` when this identifier is the reserved shared `"all"` connection.
    #[must_use]
    pub fn is_all(&self) -> bool {
        self.0 == HC_CONNECTION_ALL_ID
    }
}

impl AsRef<str> for HcConnectionId {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl fmt::Display for HcConnectionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for HcConnectionId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl Serialize for HcConnectionId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for HcConnectionId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

// ---------------------------------------------------------------------------
// Shared typed wire DTOs
// ---------------------------------------------------------------------------

/// Scrollback position and viewport height for one Herdr pane.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WirePaneScroll {
    pub offset_from_bottom: u32,
    pub max_offset_from_bottom: u32,
    pub viewport_rows: u16,
}

/// Public wire representation of one Herdr terminal pane.
///
/// Deliberately omits raw `terminal_title` (exposing only
/// `terminal_title_stripped`), making accidental private-title serialization
/// impossible at compile time.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WireHerdrPane {
    pub pane_id: String,
    #[serde(default)]
    pub workspace_id: String,
    #[serde(default)]
    pub tab_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, alias = "label", skip_serializing_if = "Option::is_none")]
    pub pane_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_title_stripped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll: Option<WirePaneScroll>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
}

/// Coarse lifecycle classification for an attempt on the wire.
///
/// Prevents UI and API code from treating terminal or unrecognized attempts as
/// active live work.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum AttemptLifecycleState {
    Active,
    Terminal,
    #[default]
    Unknown,
}

impl AttemptLifecycleState {
    /// Classify a wire `state` / `phase` string from `/v1/attempts`.
    #[must_use]
    pub fn from_wire_state(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" | "claimed" | "executing" | "candidate_produced" | "verifying" => Self::Active,
            "terminal" | "verified" | "blocked" | "failed" | "cancelled" | "superseded" => {
                Self::Terminal
            }
            _ => Self::Unknown,
        }
    }

    /// Returns `true` strictly for live non-terminal attempts.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    /// Returns `true` strictly for finished terminal attempts.
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Terminal)
    }

    /// Canonical wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Terminal => "terminal",
            Self::Unknown => "unknown",
        }
    }
}

impl Serialize for AttemptLifecycleState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AttemptLifecycleState {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from_wire_state(&raw))
    }
}

// --- Work queue requests ---

/// Request payload for `POST /v1/work/admit`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkAdmitRequest {
    pub repository: RepoSlug,
    pub title: String,
    pub requested_outcome: String,
    #[serde(default = "WorkPriority::default_operator")]
    pub priority: WorkPriority,
    #[serde(default)]
    pub permitted_paths: Vec<String>,
    #[serde(default = "default_true")]
    pub interactive: bool,
    #[serde(default = "AttemptBudget::default_operator")]
    pub budget_attempts: AttemptBudget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<TenantId>,
}

/// Request payload for `POST /v1/work/{id}/priority`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkPriorityRequest {
    pub priority: WorkPriority,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rv: Option<u64>,
}

/// Request payload for `POST /v1/work/{id}/reset-budget`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkResetBudgetRequest {
    pub add_attempts: AttemptBudget,
}

/// Request payload for `POST /v1/work/{id}/promote-fleet`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkPromoteFleetRequest {
    pub interactive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permitted_paths: Option<Vec<String>>,
}

/// Request payload for `POST /v1/work/{id}/cancel`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkCancelRequest {
    pub reason: String,
}

// --- Dynamic Projects DTOs ---

/// Operational mode of an enrolled project in `kiln-fleet`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectMode {
    Observed,
    Dispatchable,
}

/// Origin of a project entry in the merged registry.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectSource {
    Static,
    Dynamic,
}

/// Effective project record returned by `GET /v1/projects` and `POST /v1/projects/enroll`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectRecordDto {
    pub repository: String,
    pub project: String,
    #[serde(default)]
    pub checkout: Option<String>,
    pub mode: ProjectMode,
    pub source: ProjectSource,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub cairn_detected: bool,
    #[serde(default)]
    pub added_at_ms: u64,
}

/// Request payload for `POST /v1/projects/enroll`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectEnrollRequest {
    pub repository: RepoSlug,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout: Option<String>,
    pub mode: ProjectMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rv: Option<u64>,
}

/// Request payload for `POST /v1/projects/remove`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectRemoveRequest {
    pub repository: RepoSlug,
    #[serde(default)]
    pub cancel_queued_work: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rv: Option<u64>,
}

/// Per-repository summary of Cairn auto-import results returned by
/// `POST /v1/projects/sync-cairns`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CairnAutoImportSummaryDto {
    pub repository: String,
    #[serde(default)]
    pub imported: Vec<String>,
    #[serde(default)]
    pub skipped: Vec<String>,
    #[serde(default)]
    pub failed: Vec<String>,
    #[serde(default)]
    pub total_scanned: usize,
    #[serde(default)]
    pub imported_at_ms: u64,
}

/// Request payload for `POST /v1/projects/sync-cairns`.
///
/// When `repository` is `None`, all enrolled projects are scanned and synced.
/// When `include_incomplete` is `false`, only `Ready` changes are imported;
/// when `true`, `Tasks` and `Design` changes are also imported so DAG
/// parents and children are visible.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectsSyncCairnsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default)]
    pub include_incomplete: bool,
}

/// Aggregated response payload for `POST /v1/projects/sync-cairns`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProjectsSyncCairnsResponse {
    pub summaries: Vec<CairnAutoImportSummaryDto>,
    pub total_imported: usize,
    pub total_skipped: usize,
    pub total_failed: usize,
}

// --- Cairn lifecycle DTOs ---

/// Editable markdown artifact inside a Cairn change directory.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnArtifactKind {
    Proposal,
    Design,
    Tasks,
}

impl CairnArtifactKind {
    /// Canonical relative filename inside `.cairn/changes/<change_id>/`.
    #[must_use]
    pub const fn filename(self) -> &'static str {
        match self {
            Self::Proposal => "proposal.md",
            Self::Design => "design.md",
            Self::Tasks => "tasks.md",
        }
    }
}

/// Dependency mutation operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnDependAction {
    Add,
    Remove,
}

/// Lifecycle stage of a Cairn change package.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnStage {
    Proposal,
    Design,
    Tasks,
    Ready,
    Archived,
}

/// Summary row returned by `GET /v1/cairn/changes` and mutation endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CairnChangeSummaryDto {
    pub repository: String,
    pub change_id: String,
    pub stage: CairnStage,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub has_proposal: bool,
    #[serde(default)]
    pub has_design: bool,
    #[serde(default)]
    pub has_tasks: bool,
    #[serde(default)]
    pub task_done: u32,
    #[serde(default)]
    pub task_total: u32,
    #[serde(default)]
    pub tasks_complete: bool,
    #[serde(default)]
    pub launchable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_block_reason: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub updated_ms: u64,
}

/// One parsed markdown checklist item from `tasks.md`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CairnTaskItemDto {
    pub index: usize,
    pub done: bool,
    pub text: String,
}

/// Full change inspection payload returned by `GET /v1/cairn/detail`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CairnChangeDetailDto {
    pub repository: String,
    pub change_id: String,
    pub stage: CairnStage,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub tasks_complete: bool,
    #[serde(default)]
    pub proposal: String,
    #[serde(default)]
    pub design: String,
    #[serde(default)]
    pub tasks: String,
    #[serde(default)]
    pub task_items: Vec<CairnTaskItemDto>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub specs: Vec<String>,
}

/// Gate validation result returned by `POST /v1/cairn/validate`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CairnValidationResultDto {
    pub repository: String,
    pub change_id: String,
    pub passed: bool,
    pub stage: CairnStage,
    #[serde(default)]
    pub errors: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub task_done: u32,
    #[serde(default)]
    pub task_total: u32,
    #[serde(default)]
    pub tasks_complete: bool,
}

/// Request payload for `POST /v1/cairn/create`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnCreateRequest {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    pub request: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
}

/// Request payload for `POST /v1/cairn/artifact`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnArtifactRequest {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    pub artifact: CairnArtifactKind,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_blake3: Option<String>,
}

/// Request payload for `POST /v1/cairn/validate`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnValidateRequest {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
}

/// Request payload for `POST /v1/cairn/depend`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnDependRequest {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    pub dependency: CairnChangeId,
    pub action: CairnDependAction,
}

/// Request payload for `POST /v1/cairn/promote`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnPromoteRequest {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    #[serde(default = "WorkPriority::default_operator")]
    pub priority: WorkPriority,
    #[serde(default = "default_true")]
    pub interactive: bool,
    #[serde(default)]
    pub permitted_paths: Vec<String>,
    #[serde(default = "AttemptBudget::default_operator")]
    pub budget_attempts: AttemptBudget,
}

/// Request payload for `POST /v1/cairn/archive`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnArchiveRequest {
    pub repository: RepoSlug,
    pub change_id: CairnChangeId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// --- Merge Train DTOs ---

/// Request payload for `POST /v1/merge-train/pause`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainPauseRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Request payload for `POST /v1/merge-train/resume`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainResumeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

/// Request payload for `POST /v1/merge-train/flush`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainFlushRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
}

/// Request payload for `POST /v1/merge-train/dequeue`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainDequeueRequest {
    pub pr_number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Cumulative merge train counters returned inside [`MergeTrainStatusDto`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainMetricsDto {
    pub enqueued_total: u64,
    pub landed_total: u64,
    pub auto_dequeued_sync_total: u64,
    pub mechanical_autofix_total: u64,
    pub logic_kickback_total: u64,
    pub batch_ci_runs_total: u64,
    pub bisect_ejected_total: u64,
    pub interacting_pair_ejected_total: u64,
    pub target_drift_invalidations_total: u64,
    pub total_wait_ms: u64,
    pub conflict_iterations_total: u64,
    #[serde(default)]
    pub conflict_aware_reorders_total: u64,
}

/// Path matcher for deterministic allowlisting of mechanically regenerable files.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", content = "pattern", rename_all = "snake_case")]
pub enum MergeTrainPathMatchRuleDto {
    /// Matches one exact repository-relative path (e.g. `"Cargo.lock"`).
    Exact(String),
    /// Matches paths ending with the given suffix (e.g. `"*.lock"`).
    GlobSuffix(String),
    /// Matches paths inside a directory prefix.
    Prefix(String),
}

/// One mechanical conflict allowlist rule returned inside [`MergeTrainPolicySummaryDto`].
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct MergeTrainAllowlistRuleDto {
    pub matcher: MergeTrainPathMatchRuleDto,
    pub regenerator_id: String,
}

/// Read-only merge train policy summary returned inside [`MergeTrainStatusDto`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainPolicySummaryDto {
    #[serde(default)]
    pub grouping_mode: String,
    #[serde(default)]
    pub max_batch_size: usize,
    #[serde(default)]
    pub batch_wait_ms: u64,
    #[serde(default)]
    pub green_window_ms: u64,
    #[serde(default)]
    pub max_conflict_iterations: u32,
    #[serde(default)]
    pub max_fifo_skips: u32,
    #[serde(default)]
    pub allowlist_rules_count: usize,
    #[serde(default)]
    pub allowlist_rules: Vec<MergeTrainAllowlistRuleDto>,
}

/// One queued PR skipped during conflict-aware next-batch selection preview.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainSkippedPrPreviewDto {
    pub pr_number: u64,
    #[serde(default)]
    pub overlapping_paths: Vec<String>,
    #[serde(default)]
    pub overlapping_prs: Vec<u64>,
    #[serde(default)]
    pub fifo_skips: u32,
    #[serde(default)]
    pub is_barrier: bool,
}

/// Pure preview of the next speculative batch that would be selected from the queue.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainNextBatchPreviewDto {
    #[serde(default)]
    pub planned_prs: Vec<u64>,
    #[serde(default)]
    pub skipped_prs: Vec<MergeTrainSkippedPrPreviewDto>,
    #[serde(default)]
    pub barrier_pr: Option<u64>,
    #[serde(default)]
    pub wait_remaining_ms: u64,
    #[serde(default)]
    pub flush_ready: bool,
}

/// One conflicted file location reported inside [`MergeTrainEventDto`].
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct MergeTrainConflictLocationDto {
    pub path: String,
    #[serde(default)]
    pub line: Option<u32>,
}

/// One structured merge train lifecycle event returned inside [`MergeTrainStatusDto`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainEventDto {
    #[serde(default)]
    pub schema_version: u16,
    pub kind: String,
    #[serde(default)]
    pub repository: String,
    #[serde(default)]
    pub target_branch: String,
    #[serde(default)]
    pub timestamp_ms: u64,
    #[serde(default)]
    pub batch_id: Option<String>,
    #[serde(default)]
    pub pr_numbers: Vec<u64>,
    #[serde(default)]
    pub landed_sha: Option<String>,
    #[serde(default)]
    pub base_sha: Option<String>,
    #[serde(default)]
    pub conflicts: Vec<MergeTrainConflictLocationDto>,
    #[serde(default)]
    pub actor: Option<String>,
    #[serde(default)]
    pub details: Option<String>,
}

/// One admitted pull request waiting in or being tested by the merge train.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainEntryDto {
    pub pr_number: u64,
    pub repository: String,
    pub target_branch: String,
    pub head_sha: String,
    #[serde(default)]
    pub change_id: Option<String>,
    pub author: String,
    #[serde(default)]
    pub reviewed: bool,
    #[serde(default)]
    pub last_green_ms: u64,
    #[serde(default)]
    pub enqueued_at_ms: u64,
    #[serde(default)]
    pub touched_paths: Vec<String>,
    #[serde(default)]
    pub fifo_skips: u32,
}

/// One queued merge-train entry paired with its 1-based FIFO position.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MergeTrainQueuedEntryDto {
    pub position: usize,
    pub entry: MergeTrainEntryDto,
}

/// Read-only status summary snapshot returned by `GET /v1/merge-train/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MergeTrainStatusDto {
    pub schema_version: u16,
    pub repository: Option<String>,
    pub target_branch: String,
    pub target_base_sha: Option<String>,
    pub paused: bool,
    pub paused_by: Option<String>,
    pub paused_reason: Option<String>,
    pub paused_at_ms: Option<u64>,
    pub active_batch: Option<serde_json::Value>,
    pub bisect: Option<serde_json::Value>,
    pub queue: Vec<MergeTrainQueuedEntryDto>,
    pub metrics: MergeTrainMetricsDto,
    #[serde(default)]
    pub policy: Option<MergeTrainPolicySummaryDto>,
    #[serde(default)]
    pub next_batch_preview: Option<MergeTrainNextBatchPreviewDto>,
    #[serde(default)]
    pub recent_events: Vec<MergeTrainEventDto>,
}

// --- Window control requests ---

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/send`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSendTextRequest {
    pub text: String,
}

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/keys`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowSendKeysRequest {
    pub keys: Vec<String>,
}

// --- Multi-user identity, bulk windows, pane floor control, presence & fairness DTOs ---

/// Effective caller identity and capability flags returned by `GET /v1/whoami`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CallerWhoamiDto {
    pub principal: String,
    pub machine: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_id: Option<String>,
    pub role: TokenRole,
    #[serde(default)]
    pub allowed_repos: Vec<String>,
    pub can_mutate_work: bool,
    pub can_write_cairn: bool,
    pub can_manage_projects: bool,
    pub can_control_panes: bool,
    pub is_admin: bool,
}

/// Cached terminal window listing for one fleet host inside [`BulkWindowsResponse`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BulkWindowsHostDto {
    pub machine: String,
    #[serde(default)]
    pub windows: Vec<WireHerdrPane>,
    #[serde(default)]
    pub cached_at_ms: u64,
    #[serde(default)]
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Multi-host terminal window snapshot returned by `GET /v1/windows`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BulkWindowsResponse {
    #[serde(default)]
    pub rv: u64,
    #[serde(default)]
    pub cached_at_ms: u64,
    #[serde(default)]
    pub hosts: Vec<BulkWindowsHostDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/control/acquire`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaneControlAcquireRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
    #[serde(default)]
    pub force: bool,
}

/// Request payload for `POST /v1/machines/{name}/windows/{pane}/control/release`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaneControlReleaseRequest {
    #[serde(default)]
    pub force: bool,
}

/// Live pane floor-control state returned by pane control GET/acquire/release endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PaneControlStateDto {
    pub machine: String,
    pub pane_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_machine: Option<String>,
    #[serde(default)]
    pub fence: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<u64>,
    #[serde(default)]
    pub observers: Vec<String>,
    #[serde(default)]
    pub observer_count: usize,
}

/// Request payload for `POST /v1/presence`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PresenceHeartbeatRequest {
    pub view: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_id: Option<String>,
}

/// Active multi-user presence entry returned by `GET /v1/presence` and `POST /v1/presence`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PresenceEntryDto {
    pub principal: String,
    pub machine_of_caller: String,
    pub view: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_id: Option<String>,
    pub expires_ms: u64,
}

/// Per-tenant active usage, quota, queue depth, and dominant share percentage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TenantUsageDto {
    pub tenant: String,
    pub weight: u32,
    pub active_attempts: usize,
    pub max_active_attempts: usize,
    pub active_gpu_slots: usize,
    pub max_gpu_slots: usize,
    pub queued_work: usize,
    pub dominant_share_pct: u8,
}

/// Fleet-wide DRF fairness status snapshot returned by `GET /v1/fairness`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct FairnessStatusDto {
    pub total_attempt_slots: usize,
    pub active_attempts: usize,
    pub total_gpu_slots: usize,
    pub active_gpu_slots: usize,
    #[serde(default)]
    pub tenants: Vec<TenantUsageDto>,
}

// --- Session claim renewal DTOs ---

/// Request payload for `POST /v1/claims/renew-session`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenewSessionRequest {
    pub session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease_minutes: Option<u64>,
}

/// Summary of one renewed claim returned inside [`RenewSessionResponse`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RenewedClaimSummaryDto {
    pub identity: HexIdentity,
    pub scope: String,
    pub previous_fence: u64,
    pub fence: u64,
    pub expires_ms: u64,
    pub next_renew_after_ms: u64,
}

/// Response payload for `POST /v1/claims/renew-session`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RenewSessionResponse {
    pub session: String,
    #[serde(default)]
    pub renewed: Vec<RenewedClaimSummaryDto>,
    #[serde(default)]
    pub skipped: Vec<String>,
}

// --- Slurm cluster observation and job submission DTOs ---

/// Observed capacity and state of one Slurm partition returned inside [`SlurmClusterStatusDto`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmPartitionDto {
    pub name: String,
    pub state: String,
    pub nodes_idle: u32,
    pub nodes_allocated: u32,
    pub nodes_total: u32,
    pub cpus_idle: u32,
    pub cpus_total: u32,
    pub gpus_idle: u32,
    pub gpus_total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_time_minutes: Option<u32>,
}

/// Summary of one Slurm job observed by Kiln.
///
/// Kiln's BLAKE3 `correlation_id` is the primary identity; the provider-native
/// Slurm job identifier is carried strictly as `external_ref`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmJobSummaryDto {
    pub correlation_id: String,
    pub external_ref: String,
    pub name: String,
    pub partition: String,
    pub state: String,
    pub phase: String,
    pub cpus: u32,
    pub memory_mb: u64,
    #[serde(default)]
    pub gpus: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_limit_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_list: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

/// Cluster-wide Slurm capacity, partition, and active-job snapshot returned by `GET /v1/slurm/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmClusterStatusDto {
    pub configured: bool,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cluster: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_partition: Option<String>,
    #[serde(default)]
    pub allowed_partitions: Vec<String>,
    #[serde(default)]
    pub active_jobs: usize,
    #[serde(default)]
    pub max_in_flight: usize,
    #[serde(default)]
    pub cached_at_ms: u64,
    #[serde(default)]
    pub partitions: Vec<SlurmPartitionDto>,
    #[serde(default)]
    pub jobs: Vec<SlurmJobSummaryDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Request payload for `POST /v1/slurm/submit`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmSubmitRequest {
    pub partition: String,
    pub cpus: u32,
    pub memory_mb: u64,
    #[serde(default)]
    pub gpus: u32,
    pub time_limit_minutes: u32,
    pub command: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_id: Option<HexIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tenant: Option<TenantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rv: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on_job_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_id: Option<String>,
}

/// Request payload for `POST /v1/slurm/jobs/{id}/cancel`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmCancelRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Detailed Slurm job inspection payload returned by `GET /v1/slurm/jobs/{id}`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmJobDetailDto {
    pub job: SlurmJobSummaryDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdout_tail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stderr_tail: Option<String>,
}

/// Request payload for `POST /v1/slurm/cairn-dag/launch`.
///
/// Launches a coding-agent Slurm DAG wave for one repository's Cairn changes.
/// When `root_change_id` is `None`, all eligible non-archived Cairn changes
/// are planned and launched in topological DAG order.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmCairnDagLaunchRequest {
    pub repository: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root_change_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partition: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_limit_minutes: Option<u32>,
    #[serde(default)]
    pub dry_run: bool,
}

/// Per-node launch outcome in [`SlurmCairnDagLaunchResponse`].
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmCairnDagNodeDto {
    pub change_id: String,
    pub stage: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm_job_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dependency_expr: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
}

/// Response payload for `POST /v1/slurm/cairn-dag/launch`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmCairnDagLaunchResponse {
    pub wave_id: String,
    pub repository: String,
    pub agent_kind: String,
    pub partition: String,
    pub dry_run: bool,
    pub submitted_count: usize,
    pub skipped_count: usize,
    pub nodes: Vec<SlurmCairnDagNodeDto>,
}

// --- Per-user and shared `hc` connection DTOs ---

/// Ownership scope of an `hc` terminal connection profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HcConnectionScope {
    All,
    User,
}

/// Configured `hc` connection profile returned by `GET /v1/hc/connections`
/// and mutation endpoints.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HcConnectionProfileDto {
    pub id: String,
    pub owner: String,
    pub label: String,
    pub scope: HcConnectionScope,
    pub backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_machine: Option<String>,
    #[serde(default)]
    pub active: bool,
    pub source: String,
    #[serde(default)]
    pub created_at_ms: u64,
}

/// Request payload for `POST /v1/hc/connections/register`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HcConnectionRegisterRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<HcConnectionId>,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<TenantId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<MachineLabel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rv: Option<u64>,
}

/// Request payload for `POST /v1/hc/connections/remove`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HcConnectionRemoveRequest {
    pub id: HcConnectionId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_rv: Option<u64>,
}

/// Response payload for `GET /v1/hc/connections`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct HcConnectionsListResponse {
    #[serde(default)]
    pub rv: u64,
    #[serde(default)]
    pub active_principal: String,
    #[serde(default)]
    pub connections: Vec<HcConnectionProfileDto>,
}

const _: () = {
    assert!(WorkPriority::MIN == 1);
    assert!(WorkPriority::MAX == 255);
    assert!(WorkPriority::default_operator().get() == DEFAULT_OPERATOR_WORK_PRIORITY);
    assert!(AttemptBudget::MIN == 1);
    assert!(AttemptBudget::MAX == 10);
    assert!(AttemptBudget::default_operator().get() == DEFAULT_OPERATOR_ATTEMPT_BUDGET);
    assert!(RepoSlug::MAX_BYTES == 128);
    assert!(CairnChangeId::MAX_BYTES == 96);
    assert!(PaneHandle::MAX_BYTES == 128);
    assert!(MachineLabel::MAX_BYTES == 63);
    assert!(HexIdentity::LEN == 64);
    assert!(TenantId::MAX_BYTES == 96);
    assert!(HcConnectionId::MAX_BYTES == 64);
};

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    #[test]
    fn work_priority_validates_bounds_and_deserialization() {
        assert_eq!(WorkPriority::new(1).map(WorkPriority::get), Ok(1));
        assert_eq!(WorkPriority::new(255).map(WorkPriority::get), Ok(255));
        assert!(WorkPriority::new(0).is_err());
        assert!(WorkPriority::from_u16(0).is_err());
        assert!(WorkPriority::from_u16(256).is_err());
        assert_eq!(WorkPriority::parse("42").map(WorkPriority::get), Ok(42));
        assert!(WorkPriority::parse("0").is_err());
        assert!(WorkPriority::parse("256").is_err());
        assert!(WorkPriority::parse("abc").is_err());

        let parsed: Result<WorkPriority, _> = serde_json::from_str("90");
        assert_eq!(parsed.map(WorkPriority::get).ok(), Some(90));
        assert!(serde_json::from_str::<WorkPriority>("0").is_err());
        assert!(serde_json::from_str::<WorkPriority>("256").is_err());
        assert!(serde_json::from_str::<WorkPriority>("-1").is_err());
    }

    #[test]
    fn attempt_budget_validates_bounds_and_deserialization() {
        assert_eq!(AttemptBudget::new(1).map(AttemptBudget::get), Ok(1));
        assert_eq!(AttemptBudget::new(10).map(AttemptBudget::get), Ok(10));
        assert!(AttemptBudget::new(0).is_err());
        assert!(AttemptBudget::new(11).is_err());
        assert_eq!(AttemptBudget::parse("3").map(AttemptBudget::get), Ok(3));
        assert!(AttemptBudget::parse("0").is_err());
        assert!(AttemptBudget::parse("11").is_err());

        let parsed: Result<AttemptBudget, _> = serde_json::from_str("5");
        assert_eq!(parsed.map(AttemptBudget::get).ok(), Some(5));
        assert!(serde_json::from_str::<AttemptBudget>("0").is_err());
        assert!(serde_json::from_str::<AttemptBudget>("11").is_err());
        assert!(serde_json::from_str::<AttemptBudget>("-2").is_err());
    }

    #[test]
    fn repo_slug_canonicalizes_and_rejects_malformed() {
        let slug = RepoSlug::parse("OnixResearch/Kiln");
        assert_eq!(slug.as_ref().map(RepoSlug::as_str), Ok("onixresearch/kiln"));
        assert_eq!(
            RepoSlug::parse("onix/my.repo_1-a")
                .as_ref()
                .map(RepoSlug::as_str),
            Ok("onix/my.repo_1-a")
        );

        let oversized = format!("owner/{}", "a".repeat(RepoSlug::MAX_BYTES));
        for bad in [
            "",
            "no-slash",
            "a/b/c",
            "../escape",
            "owner/..repo",
            ".hidden/repo",
            "owner/.hidden",
            "owner/repo.",
            "owner/re po",
            "owner/re\npo",
            "owner\\repo",
            "owner/\0repo",
            oversized.as_str(),
        ] {
            assert!(
                RepoSlug::parse(bad).is_err(),
                "expected reject for `{bad:?}`"
            );
            let json = serde_json::to_string(bad).unwrap_or_default();
            assert!(
                serde_json::from_str::<RepoSlug>(&json).is_err(),
                "expected serde reject for `{bad:?}`"
            );
        }
    }

    #[test]
    fn cairn_change_id_rejects_traversal_uppercase_and_control() {
        assert_eq!(
            CairnChangeId::parse("add-router-2")
                .as_ref()
                .map(CairnChangeId::as_str),
            Ok("add-router-2")
        );
        let max_valid = "a".repeat(CairnChangeId::MAX_BYTES);
        assert!(CairnChangeId::parse(&max_valid).is_ok());
        let too_long = "a".repeat(CairnChangeId::MAX_BYTES + 1);
        for bad in [
            "",
            "-leading-dash",
            "BadUpper",
            "a/b",
            "a\\b",
            "..",
            "a..b",
            "a_b",
            "a b",
            "a\nb",
            "a\0b",
            too_long.as_str(),
        ] {
            assert!(
                CairnChangeId::parse(bad).is_err(),
                "expected reject for `{bad:?}`"
            );
        }
    }

    #[test]
    fn pane_handle_accepts_legacy_and_hc_and_rejects_unsafe() {
        assert_eq!(
            PaneHandle::parse("w1:p1").as_ref().map(PaneHandle::as_str),
            Ok("w1:p1")
        );
        assert_eq!(
            PaneHandle::parse("ws_01-a:p99")
                .as_ref()
                .map(PaneHandle::as_str),
            Ok("ws_01-a:p99")
        );
        assert_eq!(
            PaneHandle::parse("t2p").as_ref().map(PaneHandle::as_str),
            Ok("t2p")
        );
        let too_long = "t".repeat(PaneHandle::MAX_BYTES + 1);
        for bad in [
            "",
            "-help",
            "--flag",
            "w1/p1",
            "w1\\p1",
            "w1..p1",
            "w1:p",
            ":p1",
            "w1:p1:p2",
            "t2 p",
            "t2\np",
            "t2\0p",
            too_long.as_str(),
        ] {
            assert!(
                PaneHandle::parse(bad).is_err(),
                "expected reject for `{bad:?}`"
            );
        }
    }

    #[test]
    fn machine_label_and_hex_identity_validate_strictly() {
        assert_eq!(
            MachineLabel::parse("britton-desktop")
                .as_ref()
                .map(MachineLabel::as_str),
            Ok("britton-desktop")
        );
        assert_eq!(
            MachineLabel::parse("aspen3")
                .as_ref()
                .map(MachineLabel::as_str),
            Ok("aspen3")
        );
        let too_long = "a".repeat(MachineLabel::MAX_BYTES + 1);
        for bad in ["", "-bad", "Aspen3", "a_b", "a/b", "a.b", too_long.as_str()] {
            assert!(
                MachineLabel::parse(bad).is_err(),
                "expected reject for `{bad:?}`"
            );
        }

        let valid_hex = "0123456789abcdef".repeat(4);
        assert_eq!(
            HexIdentity::parse(&valid_hex)
                .as_ref()
                .map(HexIdentity::as_str),
            Ok(valid_hex.as_str())
        );
        let upper_hex = "0123456789ABCDEF".repeat(4);
        let short_hex = "a".repeat(63);
        let long_hex = "a".repeat(65);
        for bad in [
            "",
            upper_hex.as_str(),
            short_hex.as_str(),
            long_hex.as_str(),
            "g".repeat(64).as_str(),
        ] {
            assert!(
                HexIdentity::parse(bad).is_err(),
                "expected reject for `{bad:?}`"
            );
        }
    }

    #[test]
    fn wire_herdr_pane_never_serializes_raw_terminal_title() {
        let raw_json = r#"{
            "pane_id": "t2p",
            "workspace_id": "ws-1",
            "tab_id": "tab-1",
            "agent_status": "working",
            "label": "build",
            "terminal_title": "SECRET RAW TITLE",
            "terminal_title_stripped": "safe title",
            "scroll": { "offset_from_bottom": 4, "max_offset_from_bottom": 100, "viewport_rows": 40 }
        }"#;
        let pane: WireHerdrPane = match serde_json::from_str(raw_json) {
            Ok(v) => v,
            Err(err) => {
                assert_eq!(err.to_string(), "");
                return;
            }
        };
        assert_eq!(pane.pane_id, "t2p");
        assert_eq!(pane.pane_label.as_deref(), Some("build"));
        assert_eq!(pane.terminal_title_stripped.as_deref(), Some("safe title"));

        let serialized = serde_json::to_string(&pane).unwrap_or_default();
        assert!(!serialized.contains("SECRET RAW TITLE"));
        assert!(!serialized.contains("\"terminal_title\""));
        assert!(serialized.contains("\"terminal_title_stripped\""));
    }

    #[test]
    fn attempt_lifecycle_state_distinguishes_active_terminal_unknown() {
        for active in [
            "active",
            "claimed",
            "executing",
            "candidate_produced",
            "verifying",
        ] {
            let state = AttemptLifecycleState::from_wire_state(active);
            assert_eq!(state, AttemptLifecycleState::Active);
            assert!(state.is_active());
            assert!(!state.is_terminal());
        }
        for terminal in [
            "terminal",
            "verified",
            "blocked",
            "failed",
            "cancelled",
            "superseded",
        ] {
            let state = AttemptLifecycleState::from_wire_state(terminal);
            assert_eq!(state, AttemptLifecycleState::Terminal);
            assert!(!state.is_active());
            assert!(state.is_terminal());
        }
        for unknown in ["", "mystery", "unknown"] {
            let state = AttemptLifecycleState::from_wire_state(unknown);
            assert_eq!(state, AttemptLifecycleState::Unknown);
            assert!(!state.is_active());
            assert!(!state.is_terminal());
        }
    }

    #[test]
    fn request_dtos_roundtrip_and_enforce_newtype_invariants() {
        let admit: Result<WorkAdmitRequest, _> = serde_json::from_str(
            r#"{
                "repository": "Onix/Kiln",
                "title": "Fix bug",
                "requested_outcome": "Bug fixed"
            }"#,
        );
        assert!(admit.is_ok());
        if let Ok(req) = admit {
            assert_eq!(req.repository.as_str(), "onix/kiln");
            assert_eq!(req.priority.get(), DEFAULT_OPERATOR_WORK_PRIORITY);
            assert_eq!(req.budget_attempts.get(), DEFAULT_OPERATOR_ATTEMPT_BUDGET);
            assert!(req.interactive);
            assert_eq!(req.permitted_paths, Vec::<String>::new());
        }

        // Priority 0 and 256 fail deserialization before core logic runs.
        assert!(serde_json::from_str::<WorkPriorityRequest>(r#"{"priority": 0}"#).is_err());
        assert!(serde_json::from_str::<WorkPriorityRequest>(r#"{"priority": 256}"#).is_err());
        assert!(serde_json::from_str::<WorkResetBudgetRequest>(r#"{"add_attempts": 0}"#).is_err());
        assert!(serde_json::from_str::<WorkResetBudgetRequest>(r#"{"add_attempts": 11}"#).is_err());
        assert!(
            serde_json::from_str::<CairnValidateRequest>(
                r#"{"repository": "onix/kiln", "change_id": "../bad"}"#
            )
            .is_err()
        );

        let keys = WindowSendKeysRequest {
            keys: vec!["ctrl+c".to_string()],
        };
        let encoded = serde_json::to_string(&keys).unwrap_or_default();
        assert_eq!(
            serde_json::from_str::<WindowSendKeysRequest>(&encoded).ok(),
            Some(keys)
        );
    }

    #[test]
    fn tenant_id_normalizes_and_rejects_invalid_values() {
        assert_eq!(
            TenantId::parse("Alice.Smith_1@Onix-Research.dev")
                .as_ref()
                .map(TenantId::as_str),
            Ok("alice.smith_1@onix-research.dev")
        );
        let parsed: Result<TenantId, _> = serde_json::from_str(r#""Bob-Team@Onix.io""#);
        assert_eq!(
            parsed.as_ref().map(TenantId::as_str).ok(),
            Some("bob-team@onix.io")
        );

        let max_valid = "a".repeat(TenantId::MAX_BYTES);
        assert!(TenantId::parse(&max_valid).is_ok());
        let too_long = "a".repeat(TenantId::MAX_BYTES + 1);

        for bad in [
            "",
            "-leading",
            ".leading",
            "_leading",
            "@leading",
            "alice..bob",
            "alice/bob",
            "alice\\bob",
            "alice bob",
            "alice\nbob",
            "alice:bob",
            too_long.as_str(),
        ] {
            assert!(
                TenantId::parse(bad).is_err(),
                "expected reject for `{bad:?}`"
            );
            let json = serde_json::to_string(bad).unwrap_or_default();
            assert!(
                serde_json::from_str::<TenantId>(&json).is_err(),
                "expected serde reject for `{bad:?}`"
            );
        }
    }

    #[test]
    fn multi_user_optional_fields_and_dtos_roundtrip() {
        let admit: Result<WorkAdmitRequest, _> = serde_json::from_str(
            r#"{
                "repository": "Onix/Kiln",
                "title": "Fairness work",
                "requested_outcome": "Scheduled",
                "tenant": "Alice@Onix.dev"
            }"#,
        );
        assert!(admit.is_ok());
        if let Ok(req) = admit {
            assert_eq!(
                req.tenant.as_ref().map(TenantId::as_str),
                Some("alice@onix.dev")
            );
        }

        // Backward-compatible omission of optional multi-user CAS/tenant fields.
        let prio: Result<WorkPriorityRequest, _> = serde_json::from_str(r#"{"priority": 10}"#);
        assert_eq!(prio.ok().and_then(|r| r.expected_rv), None);
        let prio_cas: Result<WorkPriorityRequest, _> =
            serde_json::from_str(r#"{"priority": 10, "expected_rv": 42}"#);
        assert_eq!(prio_cas.ok().and_then(|r| r.expected_rv), Some(42));

        let enroll: Result<ProjectEnrollRequest, _> =
            serde_json::from_str(r#"{"repository": "onix/kiln", "mode": "observed"}"#);
        assert_eq!(enroll.ok().and_then(|r| r.expected_rv), None);

        let remove: Result<ProjectRemoveRequest, _> =
            serde_json::from_str(r#"{"repository": "onix/kiln", "expected_rv": 7}"#);
        assert_eq!(remove.ok().and_then(|r| r.expected_rv), Some(7));

        let artifact: Result<CairnArtifactRequest, _> = serde_json::from_str(
            r#"{
                "repository": "onix/kiln",
                "change_id": "add-fairness",
                "artifact": "design",
                "content": "hello",
                "expected_blake3": "abc"
            }"#,
        );
        assert_eq!(
            artifact.ok().and_then(|r| r.expected_blake3),
            Some("abc".to_string())
        );

        let whoami = CallerWhoamiDto {
            principal: "alice@onix.dev".to_string(),
            machine: "dev-laptop".to_string(),
            user_login: Some("alice@onix.dev".to_string()),
            token_id: None,
            role: TokenRole::RepoWriter,
            allowed_repos: vec!["onixresearch/*".to_string()],
            can_mutate_work: true,
            can_write_cairn: true,
            can_manage_projects: false,
            can_control_panes: true,
            is_admin: false,
        };
        let encoded = serde_json::to_string(&whoami).unwrap_or_default();
        assert_eq!(
            serde_json::from_str::<CallerWhoamiDto>(&encoded).ok(),
            Some(whoami)
        );

        let acquire: Result<PaneControlAcquireRequest, _> = serde_json::from_str("{}");
        assert_eq!(
            acquire.ok(),
            Some(PaneControlAcquireRequest {
                ttl_ms: None,
                force: false,
            })
        );
        let release: Result<PaneControlReleaseRequest, _> = serde_json::from_str("{}");
        assert_eq!(
            release.ok(),
            Some(PaneControlReleaseRequest { force: false })
        );

        let bulk = BulkWindowsResponse {
            rv: 9,
            cached_at_ms: 1_000,
            hosts: vec![BulkWindowsHostDto {
                machine: "aspen3".to_string(),
                windows: Vec::new(),
                cached_at_ms: 1_000,
                stale: false,
                error: None,
            }],
            connection: None,
            owner: None,
        };
        let bulk_json = serde_json::to_string(&bulk).unwrap_or_default();
        assert!(!bulk_json.contains("\"connection\""));
        assert!(!bulk_json.contains("\"owner\""));
        assert_eq!(
            serde_json::from_str::<BulkWindowsResponse>(&bulk_json).ok(),
            Some(bulk)
        );
    }

    #[test]
    fn renew_session_dtos_roundtrip_and_reject_invalid_payloads() {
        let minimal: Result<RenewSessionRequest, _> =
            serde_json::from_str(r#"{"session":"sess-42"}"#);
        assert_eq!(
            minimal.ok(),
            Some(RenewSessionRequest {
                session: "sess-42".to_string(),
                tool: None,
                lease_minutes: None,
            })
        );

        let full = RenewSessionRequest {
            session: "sess-42".to_string(),
            tool: Some("antigravity".to_string()),
            lease_minutes: Some(30),
        };
        let encoded_req = serde_json::to_string(&full).unwrap_or_default();
        assert_eq!(
            serde_json::from_str::<RenewSessionRequest>(&encoded_req).ok(),
            Some(full)
        );

        // Omit optional None fields when serializing.
        let minimal_req = RenewSessionRequest {
            session: "sess-1".to_string(),
            tool: None,
            lease_minutes: None,
        };
        let minimal_json = serde_json::to_string(&minimal_req).unwrap_or_default();
        assert!(!minimal_json.contains("\"tool\""));
        assert!(!minimal_json.contains("\"lease_minutes\""));

        // Negative: unknown fields and missing required session are rejected.
        assert!(
            serde_json::from_str::<RenewSessionRequest>(
                r#"{"session":"sess-1","unexpected":true}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<RenewSessionRequest>(r#"{"tool":"omp"}"#).is_err());

        // Response DTO positive roundtrip + negative malformed HexIdentity rejection.
        let valid_hex = "0123456789abcdef".repeat(4);
        let identity = match HexIdentity::parse(&valid_hex) {
            Ok(id) => id,
            Err(err) => {
                assert_eq!(err, "");
                return;
            }
        };
        let response = RenewSessionResponse {
            session: "sess-42".to_string(),
            renewed: vec![RenewedClaimSummaryDto {
                identity,
                scope: "onixresearch/kiln crates/kiln-fleet-core".to_string(),
                previous_fence: 1802,
                fence: 1803,
                expires_ms: 1_700_000_000_000,
                next_renew_after_ms: 600_000,
            }],
            skipped: vec!["already-expired".to_string()],
        };
        let encoded_resp = serde_json::to_string(&response).unwrap_or_default();
        assert_eq!(
            serde_json::from_str::<RenewSessionResponse>(&encoded_resp).ok(),
            Some(response)
        );

        assert!(
            serde_json::from_str::<RenewedClaimSummaryDto>(
                r#"{
                    "identity": "not-64-hex",
                    "scope": "onixresearch/kiln .",
                    "previous_fence": 1,
                    "fence": 2,
                    "expires_ms": 1000,
                    "next_renew_after_ms": 300
                }"#
            )
            .is_err()
        );
    }

    #[test]
    fn slurm_dtos_roundtrip_and_enforce_request_bounds() {
        let valid_hex = "0123456789abcdef".repeat(4);
        let submit: Result<SlurmSubmitRequest, _> = serde_json::from_str(&format!(
            r#"{{
                "partition": "gpu-a100",
                "cpus": 8,
                "memory_mb": 32768,
                "gpus": 2,
                "time_limit_minutes": 60,
                "command": ["nix", "build"],
                "work_id": "{valid_hex}",
                "tenant": "Alice@Onix.dev",
                "job_label": "train-wave-1",
                "expected_rv": 14
            }}"#
        ));
        assert!(submit.is_ok());
        if let Ok(req) = submit {
            assert_eq!(req.partition, "gpu-a100");
            assert_eq!(req.gpus, 2);
            assert_eq!(
                req.work_id.as_ref().map(HexIdentity::as_str),
                Some(valid_hex.as_str())
            );
            assert_eq!(
                req.tenant.as_ref().map(TenantId::as_str),
                Some("alice@onix.dev")
            );
            assert_eq!(req.expected_rv, Some(14));
            let encoded = serde_json::to_string(&req).unwrap_or_default();
            assert_eq!(
                serde_json::from_str::<SlurmSubmitRequest>(&encoded).ok(),
                Some(req)
            );
        }

        // Default gpus = 0 when omitted.
        let cpu_only: Result<SlurmSubmitRequest, _> = serde_json::from_str(
            r#"{
                "partition": "cpu",
                "cpus": 4,
                "memory_mb": 4096,
                "time_limit_minutes": 15,
                "command": ["cargo", "test"]
            }"#,
        );
        assert_eq!(cpu_only.ok().map(|req| req.gpus), Some(0));

        // Negative: malformed work_id, malformed tenant, and unknown fields rejected.
        assert!(
            serde_json::from_str::<SlurmSubmitRequest>(
                r#"{
                    "partition": "gpu",
                    "cpus": 4,
                    "memory_mb": 4096,
                    "time_limit_minutes": 15,
                    "command": ["echo"],
                    "work_id": "not-hex"
                }"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<SlurmSubmitRequest>(
                r#"{
                    "partition": "gpu",
                    "cpus": 4,
                    "memory_mb": 4096,
                    "time_limit_minutes": 15,
                    "command": ["echo"],
                    "tenant": "../escape"
                }"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<SlurmSubmitRequest>(
                r#"{
                    "partition": "gpu",
                    "cpus": 4,
                    "memory_mb": 4096,
                    "time_limit_minutes": 15,
                    "command": ["echo"],
                    "unknown_field": 1
                }"#
            )
            .is_err()
        );

        let empty_cancel: Result<SlurmCancelRequest, _> = serde_json::from_str("{}");
        assert_eq!(empty_cancel.ok(), Some(SlurmCancelRequest { reason: None }));
        assert!(serde_json::from_str::<SlurmCancelRequest>(r#"{"bogus":true}"#).is_err());

        let job = SlurmJobSummaryDto {
            correlation_id: valid_hex,
            external_ref: "slurm-12345".to_string(),
            name: "kiln-train".to_string(),
            partition: "gpu-a100".to_string(),
            state: "RUNNING".to_string(),
            phase: "running".to_string(),
            cpus: 8,
            memory_mb: 32_768,
            gpus: 2,
            tenant: Some("alice@onix.dev".to_string()),
            work_id: None,
            elapsed_secs: Some(120),
            time_limit_minutes: Some(60),
            node_list: Some("gpu01".to_string()),
            exit_code: None,
        };
        let status = SlurmClusterStatusDto {
            configured: true,
            enabled: true,
            cluster: Some("onix-hpc".to_string()),
            default_partition: Some("gpu-a100".to_string()),
            allowed_partitions: vec!["gpu-a100".to_string(), "cpu".to_string()],
            active_jobs: 1,
            max_in_flight: 16,
            cached_at_ms: 1_700_000_000_000,
            partitions: vec![SlurmPartitionDto {
                name: "gpu-a100".to_string(),
                state: "up".to_string(),
                nodes_idle: 3,
                nodes_allocated: 1,
                nodes_total: 4,
                cpus_idle: 96,
                cpus_total: 128,
                gpus_idle: 6,
                gpus_total: 8,
                max_time_minutes: Some(1_440),
            }],
            jobs: vec![job.clone()],
            error: None,
        };
        let status_json = serde_json::to_string(&status).unwrap_or_default();
        assert_eq!(
            serde_json::from_str::<SlurmClusterStatusDto>(&status_json).ok(),
            Some(status)
        );

        let detail = SlurmJobDetailDto {
            job,
            stdout_tail: Some("step 10/10 ok\n".to_string()),
            stderr_tail: None,
        };
        let detail_json = serde_json::to_string(&detail).unwrap_or_default();
        assert!(!detail_json.contains("\"stderr_tail\""));
        assert_eq!(
            serde_json::from_str::<SlurmJobDetailDto>(&detail_json).ok(),
            Some(detail)
        );
    }

    #[test]
    fn hc_connection_id_normalizes_and_rejects_invalid_values() {
        let all = HcConnectionId::all();
        assert_eq!(all.as_str(), HC_CONNECTION_ALL_ID);
        assert!(all.is_all());

        let parsed_all = HcConnectionId::parse("ALL");
        assert_eq!(parsed_all.as_ref().map(HcConnectionId::as_str), Ok("all"));
        assert_eq!(parsed_all.as_ref().map(HcConnectionId::is_all), Ok(true));

        let user = HcConnectionId::new("Alice.Dev_01-local");
        assert_eq!(
            user.as_ref().map(HcConnectionId::as_str),
            Ok("alice.dev_01-local")
        );
        assert_eq!(user.as_ref().map(HcConnectionId::is_all), Ok(false));

        let from_json: Result<HcConnectionId, _> = serde_json::from_str(r#""Work.Host-1""#);
        assert_eq!(
            from_json.as_ref().map(HcConnectionId::as_str).ok(),
            Some("work.host-1")
        );

        let max_valid = "a".repeat(HcConnectionId::MAX_BYTES);
        assert!(HcConnectionId::parse(&max_valid).is_ok());
        let too_long = "a".repeat(HcConnectionId::MAX_BYTES + 1);

        for bad in [
            "",
            "-leading",
            ".leading",
            "_leading",
            "alice..bob",
            "alice/bob",
            "alice\\bob",
            "alice@onix",
            "alice bob",
            "alice\nbob",
            "alice\0bob",
            "alice:1",
            too_long.as_str(),
        ] {
            assert!(
                HcConnectionId::parse(bad).is_err(),
                "expected reject for `{bad:?}`"
            );
            let json = serde_json::to_string(bad).unwrap_or_default();
            assert!(
                serde_json::from_str::<HcConnectionId>(&json).is_err(),
                "expected serde reject for `{bad:?}`"
            );
        }
    }

    #[test]
    fn hc_connection_dtos_roundtrip_and_enforce_bounds() {
        // Scope enum snake_case serde.
        assert_eq!(
            serde_json::to_string(&HcConnectionScope::All)
                .ok()
                .as_deref(),
            Some("\"all\"")
        );
        assert_eq!(
            serde_json::to_string(&HcConnectionScope::User)
                .ok()
                .as_deref(),
            Some("\"user\"")
        );
        assert_eq!(
            serde_json::from_str::<HcConnectionScope>("\"all\"").ok(),
            Some(HcConnectionScope::All)
        );
        assert_eq!(
            serde_json::from_str::<HcConnectionScope>("\"user\"").ok(),
            Some(HcConnectionScope::User)
        );
        assert!(serde_json::from_str::<HcConnectionScope>("\"fleet\"").is_err());

        // Minimal register request omits optional fields cleanly.
        let minimal_reg: Result<HcConnectionRegisterRequest, _> =
            serde_json::from_str(r#"{"label":"Alice Laptop"}"#);
        assert_eq!(
            minimal_reg.ok(),
            Some(HcConnectionRegisterRequest {
                id: None,
                label: "Alice Laptop".to_string(),
                owner: None,
                machine: None,
                socket_path: None,
                herdr_machine: None,
                expected_rv: None,
            })
        );

        // Full register request normalizes id/owner and roundtrips.
        let full_reg: Result<HcConnectionRegisterRequest, _> = serde_json::from_str(
            r#"{
                "id": "Alice-Main.1",
                "label": "Alice Primary HC",
                "owner": "Alice@Onix.dev",
                "machine": "aspen3",
                "socket_path": "/run/user/1000/hc.sock",
                "herdr_machine": "aspen3",
                "expected_rv": 17
            }"#,
        );
        assert!(full_reg.is_ok());
        if let Ok(req) = full_reg {
            assert_eq!(
                req.id.as_ref().map(HcConnectionId::as_str),
                Some("alice-main.1")
            );
            assert_eq!(
                req.owner.as_ref().map(TenantId::as_str),
                Some("alice@onix.dev")
            );
            assert_eq!(
                req.machine.as_ref().map(MachineLabel::as_str),
                Some("aspen3")
            );
            assert_eq!(req.expected_rv, Some(17));
            let encoded = serde_json::to_string(&req).unwrap_or_default();
            assert_eq!(
                serde_json::from_str::<HcConnectionRegisterRequest>(&encoded).ok(),
                Some(req)
            );
        }

        // Negative register requests: invalid id, invalid owner, invalid machine, unknown field, missing label.
        assert!(
            serde_json::from_str::<HcConnectionRegisterRequest>(
                r#"{"id":"../escape","label":"bad"}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<HcConnectionRegisterRequest>(
                r#"{"label":"bad","owner":"../escape"}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<HcConnectionRegisterRequest>(
                r#"{"label":"bad","machine":"ASPEN3"}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<HcConnectionRegisterRequest>(
                r#"{"label":"ok","unexpected":true}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<HcConnectionRegisterRequest>(r#"{"id":"work"}"#).is_err());

        // Remove request positive & negative.
        let remove: Result<HcConnectionRemoveRequest, _> =
            serde_json::from_str(r#"{"id":"Work_1","expected_rv":9}"#);
        assert!(remove.is_ok());
        if let Ok(req) = remove {
            assert_eq!(req.id.as_str(), "work_1");
            assert_eq!(req.expected_rv, Some(9));
            let encoded = serde_json::to_string(&req).unwrap_or_default();
            assert_eq!(
                serde_json::from_str::<HcConnectionRemoveRequest>(&encoded).ok(),
                Some(req)
            );
        }
        assert!(serde_json::from_str::<HcConnectionRemoveRequest>(r#"{"id":"bad/id"}"#).is_err());
        assert!(
            serde_json::from_str::<HcConnectionRemoveRequest>(r#"{"id":"work","extra":1}"#)
                .is_err()
        );
        assert!(serde_json::from_str::<HcConnectionRemoveRequest>(r#"{}"#).is_err());

        // List response + profile DTO roundtrip.
        let list = HcConnectionsListResponse {
            rv: 42,
            active_principal: "alice@onix.dev".to_string(),
            connections: vec![
                HcConnectionProfileDto {
                    id: HC_CONNECTION_ALL_ID.to_string(),
                    owner: "fleet".to_string(),
                    label: "All Fleet".to_string(),
                    scope: HcConnectionScope::All,
                    backend: "fleet".to_string(),
                    machine: None,
                    socket_path: None,
                    herdr_machine: None,
                    active: true,
                    source: "builtin".to_string(),
                    created_at_ms: 0,
                },
                HcConnectionProfileDto {
                    id: "alice-dev".to_string(),
                    owner: "alice@onix.dev".to_string(),
                    label: "Alice Dev".to_string(),
                    scope: HcConnectionScope::User,
                    backend: "hc_socket".to_string(),
                    machine: Some("britton-desktop".to_string()),
                    socket_path: Some("/run/user/1000/hc.sock".to_string()),
                    herdr_machine: Some("britton-desktop".to_string()),
                    active: true,
                    source: "dynamic".to_string(),
                    created_at_ms: 1_700_000_000_000,
                },
            ],
        };
        let list_json = serde_json::to_string(&list).unwrap_or_default();
        assert_eq!(
            serde_json::from_str::<HcConnectionsListResponse>(&list_json).ok(),
            Some(list)
        );

        // BulkWindowsResponse backward-compatible old JSON + new connection/owner fields.
        let legacy_bulk: Result<BulkWindowsResponse, _> =
            serde_json::from_str(r#"{"rv":3,"cached_at_ms":100,"hosts":[]}"#);
        assert_eq!(
            legacy_bulk.ok(),
            Some(BulkWindowsResponse {
                rv: 3,
                cached_at_ms: 100,
                hosts: Vec::new(),
                connection: None,
                owner: None,
            })
        );
        let scoped_bulk = BulkWindowsResponse {
            rv: 4,
            cached_at_ms: 200,
            hosts: Vec::new(),
            connection: Some("alice-dev".to_string()),
            owner: Some("alice@onix.dev".to_string()),
        };
        let scoped_json = serde_json::to_string(&scoped_bulk).unwrap_or_default();
        assert!(scoped_json.contains("\"connection\":\"alice-dev\""));
        assert!(scoped_json.contains("\"owner\":\"alice@onix.dev\""));
        assert_eq!(
            serde_json::from_str::<BulkWindowsResponse>(&scoped_json).ok(),
            Some(scoped_bulk)
        );
    }
}
