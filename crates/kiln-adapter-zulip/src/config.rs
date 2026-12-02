//! Pure configuration model and bounded validation for the Kiln Zulip adapter.
//!
//! Credentials live exclusively on disk at `api_key_file` and are wrapped in
//! [`ApiKey`] (`ZeroizeOnDrop`, redacted `Debug`/`Display`, never `Serialize`).
//! HTTPS is enforced by default; plain HTTP is permitted only for loopback
//! addresses (`localhost`, `127.0.0.1`, `[::1]`) when `allow_insecure_local_http`
//! is explicitly enabled for local tests.

use std::collections::BTreeSet;
use std::fmt;
use std::path::PathBuf;

use kiln_fleet_core::wire_types::RepoSlug;
use serde::{Deserialize, Serialize};
use url::{Host, Url};
use zeroize::Zeroizing;

/// Canonical schema version tag for [`ZulipAdapterConfig`].
pub const ZULIP_CONFIG_SCHEMA: &str = "kiln.zulip-adapter.v1";

pub const DEFAULT_CLAIMS_STREAM: &str = "kiln-claims";
pub const DEFAULT_ANNOUNCE_STREAM: &str = "kiln-announce";
pub const DEFAULT_GENERAL_STREAM: &str = "kiln-general";
pub const DEFAULT_SWARMS_STREAM: &str = "kiln-swarms";
pub const DEFAULT_MERGE_TRAIN_STREAM: &str = "kiln-merge-train";
pub const DEFAULT_INTAKE_STREAM: &str = "kiln-intake";
pub const DEFAULT_ANNOUNCE_TOPIC: &str = "fleet";
pub const DEFAULT_COMMAND_PREFIX: &str = "/kiln";
pub const DEFAULT_MENTION_TRIGGER: &str = "@kiln";

/// Zulip server-enforced default maximum message size in UTF-8 bytes.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 10_000;
pub const MIN_MESSAGE_BYTES: usize = 256;
pub const MAX_MESSAGE_BYTES_LIMIT: usize = 10_000;

/// Zulip server-enforced maximum topic length in UTF-8 bytes.
pub const DEFAULT_MAX_TOPIC_BYTES: usize = 60;
pub const MIN_TOPIC_BYTES: usize = 16;
pub const MAX_TOPIC_BYTES_LIMIT: usize = 60;

pub const DEFAULT_MAX_EVENT_BATCH: usize = 100;
pub const MAX_EVENT_BATCH_LIMIT: usize = 500;

pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const MIN_RESPONSE_BYTES: usize = 4_096;
pub const MAX_RESPONSE_BYTES_LIMIT: usize = 8 * 1024 * 1024;

pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 15_000;
pub const MIN_REQUEST_TIMEOUT_MS: u64 = 250;
pub const MAX_REQUEST_TIMEOUT_MS: u64 = 120_000;

pub const DEFAULT_LONG_POLL_TIMEOUT_MS: u64 = 90_000;
pub const MIN_LONG_POLL_TIMEOUT_MS: u64 = 500;
pub const MAX_LONG_POLL_TIMEOUT_MS: u64 = 300_000;

pub const DEFAULT_WATCH_WAIT_MS: u64 = 15_000;
pub const MIN_WATCH_WAIT_MS: u64 = 250;
pub const MAX_WATCH_WAIT_MS: u64 = 30_000;

pub const DEFAULT_DEDUP_CAPACITY: usize = 2_048;
pub const MIN_DEDUP_CAPACITY: usize = 32;
pub const MAX_DEDUP_CAPACITY: usize = 16_384;

pub const DEFAULT_MAX_RETRIES: u32 = 3;
pub const MAX_RETRIES_LIMIT: u32 = 10;

pub const DEFAULT_BASE_BACKOFF_MS: u64 = 500;
pub const MIN_BASE_BACKOFF_MS: u64 = 10;
pub const MAX_BASE_BACKOFF_MS: u64 = 60_000;

pub const DEFAULT_MAX_BACKOFF_MS: u64 = 30_000;
pub const MIN_MAX_BACKOFF_MS: u64 = 100;
pub const MAX_MAX_BACKOFF_MS: u64 = 300_000;

