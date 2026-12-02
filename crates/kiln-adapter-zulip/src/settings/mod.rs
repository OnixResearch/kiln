//! Pure configuration model and bounded validation for the Kiln Zulip adapter.
//!
//! Credentials live exclusively on disk at `api_key_file` and are wrapped in
//! [`ApiKey`] (`ZeroizeOnDrop`, redacted `Debug`/`Display`, never `Serialize`).
//! HTTPS is enforced by default; plain HTTP is permitted only for loopback
//! addresses (`localhost`, `127.0.0.1`, `[::1]`) when `allow_insecure_local_http`
//! is explicitly enabled for local tests.

mod checks;
mod profile;
mod sections;
#[cfg(test)]
mod tests;
mod values;

pub use checks::validate_site_url;
pub use profile::{LimitsConfig, RetryPolicyConfig, ZulipAdapterConfig};
pub use sections::{ApiKey, ConfigError, SenderRole, StreamRoutingConfig, TopicFormattingConfig};
pub use values::{
    DEFAULT_ANNOUNCE_STREAM, DEFAULT_ANNOUNCE_TOPIC, DEFAULT_BASE_BACKOFF_MS,
    DEFAULT_CLAIMS_STREAM, DEFAULT_COMMAND_PREFIX, DEFAULT_DEDUP_CAPACITY, DEFAULT_GENERAL_STREAM,
    DEFAULT_INTAKE_STREAM, DEFAULT_LONG_POLL_TIMEOUT_MS, DEFAULT_MAX_BACKOFF_MS,
    DEFAULT_MAX_EVENT_BATCH, DEFAULT_MAX_MESSAGE_BYTES, DEFAULT_MAX_RESPONSE_BYTES,
    DEFAULT_MAX_RETRIES, DEFAULT_MAX_TOPIC_BYTES, DEFAULT_MENTION_TRIGGER,
    DEFAULT_MERGE_TRAIN_STREAM, DEFAULT_REQUEST_TIMEOUT_MS, DEFAULT_SWARMS_STREAM,
    DEFAULT_WATCH_WAIT_MS, MAX_ALLOWLIST_ENTRIES, MAX_API_KEY_BYTES, MAX_BASE_BACKOFF_MS,
    MAX_DEDUP_CAPACITY, MAX_EMAIL_BYTES, MAX_EVENT_BATCH_LIMIT, MAX_LONG_POLL_TIMEOUT_MS,
    MAX_MAX_BACKOFF_MS, MAX_MESSAGE_BYTES_LIMIT, MAX_REQUEST_TIMEOUT_MS, MAX_RESPONSE_BYTES_LIMIT,
    MAX_RETRIES_LIMIT, MAX_STREAM_NAME_BYTES, MAX_TOPIC_BYTES_LIMIT, MAX_TRIGGER_BYTES,
    MAX_WATCH_WAIT_MS, MIN_BASE_BACKOFF_MS, MIN_DEDUP_CAPACITY, MIN_LONG_POLL_TIMEOUT_MS,
    MIN_MAX_BACKOFF_MS, MIN_MESSAGE_BYTES, MIN_REQUEST_TIMEOUT_MS, MIN_RESPONSE_BYTES,
    MIN_TOPIC_BYTES, MIN_WATCH_WAIT_MS, ZULIP_CONFIG_SCHEMA,
};
