//! Structured log, bounded metrics, and loss-visible sink queue backed by
//! `bounded-observability-core`.

mod buffer;
mod gate;
mod policy;
mod relay;
mod sanitize;
mod tally;

#[cfg(test)]
mod tests;

pub use self::buffer::{BoundedLogSink, ReadinessWatch};
pub use self::gate::{
    AdmittedLog, LogAdmissionError, admit_log_fields, event, format_log_line, info, now_ms, warn,
};
pub use self::policy::{
    DEFAULT_LOG_QUEUE_LIMITS, MAX_LABEL_VALUE_BYTES, MAX_LABELS_PER_METRIC, MAX_LOG_ENVELOPE_BYTES,
    MAX_LOG_FIELD_VALUE_BYTES, MAX_LOG_FIELDS, MAX_LOG_NAME_BYTES, MAX_METRIC_ENVELOPE_BYTES,
    MAX_METRIC_NAME_BYTES, MAX_SERIES_PER_METRIC, OVERFLOW_LABEL_VALUE, REDACTED_MARKER,
};
pub use self::relay::{IrohMetricsBridge, IrohMetricsExportSummary};
pub use self::sanitize::scrub_secret_text;
pub use self::tally::{BoundedMetricRegistry, MetricKind, MetricRecordError, MetricRecordOutcome};