pub const MAX_STREAM_NAME_BYTES: usize = 60;
pub const MAX_EMAIL_BYTES: usize = 254;
pub const MAX_TRIGGER_BYTES: usize = 32;
pub const MAX_ALLOWLIST_ENTRIES: usize = 256;
pub const MAX_API_KEY_BYTES: usize = 512;

/// Configuration validation error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConfigError {
    pub field: &'static str,
    pub message: String,
}

impl ConfigError {
    #[must_use]
    pub fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid {}: {}", self.field, self.message)
    }
}

impl std::error::Error for ConfigError {}

/// Secret API key or bearer token loaded from a file on disk.
///
/// Zeroized on drop, never serialized, and always redacted in `Debug`/`Display`.
#[derive(Clone, Eq, PartialEq)]
pub struct ApiKey(Zeroizing<String>);

impl ApiKey {
    /// Validate and wrap raw secret text read from disk (trimmed of trailing newlines).
    ///
    /// # Errors
    /// Returns [`ConfigError`] when empty, multi-line, containing control
    /// characters, or exceeding [`MAX_API_KEY_BYTES`].
    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(ConfigError::new("api_key", "secret must not be empty"));
        }
        if trimmed.len() > MAX_API_KEY_BYTES {
            return Err(ConfigError::new(
                "api_key",
                format!("secret exceeds maximum length of {MAX_API_KEY_BYTES} bytes"),
            ));
        }
        if trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err(ConfigError::new(
                "api_key",
                "secret must be a single token free of whitespace and control characters",
            ));
        }
        Ok(Self(Zeroizing::new(trimmed.to_owned())))
    }

    /// Expose the raw secret strictly for outbound HTTP header construction.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ApiKey(<redacted>)")
    }
}

impl fmt::Display for ApiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Sender authorization tier evaluated fail-closed against allowlists.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SenderRole {
    /// The bridge's own bot email — always ignored to prevent reply loops.
    SelfBot,
    /// Explicitly listed in `admin_senders` — read and write commands permitted.
    Admin,
    /// Explicitly listed in `allowed_senders` — read commands and intake permitted.
    AllowedReader,
    /// Not listed in any allowlist — denied fail-closed.
    Unauthorized,
}

/// Zulip stream routing table for mirrored Kiln domains.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamRoutingConfig {
    #[serde(default = "default_claims_stream")]
    pub claims_stream: String,
    #[serde(default = "default_announce_stream")]
    pub announce_stream: String,
    #[serde(default = "default_general_stream")]
    pub general_stream: String,
    #[serde(default = "default_swarms_stream")]
    pub swarms_stream: String,
    #[serde(default = "default_merge_train_stream")]
    pub merge_train_stream: String,
    #[serde(default = "default_intake_stream")]
    pub intake_stream: String,
}

impl Default for StreamRoutingConfig {
    fn default() -> Self {
        Self {
            claims_stream: default_claims_stream(),
            announce_stream: default_announce_stream(),
            general_stream: default_general_stream(),
            swarms_stream: default_swarms_stream(),
            merge_train_stream: default_merge_train_stream(),
            intake_stream: default_intake_stream(),
        }
    }
}

impl StreamRoutingConfig {
    /// Validate every configured stream name.
    ///
    /// # Errors
    /// Returns [`ConfigError`] when any stream name is empty, oversized, or
    /// contains control characters.
    pub fn validate(&self) -> Result<(), ConfigError> {
        for (field, name) in [
            ("streams.claims_stream", self.claims_stream.as_str()),
            ("streams.announce_stream", self.announce_stream.as_str()),
            ("streams.general_stream", self.general_stream.as_str()),
            ("streams.swarms_stream", self.swarms_stream.as_str()),
            (
                "streams.merge_train_stream",
                self.merge_train_stream.as_str(),
            ),
            ("streams.intake_stream", self.intake_stream.as_str()),
        ] {
            validate_stream_name(field, name)?;
        }
        Ok(())
    }
}

/// Deterministic topic formatting and intake defaults.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicFormattingConfig {
    #[serde(default = "default_max_topic_bytes")]
    pub max_topic_bytes: usize,
    #[serde(default = "default_announce_topic")]
    pub announce_topic: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_intake_repo: Option<String>,
}

