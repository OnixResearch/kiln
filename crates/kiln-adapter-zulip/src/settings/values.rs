//! Named configuration constants, bounds, and serde default constructors.

/// Canonical schema version tag for [`super::ZulipAdapterConfig`].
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
pub const DEFAULT_MAX_MESSAGE_BYTES: u16 = 10_000;
pub const MIN_MESSAGE_BYTES: u16 = 256;
pub const MAX_MESSAGE_BYTES_LIMIT: u16 = 10_000;

/// Zulip server-enforced maximum topic length in UTF-8 bytes.
pub const DEFAULT_MAX_TOPIC_BYTES: u16 = 60;
pub const MIN_TOPIC_BYTES: u16 = 16;
pub const MAX_TOPIC_BYTES_LIMIT: u16 = 60;

pub const DEFAULT_MAX_EVENT_BATCH: u16 = 100;
pub const MAX_EVENT_BATCH_LIMIT: u16 = 500;

pub const DEFAULT_MAX_RESPONSE_BYTES: u32 = 2 * 1024 * 1024;
pub const MIN_RESPONSE_BYTES: u32 = 4_096;
pub const MAX_RESPONSE_BYTES_LIMIT: u32 = 8 * 1024 * 1024;

pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 15_000;
pub const MIN_REQUEST_TIMEOUT_MS: u64 = 250;
pub const MAX_REQUEST_TIMEOUT_MS: u64 = 120_000;

pub const DEFAULT_LONG_POLL_TIMEOUT_MS: u64 = 90_000;
pub const MIN_LONG_POLL_TIMEOUT_MS: u64 = 500;
pub const MAX_LONG_POLL_TIMEOUT_MS: u64 = 300_000;

pub const DEFAULT_WATCH_WAIT_MS: u64 = 15_000;
pub const MIN_WATCH_WAIT_MS: u64 = 250;
pub const MAX_WATCH_WAIT_MS: u64 = 30_000;

pub const DEFAULT_DEDUP_CAPACITY: u16 = 2_048;
pub const MIN_DEDUP_CAPACITY: u16 = 32;
pub const MAX_DEDUP_CAPACITY: u16 = 16_384;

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
pub const MAX_SITE_URL_BYTES: usize = 512;

pub(super) fn default_schema() -> String {
    ZULIP_CONFIG_SCHEMA.to_owned()
}

pub(super) fn default_claims_stream() -> String {
    DEFAULT_CLAIMS_STREAM.to_owned()
}

pub(super) fn default_announce_stream() -> String {
    DEFAULT_ANNOUNCE_STREAM.to_owned()
}

pub(super) fn default_general_stream() -> String {
    DEFAULT_GENERAL_STREAM.to_owned()
}

pub(super) fn default_swarms_stream() -> String {
    DEFAULT_SWARMS_STREAM.to_owned()
}

pub(super) fn default_merge_train_stream() -> String {
    DEFAULT_MERGE_TRAIN_STREAM.to_owned()
}

pub(super) fn default_intake_stream() -> String {
    DEFAULT_INTAKE_STREAM.to_owned()
}

pub(super) fn default_announce_topic() -> String {
    DEFAULT_ANNOUNCE_TOPIC.to_owned()
}

pub(super) fn default_command_prefix() -> String {
    DEFAULT_COMMAND_PREFIX.to_owned()
}

pub(super) fn default_mention_trigger() -> String {
    DEFAULT_MENTION_TRIGGER.to_owned()
}

pub(super) const fn default_true() -> bool {
    true
}

pub(super) const fn default_false() -> bool {
    false
}

pub(super) const fn default_none_string() -> Option<String> {
    None
}

pub(super) fn default_empty_string_set() -> std::collections::BTreeSet<String> {
    std::collections::BTreeSet::new()
}

pub(super) const fn default_max_message_bytes() -> u16 {
    DEFAULT_MAX_MESSAGE_BYTES
}

pub(super) const fn default_max_topic_bytes() -> u16 {
    DEFAULT_MAX_TOPIC_BYTES
}

pub(super) const fn default_max_event_batch() -> u16 {
    DEFAULT_MAX_EVENT_BATCH
}

pub(super) const fn default_max_response_bytes() -> u32 {
    DEFAULT_MAX_RESPONSE_BYTES
}

pub(super) const fn default_request_timeout_ms() -> u64 {
    DEFAULT_REQUEST_TIMEOUT_MS
}

pub(super) const fn default_long_poll_timeout_ms() -> u64 {
    DEFAULT_LONG_POLL_TIMEOUT_MS
}

pub(super) const fn default_watch_wait_ms() -> u64 {
    DEFAULT_WATCH_WAIT_MS
}

pub(super) const fn default_dedup_capacity() -> u16 {
    DEFAULT_DEDUP_CAPACITY
}

pub(super) const fn default_max_retries() -> u32 {
    DEFAULT_MAX_RETRIES
}

pub(super) const fn default_base_backoff_ms() -> u64 {
    DEFAULT_BASE_BACKOFF_MS
}

pub(super) const fn default_max_backoff_ms() -> u64 {
    DEFAULT_MAX_BACKOFF_MS
}
