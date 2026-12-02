//! Data structures for repository Atom publication and external subscriptions.

/// One external feed subscription and its most recent bounded entries.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedSubscription {
    pub id: String,
    pub url: String,
    pub label: String,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub fetched_at_ms: Option<u64>,
    /// Last successful fetch or 304, distinct from a failed attempt time.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub last_success_ms: Option<u64>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// HTTP entity tag returned by the feed origin, when bounded and valid.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    /// HTTP Last-Modified value returned by the feed origin.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<String>,
    /// Consecutive failed refresh attempts, used for bounded backoff.
    #[serde(default = "default_zero_u32", skip_serializing_if = "is_zero")]
    pub failures: u32,
    /// Background refresh admission; manual refresh remains available when paused.
    #[serde(default = "default_enabled", skip_serializing_if = "is_enabled")]
    pub enabled: bool,
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<FeedEntry>,
}

/// One parsed external feed entry. Text is displayed as text, never HTML.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedEntry {
    pub id: String,
    pub title: String,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedsState {
    #[serde(
        default = "std::collections::BTreeMap::new",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub subscriptions: std::collections::BTreeMap<String, FeedSubscription>,
}

impl FeedsState {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.subscriptions.is_empty()
    }
}

/// One parsed external feed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedFeed {
    pub title: Option<String>,
    pub entries: Vec<FeedEntry>,
}

/// One subscription selected for background refresh.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DueFeed {
    pub id: String,
    pub url: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
}

/// Bounds and validators for one external feed request.
#[derive(Clone, Copy, Debug)]
pub struct FetchOptions<'a> {
    pub max_bytes: usize,
    pub max_entries: usize,
    pub max_redirects: usize,
    pub timeout_seconds: u64,
    pub allow_private: bool,
    pub etag: Option<&'a str>,
    pub last_modified: Option<&'a str>,
}

/// Result of one bounded conditional feed request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FetchOutcome {
    /// The origin returned a feed body and optional validators.
    Modified {
        feed: ParsedFeed,
        etag: Option<String>,
        last_modified: Option<String>,
    },
    /// The origin confirmed the supplied validators without a body.
    NotModified {
        etag: Option<String>,
        last_modified: Option<String>,
    },
}

/// One retained run selected for a repository Atom feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedRun {
    pub id: String,
    pub project_id: String,
    pub project_label: String,
    pub ordinal: u64,
    pub updated_ms: u64,
    pub outcome: String,
    pub revision: String,
}

/// One Atom entry for a repository or the feed index.
#[derive(Debug)]
pub struct AtomItem {
    pub id: String,
    pub title: String,
    pub link: String,
    pub updated_ms: u64,
    pub summary: String,
}

fn default_none<T>() -> Option<T> {
    None
}

fn default_zero_u32() -> u32 {
    0
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

fn default_enabled() -> bool {
    true
}

fn is_enabled(value: &bool) -> bool {
    *value
}