impl Default for TopicFormattingConfig {
    fn default() -> Self {
        Self {
            max_topic_bytes: default_max_topic_bytes(),
            announce_topic: default_announce_topic(),
            default_intake_repo: None,
        }
    }
}

impl TopicFormattingConfig {
    /// Validate topic limits and optional default intake repository.
    ///
    /// # Errors
    /// Returns [`ConfigError`] on out-of-range topic bounds or invalid repo slug.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(MIN_TOPIC_BYTES..=MAX_TOPIC_BYTES_LIMIT).contains(&self.max_topic_bytes) {
            return Err(ConfigError::new(
                "topics.max_topic_bytes",
                format!("must be within {MIN_TOPIC_BYTES}..={MAX_TOPIC_BYTES_LIMIT}"),
            ));
        }
        validate_bounded_line(
            "topics.announce_topic",
            &self.announce_topic,
            self.max_topic_bytes,
        )?;
        if let Some(repo) = &self.default_intake_repo {
            RepoSlug::parse(repo)
                .map_err(|msg| ConfigError::new("topics.default_intake_repo", msg))?;
        }
        Ok(())
    }
}

/// Named transport, payload, and deduplication limits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    #[serde(default = "default_max_message_bytes")]
    pub max_message_bytes: usize,
    #[serde(default = "default_max_event_batch")]
    pub max_event_batch: usize,
    #[serde(default = "default_max_response_bytes")]
    pub max_response_bytes: usize,
    #[serde(default = "default_request_timeout_ms")]
    pub request_timeout_ms: u64,
    #[serde(default = "default_long_poll_timeout_ms")]
    pub long_poll_timeout_ms: u64,
    #[serde(default = "default_watch_wait_ms")]
    pub watch_wait_ms: u64,
    #[serde(default = "default_dedup_capacity")]
    pub dedup_capacity: usize,
}

impl Default for LimitsConfig {
    fn default() -> Self {
        Self {
            max_message_bytes: default_max_message_bytes(),
            max_event_batch: default_max_event_batch(),
            max_response_bytes: default_max_response_bytes(),
            request_timeout_ms: default_request_timeout_ms(),
            long_poll_timeout_ms: default_long_poll_timeout_ms(),
            watch_wait_ms: default_watch_wait_ms(),
            dedup_capacity: default_dedup_capacity(),
        }
    }
}

impl LimitsConfig {
    /// Validate every numeric limit against named bounds.
    ///
    /// # Errors
    /// Returns [`ConfigError`] when any bound is out of range.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(MIN_MESSAGE_BYTES..=MAX_MESSAGE_BYTES_LIMIT).contains(&self.max_message_bytes) {
            return Err(ConfigError::new(
                "limits.max_message_bytes",
                format!("must be within {MIN_MESSAGE_BYTES}..={MAX_MESSAGE_BYTES_LIMIT}"),
            ));
        }
        if !(1..=MAX_EVENT_BATCH_LIMIT).contains(&self.max_event_batch) {
            return Err(ConfigError::new(
                "limits.max_event_batch",
                format!("must be within 1..={MAX_EVENT_BATCH_LIMIT}"),
            ));
        }
        if !(MIN_RESPONSE_BYTES..=MAX_RESPONSE_BYTES_LIMIT).contains(&self.max_response_bytes) {
            return Err(ConfigError::new(
                "limits.max_response_bytes",
                format!("must be within {MIN_RESPONSE_BYTES}..={MAX_RESPONSE_BYTES_LIMIT}"),
            ));
        }
        if !(MIN_REQUEST_TIMEOUT_MS..=MAX_REQUEST_TIMEOUT_MS).contains(&self.request_timeout_ms) {
            return Err(ConfigError::new(
                "limits.request_timeout_ms",
                format!("must be within {MIN_REQUEST_TIMEOUT_MS}..={MAX_REQUEST_TIMEOUT_MS}"),
            ));
        }
        if !(MIN_LONG_POLL_TIMEOUT_MS..=MAX_LONG_POLL_TIMEOUT_MS)
            .contains(&self.long_poll_timeout_ms)
        {
            return Err(ConfigError::new(
                "limits.long_poll_timeout_ms",
                format!("must be within {MIN_LONG_POLL_TIMEOUT_MS}..={MAX_LONG_POLL_TIMEOUT_MS}"),
            ));
        }
        if !(MIN_WATCH_WAIT_MS..=MAX_WATCH_WAIT_MS).contains(&self.watch_wait_ms) {
            return Err(ConfigError::new(
                "limits.watch_wait_ms",
                format!("must be within {MIN_WATCH_WAIT_MS}..={MAX_WATCH_WAIT_MS}"),
            ));
        }
        if !(MIN_DEDUP_CAPACITY..=MAX_DEDUP_CAPACITY).contains(&self.dedup_capacity) {
            return Err(ConfigError::new(
                "limits.dedup_capacity",
                format!("must be within {MIN_DEDUP_CAPACITY}..={MAX_DEDUP_CAPACITY}"),
            ));
        }
        Ok(())
    }
}

