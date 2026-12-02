//! Named bounds, domain separators, and queue defaults for structured observability.

/// Maximum number of user-supplied structured log fields per line.
pub const MAX_LOG_FIELDS: u32 = 32;
/// Maximum byte length of a log event name or field name.
pub const MAX_LOG_NAME_BYTES: u32 = 128;
/// Maximum byte length of a single structured log field value.
pub const MAX_LOG_FIELD_VALUE_BYTES: u32 = 2_048;
/// Maximum total projected byte size of an admitted log envelope.
pub const MAX_LOG_ENVELOPE_BYTES: u64 = 8_192;
/// Default active-series cardinality cap per metric name.
pub const MAX_SERIES_PER_METRIC: u32 = 1_024;
/// Maximum number of label pairs attached to one metric sample.
pub const MAX_LABELS_PER_METRIC: u32 = 16;
/// Maximum byte length of a metric name.
pub const MAX_METRIC_NAME_BYTES: u32 = 128;
/// Maximum byte length of a metric label value.
pub const MAX_LABEL_VALUE_BYTES: u32 = 128;
/// Maximum projected byte size of one metric envelope.
pub const MAX_METRIC_ENVELOPE_BYTES: u64 = 4_096;
/// Deterministic overflow bucket label value when series cardinality exceeds capacity.
pub const OVERFLOW_LABEL_VALUE: &str = "__overflow__";
/// Canonical replacement marker emitted when scrubbing secret tokens from text.
pub const REDACTED_MARKER: &str = "[REDACTED]";
/// Default bounded sink queue limits for structured log emission.
pub const DEFAULT_LOG_QUEUE_LIMITS: bounded_observability_core::buffer::QueueLimits =
    bounded_observability_core::buffer::QueueLimits {
        max_events: 256,
        max_bytes: 512 * 1_024,
        max_batches: 16,
        max_batch_events: 32,
        max_batch_bytes: 64 * 1_024,
        max_age_ticks: 60_000,
    };

pub(super) const LOG_PROFILE_DOMAIN: &str = "kiln.fleet.log.profile.v1";
pub(super) const LOG_SUBJECT_DOMAIN: &str = "kiln.fleet.log.subject.v1";
pub(super) const LOG_OPERATION_DOMAIN: &str = "kiln.fleet.log.operation.v1";
pub(super) const LOG_INVENTORY_DOMAIN: &str = "kiln.fleet.log.inventory.v1";
pub(super) const LOG_WINDOW_DOMAIN: &str = "kiln.fleet.log.window.v1";
pub(super) const METRIC_PROFILE_DOMAIN: &str = "kiln.fleet.metric.profile.v1";
pub(super) const METRIC_OPERATION_DOMAIN: &str = "kiln.fleet.metric.operation.v1";
pub(super) const METRIC_INVENTORY_DOMAIN: &str = "kiln.fleet.metric.inventory.v1";
pub(super) const METRIC_WINDOW_DOMAIN: &str = "kiln.fleet.metric.window.v1";