/// Bounded retry and rate-limit backoff policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicyConfig {
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    #[serde(default = "default_base_backoff_ms")]
    pub base_backoff_ms: u64,
    #[serde(default = "default_max_backoff_ms")]
    pub max_backoff_ms: u64,
    #[serde(default = "default_true")]
    pub respect_retry_after: bool,
}

impl Default for RetryPolicyConfig {
    fn default() -> Self {
        Self {
            max_retries: default_max_retries(),
            base_backoff_ms: default_base_backoff_ms(),
            max_backoff_ms: default_max_backoff_ms(),
            respect_retry_after: true,
        }
    }
}

impl RetryPolicyConfig {
    /// Validate retry count and backoff window invariants.
    ///
    /// # Errors
    /// Returns [`ConfigError`] on out-of-range retry/backoff settings.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.max_retries > MAX_RETRIES_LIMIT {
            return Err(ConfigError::new(
                "retry.max_retries",
                format!("must be at most {MAX_RETRIES_LIMIT}"),
            ));
        }
        if !(MIN_BASE_BACKOFF_MS..=MAX_BASE_BACKOFF_MS).contains(&self.base_backoff_ms) {
            return Err(ConfigError::new(
                "retry.base_backoff_ms",
                format!("must be within {MIN_BASE_BACKOFF_MS}..={MAX_BASE_BACKOFF_MS}"),
            ));
        }
        if !(MIN_MAX_BACKOFF_MS..=MAX_MAX_BACKOFF_MS).contains(&self.max_backoff_ms) {
            return Err(ConfigError::new(
                "retry.max_backoff_ms",
                format!("must be within {MIN_MAX_BACKOFF_MS}..={MAX_MAX_BACKOFF_MS}"),
            ));
        }
        if self.base_backoff_ms > self.max_backoff_ms {
            return Err(ConfigError::new(
                "retry.base_backoff_ms",
                "base_backoff_ms must not exceed max_backoff_ms",
            ));
        }
        Ok(())
    }
}

/// Complete operator configuration for `kiln-adapter-zulip`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZulipAdapterConfig {
    #[serde(default = "default_schema")]
    pub schema: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Zulip server base URL (e.g. `https://chat.onix.dev`).
    pub site_url: String,
    /// Permit plain HTTP strictly for loopback hosts (`localhost`, `127.0.0.1`, `[::1]`).
    #[serde(default)]
    pub allow_insecure_local_http: bool,
    /// Bot account email used for HTTP Basic auth and self-message loop suppression.
    pub bot_email: String,
    /// Absolute path to the file containing the Zulip bot API key.
    pub api_key_file: PathBuf,
    #[serde(default)]
    pub streams: StreamRoutingConfig,
    #[serde(default)]
    pub topics: TopicFormattingConfig,
    /// Fail-closed read-access sender allowlist (emails normalized case-insensitively).
    #[serde(default)]
    pub allowed_senders: BTreeSet<String>,
    /// Fail-closed admin write-access sender allowlist (implicitly also permitted read commands).
    #[serde(default)]
    pub admin_senders: BTreeSet<String>,
    #[serde(default = "default_command_prefix")]
    pub command_prefix: String,
    #[serde(default = "default_mention_trigger")]
    pub mention_trigger: String,
    #[serde(default)]
    pub limits: LimitsConfig,
    #[serde(default)]
    pub retry: RetryPolicyConfig,
}

impl ZulipAdapterConfig {
    /// Parse a JSON byte slice and validate the configuration without performing I/O.
    ///
    /// # Errors
    /// Returns [`ConfigError`] for malformed JSON, unknown fields, or invalid values.
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ConfigError> {
        let config: Self = serde_json::from_slice(bytes)
            .map_err(|err| ConfigError::new("config", format!("JSON decode failed: {err}")))?;
        config.validate()?;
        Ok(config)
    }

    /// Validate every configuration field without contacting Zulip or reading secret files.
    ///
    /// # Errors
    /// Returns [`ConfigError`] for any policy or bound violation.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.schema != ZULIP_CONFIG_SCHEMA {
            return Err(ConfigError::new(
                "schema",
                format!("expected `{ZULIP_CONFIG_SCHEMA}`, got `{}`", self.schema),
            ));
        }
        validate_site_url(&self.site_url, self.allow_insecure_local_http)?;
        validate_email("bot_email", &self.bot_email)?;
        if !self.api_key_file.is_absolute() {
            return Err(ConfigError::new(
                "api_key_file",
                "must be an absolute filesystem path",
            ));
        }
        self.streams.validate()?;
        self.topics.validate()?;
        self.limits.validate()?;
        self.retry.validate()?;
        validate_trigger("command_prefix", &self.command_prefix)?;
        validate_trigger("mention_trigger", &self.mention_trigger)?;
        validate_allowlist("allowed_senders", &self.allowed_senders)?;
        validate_allowlist("admin_senders", &self.admin_senders)?;
        Ok(())
    }

    /// Return the normalized site URL without trailing slashes.
    #[must_use]
    pub fn normalized_site_url(&self) -> String {
        self.site_url.trim_end_matches('/').to_owned()
    }

    /// Return `true` when `sender_email` matches this bridge's own `bot_email`.
    #[must_use]
    pub fn is_self_sender(&self, sender_email: &str) -> bool {
        self.bot_email.eq_ignore_ascii_case(sender_email.trim())
    }

    /// Classify `sender_email` into its effective [`SenderRole`] (fail-closed).
    #[must_use]
    pub fn sender_role(&self, sender_email: &str) -> SenderRole {
        let normalized = sender_email.trim();
        if normalized.is_empty() {
            return SenderRole::Unauthorized;
        }
        if self.is_self_sender(normalized) {
            return SenderRole::SelfBot;
        }
        if self
            .admin_senders
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
        {
            return SenderRole::Admin;
        }
        if self
            .allowed_senders
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(normalized))
        {
            return SenderRole::AllowedReader;
        }
        SenderRole::Unauthorized
    }
}

/// Validate a Kiln server URL (HTTPS by default; loopback HTTP allowed for local tests).
///
/// # Errors
/// Returns [`ConfigError`] when the URL is malformed or violates scheme rules.
pub fn validate_site_url(raw: &str, allow_insecure_local_http: bool) -> Result<Url, ConfigError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 {
        return Err(ConfigError::new("site_url", "must be 1..=512 bytes"));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|err| ConfigError::new("site_url", format!("invalid URL: {err}")))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ConfigError::new(
            "site_url",
            "must not embed credentials in URL",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ConfigError::new(
            "site_url",
            "must not contain query parameters or fragments",
        ));
    }
    let Some(host) = parsed.host() else {
        return Err(ConfigError::new("site_url", "must contain a host"));
    };
    match parsed.scheme() {
        "https" => Ok(parsed),
        "http" => {
            if allow_insecure_local_http && is_loopback_host(&host) {
                Ok(parsed)
            } else {
                Err(ConfigError::new(
                    "site_url",
                    "HTTPS is required (plain HTTP is allowed only for loopback hosts when allow_insecure_local_http is true)",
                ))
            }
        }
        other => Err(ConfigError::new(
            "site_url",
            format!("unsupported scheme `{other}` (expected https)"),
        )),
    }
}

fn is_loopback_host(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => domain.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    }
}

fn validate_email(field: &'static str, email: &str) -> Result<(), ConfigError> {
    let trimmed = email.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_EMAIL_BYTES {
        return Err(ConfigError::new(
            field,
            format!("must be 1..={MAX_EMAIL_BYTES} bytes"),
        ));
    }
    if trimmed != email
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(ConfigError::new(
            field,
            "must not contain whitespace or control characters",
        ));
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return Err(ConfigError::new(field, "must be a valid email address"));
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return Err(ConfigError::new(field, "must be a valid email address"));
    }
    Ok(())
}

fn validate_allowlist(field: &'static str, list: &BTreeSet<String>) -> Result<(), ConfigError> {
    if list.len() > MAX_ALLOWLIST_ENTRIES {
        return Err(ConfigError::new(
            field,
            format!("must contain at most {MAX_ALLOWLIST_ENTRIES} entries"),
        ));
    }
    for entry in list {
        validate_email(field, entry)?;
    }
    Ok(())
}

fn validate_stream_name(field: &'static str, value: &str) -> Result<(), ConfigError> {
    validate_bounded_line(field, value, MAX_STREAM_NAME_BYTES)
}

fn validate_trigger(field: &'static str, value: &str) -> Result<(), ConfigError> {
    validate_bounded_line(field, value, MAX_TRIGGER_BYTES)?;
    if value.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(ConfigError::new(field, "must not contain whitespace"));
    }
    Ok(())
}

fn validate_bounded_line(
    field: &'static str,
    value: &str,
    max_bytes: usize,
) -> Result<(), ConfigError> {
    if value.is_empty() || value.len() > max_bytes {
        return Err(ConfigError::new(
            field,
            format!("must be 1..={max_bytes} bytes"),
        ));
    }
    if value.trim() != value || value.chars().any(char::is_control) {
        return Err(ConfigError::new(
            field,
            "must not contain control characters or surrounding whitespace",
        ));
    }
    Ok(())
}

fn default_schema() -> String {
    ZULIP_CONFIG_SCHEMA.to_owned()
}
fn default_claims_stream() -> String {
    DEFAULT_CLAIMS_STREAM.to_owned()
}
fn default_announce_stream() -> String {
    DEFAULT_ANNOUNCE_STREAM.to_owned()
}
fn default_general_stream() -> String {
    DEFAULT_GENERAL_STREAM.to_owned()
}
fn default_swarms_stream() -> String {
    DEFAULT_SWARMS_STREAM.to_owned()
}
fn default_merge_train_stream() -> String {
    DEFAULT_MERGE_TRAIN_STREAM.to_owned()
}
fn default_intake_stream() -> String {
    DEFAULT_INTAKE_STREAM.to_owned()
}
fn default_announce_topic() -> String {
    DEFAULT_ANNOUNCE_TOPIC.to_owned()
}
fn default_command_prefix() -> String {
    DEFAULT_COMMAND_PREFIX.to_owned()
}
fn default_mention_trigger() -> String {
    DEFAULT_MENTION_TRIGGER.to_owned()
}
const fn default_true() -> bool {
    true
}
const fn default_max_message_bytes() -> usize {
    DEFAULT_MAX_MESSAGE_BYTES
}
const fn default_max_topic_bytes() -> usize {
    DEFAULT_MAX_TOPIC_BYTES
}
const fn default_max_event_batch() -> usize {
    DEFAULT_MAX_EVENT_BATCH
}
const fn default_max_response_bytes() -> usize {
    DEFAULT_MAX_RESPONSE_BYTES
}
const fn default_request_timeout_ms() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_MS
}
const fn default_long_poll_timeout_ms() -> u64 {
    DEFAULT_LONG_POLL_TIMEOUT_MS
}
const fn default_watch_wait_ms() -> u64 {
    DEFAULT_WATCH_WAIT_MS
}
const fn default_dedup_capacity() -> usize {
    DEFAULT_DEDUP_CAPACITY
}
const fn default_max_retries() -> u32 {
    DEFAULT_MAX_RETRIES
}
const fn default_base_backoff_ms() -> u64 {
    DEFAULT_BASE_BACKOFF_MS
}
const fn default_max_backoff_ms() -> u64 {
    DEFAULT_MAX_BACKOFF_MS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_config() -> ZulipAdapterConfig {
        ZulipAdapterConfig {
            schema: ZULIP_CONFIG_SCHEMA.to_owned(),
            enabled: true,
            site_url: "https://chat.onix.dev".to_owned(),
            allow_insecure_local_http: false,
            bot_email: "kiln-bot@onix.dev".to_owned(),
            api_key_file: PathBuf::from("/run/secrets/zulip-api-key"),
            streams: StreamRoutingConfig::default(),
            topics: TopicFormattingConfig::default(),
            allowed_senders: BTreeSet::from(["alice@onix.dev".to_owned()]),
            admin_senders: BTreeSet::from(["britton@onix.dev".to_owned()]),
            command_prefix: DEFAULT_COMMAND_PREFIX.to_owned(),
            mention_trigger: DEFAULT_MENTION_TRIGGER.to_owned(),
            limits: LimitsConfig::default(),
            retry: RetryPolicyConfig::default(),
        }
    }

    #[test]
    fn valid_https_config_is_admitted() {
        let cfg = sample_config();
        assert!(cfg.validate().is_ok());
        assert_eq!(cfg.normalized_site_url(), "https://chat.onix.dev");
    }

    #[test]
    fn plain_http_rejected_by_default_and_for_remote_hosts() {
        let mut cfg = sample_config();
        cfg.site_url = "http://127.0.0.1:9991".to_owned();
        assert!(cfg.validate().is_err());

        cfg.allow_insecure_local_http = true;
        assert!(cfg.validate().is_ok());

        cfg.site_url = "http://localhost:9991".to_owned();
        assert!(cfg.validate().is_ok());

        cfg.site_url = "http://chat.onix.dev".to_owned();
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn embedded_credentials_and_relative_key_paths_rejected() {
        let mut with_creds = sample_config();
        with_creds.site_url = "https://user:pass@chat.onix.dev".to_owned();
        assert!(with_creds.validate().is_err());

        let mut rel_key = sample_config();
        rel_key.api_key_file = PathBuf::from("secrets/key");
        assert!(rel_key.validate().is_err());
    }

    #[test]
    fn api_key_redacts_in_debug_and_display_and_rejects_bad_input() {
        let key = ApiKey::parse("super-secret-zulip-key-123\n").unwrap_or_else(|_| unreachable!());
        assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
        assert_eq!(format!("{key}"), "<redacted>");
        assert_eq!(key.expose(), "super-secret-zulip-key-123");

        assert!(ApiKey::parse("").is_err());
        assert!(ApiKey::parse("   \n  ").is_err());
        assert!(ApiKey::parse("has space").is_err());
        assert!(ApiKey::parse("line1\nline2").is_err());
    }

    #[test]
    fn sender_role_is_fail_closed_and_ignores_self() {
        let cfg = sample_config();
        assert_eq!(cfg.sender_role("KILN-BOT@onix.dev"), SenderRole::SelfBot);
        assert_eq!(cfg.sender_role("Britton@Onix.dev"), SenderRole::Admin);
        assert_eq!(cfg.sender_role("alice@onix.dev"), SenderRole::AllowedReader);
        assert_eq!(
            cfg.sender_role("mallory@evil.com"),
            SenderRole::Unauthorized
        );
        assert_eq!(cfg.sender_role(""), SenderRole::Unauthorized);
    }

    #[test]
    fn retry_and_limit_bounds_rejected_when_out_of_range() {
        let mut cfg = sample_config();
        cfg.retry.base_backoff_ms = 5_000;
        cfg.retry.max_backoff_ms = 1_000;
        assert!(cfg.validate().is_err());

        let mut cfg2 = sample_config();
        cfg2.topics.max_topic_bytes = 128;
        assert!(cfg2.validate().is_err());

        let mut cfg3 = sample_config();
        cfg3.limits.max_message_bytes = 50_000;
        assert!(cfg3.validate().is_err());
    }
}
