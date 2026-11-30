//! Structured log, bounded metrics, and loss-visible sink queue backed by
//! `bounded-observability-core`.

use std::collections::{BTreeMap, VecDeque};
use std::fmt::{self, Write as _};
use std::io::Write;

use bounded_observability_core::admit::{
    AdmissionContext, AdmissionError, AdmissionOutcome, evaluate,
};
use bounded_observability_core::buffer::{
    OverflowAction, QueueDecision, QueueLimits, QueueObservation, plan_enqueue,
};
use bounded_observability_core::model::{
    ENVELOPE_SCHEMA_VERSION, EnvelopeBody, EnvelopeDraft, EnvelopeKind, FieldDraft, FieldValue,
    LogLevel, MetricValue, SafeEnvelope, SafeValue,
};
use bounded_observability_core::policy::{
    CardinalityRole, FieldRule, FieldType, ObservationClass, PROFILE_SCHEMA_VERSION, Profile,
    ProfileError, ProfileLimits, Projection, SamplingRule, Sensitivity, SeriesOverflow,
};
use bounded_observability_core::series::CardinalityObservation;
use bounded_observability_identity::Identity;
use serde_json::{Map, Value, json};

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
pub const DEFAULT_LOG_QUEUE_LIMITS: QueueLimits = QueueLimits {
    max_events: 256,
    max_bytes: 512 * 1_024,
    max_batches: 16,
    max_batch_events: 32,
    max_batch_bytes: 64 * 1_024,
    max_age_ticks: 60_000,
};

const LOG_PROFILE_DOMAIN: &str = "kiln.fleet.log.profile.v1";
const LOG_SUBJECT_DOMAIN: &str = "kiln.fleet.log.subject.v1";
const LOG_OPERATION_DOMAIN: &str = "kiln.fleet.log.operation.v1";
const LOG_INVENTORY_DOMAIN: &str = "kiln.fleet.log.inventory.v1";
const LOG_WINDOW_DOMAIN: &str = "kiln.fleet.log.window.v1";
const METRIC_PROFILE_DOMAIN: &str = "kiln.fleet.metric.profile.v1";
const METRIC_OPERATION_DOMAIN: &str = "kiln.fleet.metric.operation.v1";
const METRIC_INVENTORY_DOMAIN: &str = "kiln.fleet.metric.inventory.v1";
const METRIC_WINDOW_DOMAIN: &str = "kiln.fleet.metric.window.v1";

const SECRET_KEY_FRAGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "x-api-key",
    "x_api_key",
    "access_token",
    "refresh_token",
    "client_secret",
    "private_key",
    "private-key",
    "authorization",
    "bearer",
    "credential",
    "cookie",
    "signing_key",
    "ssh_key",
];

const SECRET_VALUE_MARKERS: &[&str] = &[
    "BEGIN PRIVATE KEY",
    "BEGIN RSA PRIVATE KEY",
    "BEGIN OPENSSH PRIVATE KEY",
    "BEGIN EC PRIVATE KEY",
    "BEGIN DSA PRIVATE KEY",
    "API_KEY=",
    "SECRET_KEY=",
    "PASSWORD=",
    "RAW_SECRET:",
    "Authorization:",
    "X-Api-Key:",
    "Bearer ",
    "ghp_",
    "github_pat_",
    "glpat-",
    "sk-live-",
    "sk-proj-",
    "sk-ant-",
];

const PREFIX_SECRET_MARKERS: &[&str] = &[
    "Bearer ",
    "X-Api-Key: ",
    "X-Api-Key:",
    "API_KEY=",
    "SECRET_KEY=",
    "PASSWORD=",
    "RAW_SECRET:",
];

const STANDALONE_TOKEN_PREFIXES: &[&str] = &[
    "ghp_",
    "github_pat_",
    "glpat-",
    "sk-live-",
    "sk-proj-",
    "sk-ant-",
];

/// Bounded, redaction-checked log fields ready for emission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmittedLog {
    pub fields: Map<String, Value>,
    pub redacted_count: u32,
    pub estimated_bytes: u64,
}

/// Fail-closed rejection reason for structured log admission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogAdmissionError {
    InvalidLevel,
    InvalidEventName,
    InvalidFieldsShape,
    TooManyFields,
    FieldOverBound,
    EnvelopeOverBound,
    ForbiddenField,
    AdmissionRejected,
}

impl LogAdmissionError {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidLevel => "invalid_level",
            Self::InvalidEventName => "invalid_event_name",
            Self::InvalidFieldsShape => "invalid_fields_shape",
            Self::TooManyFields => "too_many_fields",
            Self::FieldOverBound => "field_over_bound",
            Self::EnvelopeOverBound => "envelope_over_bound",
            Self::ForbiddenField => "forbidden_field",
            Self::AdmissionRejected => "admission_rejected",
        }
    }
}

impl fmt::Display for LogAdmissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

fn parse_log_level(level: &str) -> Result<LogLevel, LogAdmissionError> {
    match level {
        "info" => Ok(LogLevel::Info),
        "warn" | "warning" => Ok(LogLevel::Warning),
        "error" => Ok(LogLevel::Error),
        _ => Err(LogAdmissionError::InvalidLevel),
    }
}

fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SECRET_KEY_FRAGMENTS
        .iter()
        .any(|fragment| lower.contains(fragment))
}

fn contains_secret_marker(text: &str) -> bool {
    SECRET_VALUE_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
}

fn value_has_secret(value: &Value) -> bool {
    match value {
        Value::String(text) => contains_secret_marker(text),
        Value::Array(items) => items.iter().any(value_has_secret),
        Value::Object(map) => map
            .iter()
            .any(|(key, entry)| is_sensitive_key(key) || value_has_secret(entry)),
        Value::Null | Value::Bool(_) | Value::Number(_) => false,
    }
}

fn is_token_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b',' | b';' | b'"' | b'\'' | b')' | b']' | b'}')
}

fn scrub_pem_blocks(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        if let Some(before) = rest.get(..begin_pos) {
            output.push_str(before);
        }
        let after_begin = rest.get(begin_pos..).unwrap_or("");
        if let Some(key_pos) = after_begin.find("PRIVATE KEY-----") {
            output.push_str(REDACTED_MARKER);
            let search_end_from = key_pos.saturating_add("PRIVATE KEY-----".len());
            let tail = after_begin.get(search_end_from..).unwrap_or("");
            if let Some(end_pos) = tail.find("-----END ") {
                let after_end = tail.get(end_pos..).unwrap_or("");
                if let Some(end_key_pos) = after_end.find("PRIVATE KEY-----") {
                    let resume = end_key_pos.saturating_add("PRIVATE KEY-----".len());
                    rest = after_end.get(resume..).unwrap_or("");
                    continue;
                }
            }
            rest = "";
        } else {
            output.push_str("-----BEGIN ");
            rest = after_begin.get("-----BEGIN ".len()..).unwrap_or("");
        }
    }
    output.push_str(rest);
    output
}

fn scrub_prefixed_marker(input: &str, marker: &str, keep_prefix: bool) -> String {
    let mut output = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(marker) {
        if let Some(before) = rest.get(..pos) {
            output.push_str(before);
        }
        let after_marker_start = pos.saturating_add(marker.len());
        let after_marker = rest.get(after_marker_start..).unwrap_or("");
        if keep_prefix {
            output.push_str(marker);
        }
        if let Some(already) = after_marker.strip_prefix(REDACTED_MARKER) {
            output.push_str(REDACTED_MARKER);
            rest = already;
            continue;
        }
        let token_len = after_marker
            .as_bytes()
            .iter()
            .position(|byte| is_token_delimiter(*byte))
            .unwrap_or(after_marker.len());
        if token_len > 0 || !keep_prefix {
            output.push_str(REDACTED_MARKER);
        }
        rest = after_marker.get(token_len..).unwrap_or("");
    }
    output.push_str(rest);
    output
}

// r[impl kiln.eco.infra.observability.redaction]
/// Deterministically scrub bearer tokens, API keys, `ghp_`/`github_pat_` tokens,
/// and PEM private-key blocks from free-form text, replacing secret spans with
/// [`REDACTED_MARKER`] (`"[REDACTED]"`).
#[must_use]
pub fn scrub_secret_text(text: &str) -> String {
    let mut scrubbed = scrub_pem_blocks(text);
    for marker in PREFIX_SECRET_MARKERS {
        scrubbed = scrub_prefixed_marker(&scrubbed, marker, true);
    }
    for prefix in STANDALONE_TOKEN_PREFIXES {
        scrubbed = scrub_prefixed_marker(&scrubbed, prefix, false);
    }
    scrubbed
}

fn admit_log_envelope(
    level: &str,
    event: &str,
    fields: &Value,
    observation_class: ObservationClass,
) -> Result<(SafeEnvelope, AdmittedLog), LogAdmissionError> {
    let parsed_level = parse_log_level(level)?;
    let empty_map = Map::new();
    let fields_map = match fields {
        Value::Object(map) => map,
        Value::Null => &empty_map,
        _ => return Err(LogAdmissionError::InvalidFieldsShape),
    };

    let mut rules = Vec::with_capacity(fields_map.len());
    let mut drafts = Vec::with_capacity(fields_map.len());
    let mut preserved: BTreeMap<String, Value> = BTreeMap::new();

    for (key, value) in fields_map {
        let sensitive = is_sensitive_key(key) || value_has_secret(value);
        let (value_type, field_value) = match value {
            Value::String(text) => (FieldType::Text, FieldValue::Text(text.clone())),
            Value::Bool(flag) => (FieldType::Boolean, FieldValue::Boolean(*flag)),
            Value::Number(number) => {
                if let Some(unsigned) = number.as_u64() {
                    (FieldType::Unsigned, FieldValue::Unsigned(unsigned))
                } else if let Some(signed) = number.as_i64() {
                    (FieldType::Signed, FieldValue::Signed(signed))
                } else {
                    (FieldType::Text, FieldValue::Text(number.to_string()))
                }
            }
            Value::Null => {
                if !sensitive {
                    preserved.insert(key.clone(), Value::Null);
                }
                (FieldType::Text, FieldValue::Text(String::new()))
            }
            Value::Array(_) | Value::Object(_) => {
                let encoded = serde_json::to_string(value)
                    .map_err(|_| LogAdmissionError::InvalidFieldsShape)?;
                if !sensitive {
                    preserved.insert(key.clone(), value.clone());
                }
                (FieldType::Text, FieldValue::Text(encoded))
            }
        };

        let (sensitivity, projection) = if sensitive {
            (Sensitivity::Secret, Projection::Remove)
        } else {
            (Sensitivity::Public, Projection::Keep)
        };

        rules.push(FieldRule {
            name: key.clone(),
            value_type,
            sensitivity,
            projection,
            max_bytes: MAX_LOG_FIELD_VALUE_BYTES,
            cardinality_role: CardinalityRole::Metadata,
        });
        drafts.push(FieldDraft {
            name: key.clone(),
            value: field_value,
        });
    }

    let profile_identity = Identity::derive(LOG_PROFILE_DOMAIN, &[event.as_bytes()])
        .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let subject_identity = Identity::derive(LOG_SUBJECT_DOMAIN, &[b"kiln-fleet"])
        .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let operation_identity = Identity::derive(LOG_OPERATION_DOMAIN, &[event.as_bytes()])
        .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let inventory_identity = Identity::derive(LOG_INVENTORY_DOMAIN, &[b"empty"])
        .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let window_identity = Identity::derive(LOG_WINDOW_DOMAIN, &[b"stderr"])
        .map_err(|_| LogAdmissionError::AdmissionRejected)?;

    let profile = Profile {
        schema_version: PROFILE_SCHEMA_VERSION,
        profile_identity,
        envelope_kind: EnvelopeKind::Log,
        field_rules: rules,
        limits: ProfileLimits {
            max_name_bytes: MAX_LOG_NAME_BYTES,
            max_fields: MAX_LOG_FIELDS,
            max_envelope_bytes: MAX_LOG_ENVELOPE_BYTES,
            max_active_series: 1,
            max_inventory_entries: 1,
        },
        sampling: SamplingRule::All,
        series_overflow: SeriesOverflow::Coalesce,
        observation_class,
    };
    let draft = EnvelopeDraft {
        schema_version: ENVELOPE_SCHEMA_VERSION,
        subject_identity,
        operation_identity,
        observed_tick: 0,
        body: EnvelopeBody::Log {
            name: event.to_owned(),
            level: parsed_level,
        },
        fields: drafts,
    };
    let cardinality = CardinalityObservation {
        inventory_identity,
        window_identity,
        active_series: Vec::new(),
    };

    let outcome = evaluate(
        &profile,
        &draft,
        AdmissionContext {
            cardinality: Some(&cardinality),
            sampling_entropy: None,
        },
    )
    .map_err(|error| match error {
        AdmissionError::InvalidBodyName => LogAdmissionError::InvalidEventName,
        AdmissionError::TooManyFields | AdmissionError::Profile(ProfileError::TooManyFields) => {
            LogAdmissionError::TooManyFields
        }
        AdmissionError::FieldOverBound => LogAdmissionError::FieldOverBound,
        AdmissionError::EnvelopeOverBound => LogAdmissionError::EnvelopeOverBound,
        AdmissionError::ForbiddenField => LogAdmissionError::ForbiddenField,
        AdmissionError::Profile(ProfileError::InvalidFieldName) => {
            LogAdmissionError::InvalidFieldsShape
        }
        _ => LogAdmissionError::AdmissionRejected,
    })?;

    let envelope = match outcome {
        AdmissionOutcome::Admitted { envelope, .. }
        | AdmissionOutcome::Coalesced { envelope, .. } => envelope,
        AdmissionOutcome::SampledOut { .. } => return Err(LogAdmissionError::AdmissionRejected),
    };

    let mut admitted_fields = Map::new();
    for field in envelope.fields() {
        let json_value = if let Some(original) = preserved.remove(field.name()) {
            original
        } else {
            match field.value() {
                SafeValue::Text(text) => Value::String(text.clone()),
                SafeValue::Signed(number) => Value::from(*number),
                SafeValue::Unsigned(number) => Value::from(*number),
                SafeValue::Boolean(flag) => Value::from(*flag),
                SafeValue::PayloadMetadata {
                    original_bytes,
                    content_identity,
                } => json!({
                    "redacted": true,
                    "original_bytes": original_bytes,
                    "content_identity": content_identity.to_hex(),
                }),
            }
        };
        admitted_fields.insert(field.name().to_owned(), json_value);
    }

    let admitted = AdmittedLog {
        fields: admitted_fields,
        redacted_count: envelope.redacted_field_count(),
        estimated_bytes: envelope.estimated_bytes(),
    };
    Ok((envelope, admitted))
}

/// Pure admission, bounding, and redaction check over structured JSON log
/// fields backed by `bounded-observability-core`.
///
/// # Errors
/// Returns [`LogAdmissionError`] (failing closed without panicking) when
/// level, event name, field shape, field count, field length, or total
/// envelope size violates configured bounds.
pub fn admit_log_fields(
    level: &str,
    event: &str,
    fields: &Value,
) -> Result<AdmittedLog, LogAdmissionError> {
    admit_log_envelope(level, event, fields, ObservationClass::BestEffortTelemetry)
        .map(|(_, admitted)| admitted)
}

/// Purely format one JSONL log line after bounded admission and secret redaction.
#[must_use]
pub fn format_log_line(level: &str, event: &str, fields: &Value, ts_ms: u64) -> String {
    let mut line = Map::new();
    line.insert("ts_ms".into(), Value::from(ts_ms));
    match admit_log_fields(level, event, fields) {
        Ok(admitted) => {
            line.insert("level".into(), Value::from(level));
            line.insert("event".into(), Value::from(event));
            if admitted.redacted_count > 0 && !admitted.fields.contains_key("redacted_fields") {
                line.insert(
                    "redacted_fields".into(),
                    Value::from(admitted.redacted_count),
                );
            }
            line.extend(admitted.fields);
        }
        Err(error) => {
            line.insert("level".into(), Value::from("warn"));
            line.insert("event".into(), Value::from("log.rejected"));
            line.insert("reason".into(), Value::from(error.as_str()));
        }
    }
    Value::Object(line).to_string()
}

/// Wall-clock milliseconds since the Unix epoch; zero if the clock is before it.
#[must_use]
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// Write `{"ts_ms", "level", "event", ...fields}` as one line after bounded
/// admission and redaction.
pub fn event(level: &str, event: &str, fields: Value) {
    let rendered = format_log_line(level, event, &fields, now_ms());
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{rendered}");
}

pub fn info(name: &str, fields: Value) {
    event("info", name, fields);
}

pub fn warn(name: &str, fields: Value) {
    event("warn", name, fields);
}

/// Metric aggregation kind stored in [`BoundedMetricRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricKind {
    Counter,
    Gauge,
}

impl MetricKind {
    #[must_use]
    pub const fn openmetrics_type(self) -> &'static str {
        match self {
            Self::Counter => "counter",
            Self::Gauge => "gauge",
        }
    }
}

/// Fail-closed rejection reason for bounded metric recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricRecordError {
    InvalidLimit,
    InvalidMetricName,
    InvalidLabelName,
    DuplicateLabel,
    TooManyLabels,
    LabelOverBound,
    EnvelopeOverBound,
    KindMismatch,
    CardinalityDenied,
    AdmissionRejected,
}

impl MetricRecordError {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidLimit => "invalid_limit",
            Self::InvalidMetricName => "invalid_metric_name",
            Self::InvalidLabelName => "invalid_label_name",
            Self::DuplicateLabel => "duplicate_label",
            Self::TooManyLabels => "too_many_labels",
            Self::LabelOverBound => "label_over_bound",
            Self::EnvelopeOverBound => "envelope_over_bound",
            Self::KindMismatch => "kind_mismatch",
            Self::CardinalityDenied => "cardinality_denied",
            Self::AdmissionRejected => "admission_rejected",
        }
    }
}

impl fmt::Display for MetricRecordError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Outcome of admitting one metric sample into [`BoundedMetricRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricRecordOutcome {
    /// Sample recorded under an active bounded series.
    Admitted {
        series_identity: Identity,
        redacted_count: u32,
    },
    /// Series exceeded `max_series_per_metric` and folded into the deterministic
    /// [`OVERFLOW_LABEL_VALUE`] (`"__overflow__"`) bucket.
    CoalescedOverflow {
        overflow_series_identity: Identity,
        redacted_count: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MetricSeriesPoint {
    labels: Vec<(String, String)>,
    counter_total: u64,
    gauge_value: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MetricBucket {
    kind: MetricKind,
    series: BTreeMap<Identity, MetricSeriesPoint>,
    overflow_series_identity: Option<Identity>,
    overflow_count: u64,
    overflow_counter_total: u64,
    overflow_gauge_value: i64,
}

// r[impl kiln.eco.infra.observability]
// r[impl kiln.eco.infra.observability.cardinality]
/// Cardinality-capped, secret-scrubbing metric registry backed by
/// `bounded-observability-core` series admission and coalescing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedMetricRegistry {
    max_series_per_metric: u32,
    series_overflow: SeriesOverflow,
    metrics: BTreeMap<String, MetricBucket>,
}

impl Default for BoundedMetricRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BoundedMetricRegistry {
    /// Construct a registry with [`MAX_SERIES_PER_METRIC`] (`1_024`) active series
    /// per metric and deterministic [`SeriesOverflow::Coalesce`] overflow folding.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_series_per_metric: MAX_SERIES_PER_METRIC,
            series_overflow: SeriesOverflow::Coalesce,
            metrics: BTreeMap::new(),
        }
    }

    /// Construct a registry with explicit series cap and overflow policy.
    ///
    /// # Errors
    /// Returns [`MetricRecordError::InvalidLimit`] when `max_series_per_metric == 0`.
    pub const fn try_with_limits(
        max_series_per_metric: u32,
        series_overflow: SeriesOverflow,
    ) -> Result<Self, MetricRecordError> {
        if max_series_per_metric == 0 {
            return Err(MetricRecordError::InvalidLimit);
        }
        Ok(Self {
            max_series_per_metric,
            series_overflow,
            metrics: BTreeMap::new(),
        })
    }

    /// Record a monotonic counter increment through `bounded-observability-core`.
    ///
    /// # Errors
    /// Returns [`MetricRecordError`] if the metric name, labels, bounds, kind,
    /// or `SeriesOverflow::Deny` policy rejects the sample.
    pub fn record_counter(
        &mut self,
        metric: &str,
        delta: u64,
        labels: &[(&str, &str)],
    ) -> Result<MetricRecordOutcome, MetricRecordError> {
        self.record_sample(metric, MetricValue::Counter(delta), labels)
    }

    /// Record a signed gauge observation through `bounded-observability-core`.
    ///
    /// # Errors
    /// Returns [`MetricRecordError`] if the metric name, labels, bounds, kind,
    /// or `SeriesOverflow::Deny` policy rejects the sample.
    pub fn record_gauge(
        &mut self,
        metric: &str,
        value: i64,
        labels: &[(&str, &str)],
    ) -> Result<MetricRecordOutcome, MetricRecordError> {
        self.record_sample(metric, MetricValue::Gauge(value), labels)
    }

    fn record_sample(
        &mut self,
        metric: &str,
        value: MetricValue,
        labels: &[(&str, &str)],
    ) -> Result<MetricRecordOutcome, MetricRecordError> {
        if !valid_metric_name(metric) {
            return Err(MetricRecordError::InvalidMetricName);
        }
        let kind = match value {
            MetricValue::Counter(_) => MetricKind::Counter,
            MetricValue::Gauge(_) => MetricKind::Gauge,
        };
        if let Some(existing) = self.metrics.get(metric)
            && existing.kind != kind
        {
            return Err(MetricRecordError::KindMismatch);
        }
        let label_count =
            u32::try_from(labels.len()).map_err(|_| MetricRecordError::TooManyLabels)?;
        if label_count > MAX_LABELS_PER_METRIC {
            return Err(MetricRecordError::TooManyLabels);
        }

        let mut rules = Vec::with_capacity(labels.len());
        let mut drafts = Vec::with_capacity(labels.len());
        let mut seen_keys = Vec::with_capacity(labels.len());
        for &(key, raw_value) in labels {
            if !valid_label_name(key) {
                return Err(MetricRecordError::InvalidLabelName);
            }
            if seen_keys.contains(&key) {
                return Err(MetricRecordError::DuplicateLabel);
            }
            seen_keys.push(key);

            let sensitive = is_sensitive_key(key) || contains_secret_marker(raw_value);
            let (sensitivity, projection, cardinality_role) = if sensitive {
                (
                    Sensitivity::Secret,
                    Projection::Remove,
                    CardinalityRole::Metadata,
                )
            } else {
                (
                    Sensitivity::Public,
                    Projection::Keep,
                    CardinalityRole::Series,
                )
            };
            rules.push(FieldRule {
                name: key.to_owned(),
                value_type: FieldType::Text,
                sensitivity,
                projection,
                max_bytes: MAX_LABEL_VALUE_BYTES,
                cardinality_role,
            });
            drafts.push(FieldDraft {
                name: key.to_owned(),
                value: FieldValue::Text(raw_value.to_owned()),
            });
        }

        let profile_identity = Identity::derive(METRIC_PROFILE_DOMAIN, &[metric.as_bytes()])
            .map_err(|_| MetricRecordError::AdmissionRejected)?;
        let subject_identity = Identity::derive(LOG_SUBJECT_DOMAIN, &[b"kiln-fleet"])
            .map_err(|_| MetricRecordError::AdmissionRejected)?;
        let operation_identity = Identity::derive(METRIC_OPERATION_DOMAIN, &[metric.as_bytes()])
            .map_err(|_| MetricRecordError::AdmissionRejected)?;
        let inventory_identity = Identity::derive(METRIC_INVENTORY_DOMAIN, &[metric.as_bytes()])
            .map_err(|_| MetricRecordError::AdmissionRejected)?;
        let window_identity = Identity::derive(METRIC_WINDOW_DOMAIN, &[b"process"])
            .map_err(|_| MetricRecordError::AdmissionRejected)?;

        let active_series = self
            .metrics
            .get(metric)
            .map(|bucket| bucket.series.keys().copied().collect::<Vec<_>>())
            .unwrap_or_default();

        let profile = Profile {
            schema_version: PROFILE_SCHEMA_VERSION,
            profile_identity,
            envelope_kind: EnvelopeKind::Metric,
            field_rules: rules,
            limits: ProfileLimits {
                max_name_bytes: MAX_METRIC_NAME_BYTES,
                max_fields: MAX_LABELS_PER_METRIC,
                max_envelope_bytes: MAX_METRIC_ENVELOPE_BYTES,
                max_active_series: self.max_series_per_metric,
                max_inventory_entries: self.max_series_per_metric,
            },
            sampling: SamplingRule::All,
            series_overflow: self.series_overflow,
            observation_class: ObservationClass::BestEffortTelemetry,
        };
        let draft = EnvelopeDraft {
            schema_version: ENVELOPE_SCHEMA_VERSION,
            subject_identity,
            operation_identity,
            observed_tick: 0,
            body: EnvelopeBody::Metric {
                name: metric.to_owned(),
                value,
            },
            fields: drafts,
        };
        let cardinality = CardinalityObservation {
            inventory_identity,
            window_identity,
            active_series,
        };

        let outcome = evaluate(
            &profile,
            &draft,
            AdmissionContext {
                cardinality: Some(&cardinality),
                sampling_entropy: None,
            },
        )
        .map_err(|error| match error {
            AdmissionError::InvalidBodyName => MetricRecordError::InvalidMetricName,
            AdmissionError::TooManyFields
            | AdmissionError::Profile(ProfileError::TooManyFields) => {
                MetricRecordError::TooManyLabels
            }
            AdmissionError::DuplicateField
            | AdmissionError::Profile(ProfileError::DuplicateField) => {
                MetricRecordError::DuplicateLabel
            }
            AdmissionError::FieldOverBound => MetricRecordError::LabelOverBound,
            AdmissionError::EnvelopeOverBound => MetricRecordError::EnvelopeOverBound,
            AdmissionError::CardinalityDenied => MetricRecordError::CardinalityDenied,
            AdmissionError::Profile(ProfileError::InvalidFieldName) => {
                MetricRecordError::InvalidLabelName
            }
            _ => MetricRecordError::AdmissionRejected,
        })?;

        let bucket = self
            .metrics
            .entry(metric.to_owned())
            .or_insert_with(|| MetricBucket {
                kind,
                series: BTreeMap::new(),
                overflow_series_identity: None,
                overflow_count: 0,
                overflow_counter_total: 0,
                overflow_gauge_value: 0,
            });

        match outcome {
            AdmissionOutcome::Admitted { envelope, .. } => {
                let series_identity = envelope.series_identity();
                let redacted_count = envelope.redacted_field_count();
                let safe_labels = envelope
                    .fields()
                    .iter()
                    .filter_map(|field| match field.value() {
                        SafeValue::Text(text) => Some((field.name().to_owned(), text.clone())),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let entry =
                    bucket
                        .series
                        .entry(series_identity)
                        .or_insert_with(|| MetricSeriesPoint {
                            labels: safe_labels,
                            counter_total: 0,
                            gauge_value: 0,
                        });
                match value {
                    MetricValue::Counter(delta) => {
                        entry.counter_total = entry.counter_total.saturating_add(delta);
                    }
                    MetricValue::Gauge(gauge) => {
                        entry.gauge_value = gauge;
                    }
                }
                Ok(MetricRecordOutcome::Admitted {
                    series_identity,
                    redacted_count,
                })
            }
            AdmissionOutcome::Coalesced { envelope, .. } => {
                let overflow_series_identity = envelope.series_identity();
                let redacted_count = envelope.redacted_field_count();
                bucket.overflow_series_identity = Some(overflow_series_identity);
                bucket.overflow_count = bucket.overflow_count.saturating_add(1);
                match value {
                    MetricValue::Counter(delta) => {
                        bucket.overflow_counter_total =
                            bucket.overflow_counter_total.saturating_add(delta);
                    }
                    MetricValue::Gauge(gauge) => {
                        bucket.overflow_gauge_value = gauge;
                    }
                }
                Ok(MetricRecordOutcome::CoalescedOverflow {
                    overflow_series_identity,
                    redacted_count,
                })
            }
            AdmissionOutcome::SampledOut { .. } => Err(MetricRecordError::AdmissionRejected),
        }
    }

    /// Number of active tracked series for `metric` (bounded by `max_series_per_metric`).
    #[must_use]
    pub fn active_series_count(&self, metric: &str) -> usize {
        self.metrics
            .get(metric)
            .map_or(0, |bucket| bucket.series.len())
    }

    /// Number of samples folded into [`OVERFLOW_LABEL_VALUE`] for `metric`.
    #[must_use]
    pub fn overflow_count(&self, metric: &str) -> u64 {
        self.metrics
            .get(metric)
            .map_or(0, |bucket| bucket.overflow_count)
    }

    /// Accumulated counter value folded into the `__overflow__` bucket for `metric`.
    #[must_use]
    pub fn overflow_counter_total(&self, metric: &str) -> u64 {
        self.metrics
            .get(metric)
            .map_or(0, |bucket| bucket.overflow_counter_total)
    }

    /// Deterministic OpenMetrics 1.0 text exposition of all bounded series and
    /// overflow buckets.
    #[must_use]
    pub fn render_openmetrics(&self) -> String {
        let mut out = String::new();
        for (metric, bucket) in &self.metrics {
            let _ = writeln!(out, "# TYPE {metric} {}", bucket.kind.openmetrics_type());
            for point in bucket.series.values() {
                let _ = write!(out, "{metric}");
                if !point.labels.is_empty() {
                    out.push('{');
                    for (idx, (key, val)) in point.labels.iter().enumerate() {
                        if idx > 0 {
                            out.push(',');
                        }
                        let _ = write!(out, "{key}=\"{}\"", escape_openmetrics_label(val));
                    }
                    out.push('}');
                }
                match bucket.kind {
                    MetricKind::Counter => {
                        let _ = writeln!(out, " {}", point.counter_total);
                    }
                    MetricKind::Gauge => {
                        let _ = writeln!(out, " {}", point.gauge_value);
                    }
                }
            }
            if bucket.overflow_count > 0 {
                match bucket.kind {
                    MetricKind::Counter => {
                        let _ = writeln!(
                            out,
                            "{metric}{{series=\"{OVERFLOW_LABEL_VALUE}\"}} {}",
                            bucket.overflow_counter_total
                        );
                    }
                    MetricKind::Gauge => {
                        let _ = writeln!(
                            out,
                            "{metric}{{series=\"{OVERFLOW_LABEL_VALUE}\"}} {}",
                            bucket.overflow_gauge_value
                        );
                    }
                }
                let _ = writeln!(out, "# TYPE {metric}_overflow_total counter");
                let _ = writeln!(out, "{metric}_overflow_total {}", bucket.overflow_count);
            }
        }
        out.push_str("# EOF\n");
        out
    }

    /// Export a one-shot snapshot of all counters, gauges, and histogram counts
    /// from an `iroh_metrics::Registry` into this bounded registry, preserving
    /// `MAX_SERIES_PER_METRIC` and `__overflow__` folding.
    ///
    /// # Errors
    /// Returns [`MetricRecordError`] if a metric name, label, bound, or
    /// `SeriesOverflow::Deny` cap rejects an exported sample.
    pub fn record_iroh_registry(
        &mut self,
        iroh_registry: &iroh_metrics::Registry,
    ) -> Result<IrohMetricsExportSummary, MetricRecordError> {
        let mut bridge = IrohMetricsBridge::new();
        bridge.sync_registry(iroh_registry, self)
    }
}

/// Summary returned after exporting an `iroh_metrics::Registry` into
/// [`BoundedMetricRegistry`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrohMetricsExportSummary {
    pub exported_series: usize,
    pub overflow_series: usize,
}

type CounterSeriesKey = Vec<(String, String)>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct BridgeCounterTracker {
    series_totals: BTreeMap<CounterSeriesKey, u64>,
    overflow_total: u64,
    has_recorded_overflow: bool,
}

/// Stateful incremental exporter projecting `iroh_metrics::Registry` counters
/// and gauges into [`BoundedMetricRegistry`] without double-counting monotonic
/// counters across scrapes, while keeping internal delta state bounded by
/// [`MAX_SERIES_PER_METRIC`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrohMetricsBridge {
    max_tracked_series_per_metric: usize,
    last_counters: BTreeMap<String, BridgeCounterTracker>,
}

impl Default for IrohMetricsBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl IrohMetricsBridge {
    /// Construct a bridge bounded to [`MAX_SERIES_PER_METRIC`] tracked counter
    /// series per metric name.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            max_tracked_series_per_metric: MAX_SERIES_PER_METRIC as usize,
            last_counters: BTreeMap::new(),
        }
    }

    /// Construct a bridge with an explicit per-metric counter delta cap.
    ///
    /// # Errors
    /// Returns [`MetricRecordError::InvalidLimit`] when `max_tracked_series_per_metric == 0`.
    pub const fn try_with_max_tracked_series(
        max_tracked_series_per_metric: u32,
    ) -> Result<Self, MetricRecordError> {
        if max_tracked_series_per_metric == 0 {
            return Err(MetricRecordError::InvalidLimit);
        }
        Ok(Self {
            max_tracked_series_per_metric: max_tracked_series_per_metric as usize,
            last_counters: BTreeMap::new(),
        })
    }

    /// Export all metrics currently registered in `iroh_registry` into `target`,
    /// preserving `target`'s series cap and `__overflow__` folding.
    ///
    /// # Errors
    /// Returns [`MetricRecordError`] if schema/value alignment fails or `target`
    /// rejects an exported metric under its bounds or overflow policy.
    pub fn sync_registry(
        &mut self,
        iroh_registry: &iroh_metrics::Registry,
        target: &mut BoundedMetricRegistry,
    ) -> Result<IrohMetricsExportSummary, MetricRecordError> {
        let mut schema = iroh_metrics::encoding::Schema::new_without_help();
        let mut values = iroh_metrics::encoding::Values::default();
        iroh_registry.encode_schema(Some(&mut schema), &mut values);
        if schema.items.len() != values.items.len() {
            return Err(MetricRecordError::AdmissionRejected);
        }

        let mut summary = IrohMetricsExportSummary::default();
        let mut scrape_overflow_sums: BTreeMap<String, u64> = BTreeMap::new();
        let mut first_overflow_metrics: BTreeMap<String, bool> = BTreeMap::new();

        for (item, value) in schema.items.iter().zip(values.items.iter()) {
            let metric_name = normalize_iroh_metric_name(&item.prefixed_name());
            let label_refs: Vec<(&str, &str)> = item
                .labels
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();

            let outcome = match value {
                iroh_metrics::MetricValue::Counter(total) => self.record_tracked_counter(
                    &metric_name,
                    &item.labels,
                    &label_refs,
                    *total,
                    target,
                    &mut scrape_overflow_sums,
                    &mut first_overflow_metrics,
                )?,
                iroh_metrics::MetricValue::Gauge(gauge) => {
                    Some(target.record_gauge(&metric_name, *gauge, &label_refs)?)
                }
                iroh_metrics::MetricValue::Histogram { count, .. } => {
                    let count_name = format!("{metric_name}_count");
                    self.record_tracked_counter(
                        &count_name,
                        &item.labels,
                        &label_refs,
                        *count,
                        target,
                        &mut scrape_overflow_sums,
                        &mut first_overflow_metrics,
                    )?
                }
                _ => None,
            };

            match outcome {
                Some(MetricRecordOutcome::Admitted { .. }) => {
                    summary.exported_series = summary.exported_series.saturating_add(1);
                }
                Some(MetricRecordOutcome::CoalescedOverflow { .. }) => {
                    summary.overflow_series = summary.overflow_series.saturating_add(1);
                }
                None => {}
            }
        }

        for (metric_name, observed_overflow_sum) in scrape_overflow_sums {
            let tracker = self.last_counters.entry(metric_name.clone()).or_default();
            if tracker.has_recorded_overflow {
                let delta = observed_overflow_sum.saturating_sub(tracker.overflow_total);
                tracker.overflow_total = observed_overflow_sum;
                if delta > 0 {
                    let outcome = target.record_counter(
                        &metric_name,
                        delta,
                        &[("series", OVERFLOW_LABEL_VALUE)],
                    )?;
                    match outcome {
                        MetricRecordOutcome::Admitted { .. } => {
                            summary.exported_series = summary.exported_series.saturating_add(1);
                        }
                        MetricRecordOutcome::CoalescedOverflow { .. } => {
                            summary.overflow_series = summary.overflow_series.saturating_add(1);
                        }
                    }
                }
            } else {
                tracker.overflow_total = observed_overflow_sum;
                tracker.has_recorded_overflow = true;
            }
        }
        Ok(summary)
    }

    #[allow(clippy::too_many_arguments)]
    fn record_tracked_counter(
        &mut self,
        metric_name: &str,
        labels: &[(String, String)],
        label_refs: &[(&str, &str)],
        current_total: u64,
        target: &mut BoundedMetricRegistry,
        scrape_overflow_sums: &mut BTreeMap<String, u64>,
        first_overflow_metrics: &mut BTreeMap<String, bool>,
    ) -> Result<Option<MetricRecordOutcome>, MetricRecordError> {
        let max_tracked = self.max_tracked_series_per_metric;
        let tracker = self
            .last_counters
            .entry(metric_name.to_owned())
            .or_default();
        let key: CounterSeriesKey = labels.to_vec();

        if let Some(prev) = tracker.series_totals.get_mut(&key) {
            let delta = if current_total >= *prev {
                current_total.saturating_sub(*prev)
            } else {
                current_total
            };
            *prev = current_total;
            if delta == 0 && target.metrics.contains_key(metric_name) {
                return Ok(None);
            }
            return target
                .record_counter(metric_name, delta, label_refs)
                .map(Some);
        }

        if tracker.series_totals.len() < max_tracked {
            tracker.series_totals.insert(key, current_total);
            return target
                .record_counter(metric_name, current_total, label_refs)
                .map(Some);
        }

        // Excess series beyond the bridge's cardinality cap: accumulate the
        // scrape's aggregate overflow sum without growing `series_totals`.
        let sum_entry = scrape_overflow_sums
            .entry(metric_name.to_owned())
            .or_insert(0);
        *sum_entry = sum_entry.saturating_add(current_total);

        let is_first_overflow = *first_overflow_metrics
            .entry(metric_name.to_owned())
            .or_insert(!tracker.has_recorded_overflow);
        if is_first_overflow {
            target
                .record_counter(metric_name, current_total, label_refs)
                .map(Some)
        } else {
            Ok(None)
        }
    }
}

fn normalize_iroh_metric_name(raw: &str) -> String {
    raw.chars()
        .map(|ch| if ch == '-' { '_' } else { ch })
        .collect()
}

/// Backpressure-free latest-state fleet readiness fanout wrapper backed by
/// `n0_watcher::Watchable<T>`.
///
/// Slow observers always read the most recent published state without channel-full
/// backpressure or losing updates when producers outpace readers.
#[derive(Clone, Debug, Default)]
pub struct ReadinessWatch<T> {
    inner: n0_watcher::Watchable<T>,
}

impl<T: Clone + Eq> ReadinessWatch<T> {
    /// Construct a readiness watch initialized with `initial`.
    #[must_use]
    pub fn new(initial: T) -> Self {
        Self {
            inner: n0_watcher::Watchable::new(initial),
        }
    }

    /// Publish a new readiness snapshot, waking active watchers if the value changed.
    ///
    /// Returns `true` if `next` differed from the current state, `false` otherwise.
    pub fn publish(&self, next: T) -> bool {
        self.inner.set(next).is_ok()
    }

    /// Return a clone of the latest published readiness state.
    #[must_use]
    pub fn current(&self) -> T {
        self.inner.get()
    }

    /// Subscribe a new latest-state watcher (`n0_watcher::Direct<T>`).
    #[must_use]
    pub fn watch(&self) -> n0_watcher::Direct<T> {
        self.inner.watch()
    }

    /// Return `true` when at least one active watcher is subscribed.
    #[must_use]
    pub fn has_watchers(&self) -> bool {
        self.inner.has_watchers()
    }

    /// Borrow the underlying `n0_watcher::Watchable<T>`.
    #[must_use]
    pub const fn as_watchable(&self) -> &n0_watcher::Watchable<T> {
        &self.inner
    }
}

fn valid_metric_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= usize::try_from(MAX_METRIC_NAME_BYTES).unwrap_or(0)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':'))
}

fn valid_label_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= usize::try_from(MAX_LOG_NAME_BYTES).unwrap_or(0)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn escape_openmetrics_label(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QueuedLogEntry {
    line: String,
    estimated_bytes: u64,
    ts_ms: u64,
}

/// Loss-visible, fixed-capacity structured log sink queue backed by
/// `bounded_observability_core::buffer::plan_enqueue`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedLogSink {
    limits: QueueLimits,
    overflow_action: OverflowAction,
    entries: VecDeque<QueuedLogEntry>,
    queued_bytes: u64,
    queued_batches: u32,
    current_batch_events: u32,
    current_batch_bytes: u64,
    dropped_count: u64,
    coalesced_count: u64,
    backpressured_count: u64,
    blocked_count: u64,
}

impl BoundedLogSink {
    /// Construct a bounded log sink with explicit queue limits and overflow behavior.
    ///
    /// # Errors
    /// Returns [`LogAdmissionError::AdmissionRejected`] when any limit in `limits` is zero.
    pub const fn try_new(
        limits: QueueLimits,
        overflow_action: OverflowAction,
    ) -> Result<Self, LogAdmissionError> {
        if limits.max_events == 0
            || limits.max_bytes == 0
            || limits.max_batches == 0
            || limits.max_batch_events == 0
            || limits.max_batch_bytes == 0
            || limits.max_age_ticks == 0
        {
            return Err(LogAdmissionError::AdmissionRejected);
        }
        Ok(Self {
            limits,
            overflow_action,
            entries: VecDeque::new(),
            queued_bytes: 0,
            queued_batches: 0,
            current_batch_events: 0,
            current_batch_bytes: 0,
            dropped_count: 0,
            coalesced_count: 0,
            backpressured_count: 0,
            blocked_count: 0,
        })
    }

    /// Admit, redact, and enqueue one structured log line using `plan_enqueue`.
    ///
    /// # Errors
    /// Returns [`LogAdmissionError`] if the log event fails admission or
    /// exceeds the configured batch byte budget.
    pub fn enqueue(
        &mut self,
        level: &str,
        event: &str,
        fields: &Value,
        ts_ms: u64,
        class: ObservationClass,
    ) -> Result<QueueDecision, LogAdmissionError> {
        let (envelope, admitted) = admit_log_envelope(level, event, fields, class)?;
        if envelope.estimated_bytes() > self.limits.max_batch_bytes {
            return Err(LogAdmissionError::EnvelopeOverBound);
        }
        let queued_events =
            u32::try_from(self.entries.len()).map_err(|_| LogAdmissionError::EnvelopeOverBound)?;
        let oldest_age_ticks = self
            .entries
            .front()
            .map_or(0, |front| ts_ms.saturating_sub(front.ts_ms));
        let observation = QueueObservation {
            queued_events,
            queued_bytes: self.queued_bytes,
            queued_batches: self.queued_batches,
            current_batch_events: self.current_batch_events,
            current_batch_bytes: self.current_batch_bytes,
            oldest_age_ticks,
        };
        let decision = plan_enqueue(
            &envelope,
            class,
            self.overflow_action,
            observation,
            self.limits,
        )
        .map_err(|_| LogAdmissionError::AdmissionRejected)?;

        match decision {
            QueueDecision::Enqueue(plan) => {
                let mut line = Map::new();
                line.insert("ts_ms".into(), Value::from(ts_ms));
                line.insert("level".into(), Value::from(level));
                line.insert("event".into(), Value::from(event));
                if admitted.redacted_count > 0 && !admitted.fields.contains_key("redacted_fields") {
                    line.insert(
                        "redacted_fields".into(),
                        Value::from(admitted.redacted_count),
                    );
                }
                line.extend(admitted.fields);
                self.entries.push_back(QueuedLogEntry {
                    line: Value::Object(line).to_string(),
                    estimated_bytes: envelope.estimated_bytes(),
                    ts_ms,
                });
                self.queued_bytes = plan.next_bytes;
                self.queued_batches = plan.next_batches.max(1);
                if plan.is_new_batch {
                    self.current_batch_events = 1;
                    self.current_batch_bytes = envelope.estimated_bytes();
                } else {
                    self.current_batch_events = self.current_batch_events.saturating_add(1);
                    self.current_batch_bytes = self
                        .current_batch_bytes
                        .saturating_add(envelope.estimated_bytes());
                }
            }
            QueueDecision::Dropped => {
                self.dropped_count = self.dropped_count.saturating_add(1);
            }
            QueueDecision::Coalesced => {
                self.coalesced_count = self.coalesced_count.saturating_add(1);
            }
            QueueDecision::Backpressured => {
                self.backpressured_count = self.backpressured_count.saturating_add(1);
            }
            QueueDecision::BlockingFailure => {
                self.blocked_count = self.blocked_count.saturating_add(1);
            }
        }
        Ok(decision)
    }

    /// Drain all queued JSONL lines in FIFO order and reset queue occupancy.
    pub fn drain_all(&mut self) -> Vec<String> {
        let drained = self.entries.drain(..).map(|entry| entry.line).collect();
        self.queued_bytes = 0;
        self.queued_batches = 0;
        self.current_batch_events = 0;
        self.current_batch_bytes = 0;
        drained
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    #[must_use]
    pub const fn coalesced_count(&self) -> u64 {
        self.coalesced_count
    }

    #[must_use]
    pub const fn backpressured_count(&self) -> u64 {
        self.backpressured_count
    }

    #[must_use]
    pub const fn blocked_count(&self) -> u64 {
        self.blocked_count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admits_bounded_fields_and_redacts_secrets() -> Result<(), LogAdmissionError> {
        let admitted = admit_log_fields(
            "info",
            "api.handoff",
            &json!({
                "attempt": "att-1",
                "fence": 3,
                "draining": false,
                "reason": null,
                "token": "ghp_supersecret123456",
                "detail": "Authorization Bearer xyz-secret",
            }),
        )?;

        assert_eq!(admitted.redacted_count, 2);
        assert_eq!(admitted.fields.get("attempt"), Some(&json!("att-1")));
        assert_eq!(admitted.fields.get("fence"), Some(&json!(3)));
        assert_eq!(admitted.fields.get("draining"), Some(&json!(false)));
        assert_eq!(admitted.fields.get("reason"), Some(&Value::Null));
        assert!(!admitted.fields.contains_key("token"));
        assert!(!admitted.fields.contains_key("detail"));
        Ok(())
    }

    #[test]
    fn rejects_oversized_fields_too_many_fields_and_invalid_inputs() {
        assert_eq!(
            admit_log_fields("trace", "api.handoff", &json!({})),
            Err(LogAdmissionError::InvalidLevel)
        );
        assert_eq!(
            admit_log_fields("info", "", &json!({})),
            Err(LogAdmissionError::InvalidEventName)
        );
        assert_eq!(
            admit_log_fields("info", "api.handoff", &json!(["not-an-object"])),
            Err(LogAdmissionError::InvalidFieldsShape)
        );

        let oversized_value = "a".repeat(
            usize::try_from(MAX_LOG_FIELD_VALUE_BYTES)
                .unwrap_or(0)
                .saturating_add(1),
        );
        assert_eq!(
            admit_log_fields("warn", "api.error", &json!({ "error": oversized_value })),
            Err(LogAdmissionError::FieldOverBound)
        );

        let mut too_many = Map::new();
        for idx in 0..=MAX_LOG_FIELDS {
            too_many.insert(format!("k{idx}"), Value::from(idx));
        }
        assert_eq!(
            admit_log_fields("info", "api.many", &Value::Object(too_many)),
            Err(LogAdmissionError::TooManyFields)
        );

        let big_field = "b".repeat(usize::try_from(MAX_LOG_FIELD_VALUE_BYTES).unwrap_or(0));
        let mut envelope_overflow = Map::new();
        for idx in 0..5 {
            envelope_overflow.insert(format!("f{idx}"), Value::String(big_field.clone()));
        }
        assert_eq!(
            admit_log_fields("info", "api.overflow", &Value::Object(envelope_overflow)),
            Err(LogAdmissionError::EnvelopeOverBound)
        );
    }

    // r[verify kiln.eco.infra.observability.redaction]
    #[test]
    fn scrubs_bearer_api_keys_tokens_and_pem_blocks_deterministically() {
        assert_eq!(
            scrub_secret_text("Authorization: Bearer ghp_secret123"),
            "Authorization: Bearer [REDACTED]"
        );
        assert_eq!(
            scrub_secret_text("header X-Api-Key: sk-live-99999 failed"),
            "header X-Api-Key: [REDACTED] failed"
        );
        assert_eq!(
            scrub_secret_text("leaked github_pat_abc123 and glpat-xyz987 on task-1"),
            "leaked [REDACTED] and [REDACTED] on task-1"
        );
        assert_eq!(
            scrub_secret_text(
                "prefix -----BEGIN OPENSSH PRIVATE KEY-----\nabc123\n-----END OPENSSH PRIVATE KEY----- suffix"
            ),
            "prefix [REDACTED] suffix"
        );

        let formatted = format_log_line(
            "warn",
            "api.auth_failed",
            &json!({
                "task": "task-1",
                "x-api-key": "raw-api-key-value",
                "header": "Authorization: Bearer ghp_secret123",
            }),
            1_700_000_000_000,
        );
        assert!(formatted.contains("\"task\":\"task-1\""));
        assert!(formatted.contains("\"redacted_fields\":2"));
        assert!(!formatted.contains("ghp_secret123"));
        assert!(!formatted.contains("raw-api-key-value"));
    }

    // r[verify kiln.eco.infra.observability.cardinality]
    #[test]
    fn metric_registry_caps_active_series_and_folds_excess_into_overflow()
    -> Result<(), MetricRecordError> {
        let mut registry = BoundedMetricRegistry::new();
        for idx in 0..1_500_u32 {
            let repo = format!("OnixResearch/repo-{idx}");
            let outcome = registry.record_counter(
                "kiln_fleet_claims_total",
                1,
                &[("repo", repo.as_str())],
            )?;
            if idx < MAX_SERIES_PER_METRIC {
                assert!(matches!(outcome, MetricRecordOutcome::Admitted { .. }));
            } else {
                assert!(matches!(
                    outcome,
                    MetricRecordOutcome::CoalescedOverflow { .. }
                ));
            }
        }

        assert_eq!(
            registry.active_series_count("kiln_fleet_claims_total"),
            usize::try_from(MAX_SERIES_PER_METRIC).unwrap_or(0)
        );
        assert_eq!(registry.overflow_count("kiln_fleet_claims_total"), 476);
        assert_eq!(
            registry.overflow_counter_total("kiln_fleet_claims_total"),
            476
        );

        // Existing series still updates in place without overflowing.
        let existing = registry.record_counter(
            "kiln_fleet_claims_total",
            2,
            &[("repo", "OnixResearch/repo-0")],
        )?;
        assert!(matches!(existing, MetricRecordOutcome::Admitted { .. }));
        assert_eq!(registry.overflow_count("kiln_fleet_claims_total"), 476);

        let rendered = registry.render_openmetrics();
        assert!(rendered.contains("# TYPE kiln_fleet_claims_total counter"));
        assert!(rendered.contains("kiln_fleet_claims_total{series=\"__overflow__\"} 476"));
        assert!(rendered.contains("kiln_fleet_claims_total_overflow_total 476"));
        assert!(rendered.ends_with("# EOF\n"));
        Ok(())
    }

    #[test]
    fn metric_registry_rejects_bad_inputs_kind_mismatch_and_denies_when_configured()
    -> Result<(), MetricRecordError> {
        assert_eq!(
            BoundedMetricRegistry::try_with_limits(0, SeriesOverflow::Coalesce),
            Err(MetricRecordError::InvalidLimit)
        );

        let mut deny_reg = BoundedMetricRegistry::try_with_limits(2, SeriesOverflow::Deny)?;
        let _ = deny_reg.record_gauge("kiln_active_agents", 3, &[("host", "aspen1")])?;
        let _ = deny_reg.record_gauge("kiln_active_agents", 4, &[("host", "aspen3")])?;
        assert_eq!(
            deny_reg.record_gauge("kiln_active_agents", 5, &[("host", "britton-desktop")]),
            Err(MetricRecordError::CardinalityDenied)
        );
        assert_eq!(
            deny_reg.record_counter("kiln_active_agents", 1, &[("host", "aspen1")]),
            Err(MetricRecordError::KindMismatch)
        );
        assert_eq!(
            deny_reg.record_counter("bad metric name!", 1, &[]),
            Err(MetricRecordError::InvalidMetricName)
        );
        assert_eq!(
            deny_reg.record_counter("ok_metric", 1, &[("host", "a"), ("host", "b")]),
            Err(MetricRecordError::DuplicateLabel)
        );

        let oversized_label = "x".repeat(
            usize::try_from(MAX_LABEL_VALUE_BYTES)
                .unwrap_or(0)
                .saturating_add(1),
        );
        assert_eq!(
            deny_reg.record_counter("ok_metric", 1, &[("repo", oversized_label.as_str())]),
            Err(MetricRecordError::LabelOverBound)
        );

        // Sensitive label is redacted by bounded-observability-core and never appears in output.
        let secret_outcome = deny_reg.record_counter(
            "kiln_auth_events_total",
            1,
            &[
                ("host", "aspen1"),
                ("authorization", "Bearer ghp_secret123"),
            ],
        )?;
        assert!(matches!(
            secret_outcome,
            MetricRecordOutcome::Admitted {
                redacted_count: 1,
                ..
            }
        ));
        let rendered = deny_reg.render_openmetrics();
        assert!(!rendered.contains("ghp_secret123"));
        assert!(!rendered.contains("authorization"));
        Ok(())
    }

    #[test]
    fn bounded_log_sink_enforces_capacity_and_surfaces_drops_and_blocking_failures()
    -> Result<(), LogAdmissionError> {
        let limits = QueueLimits {
            max_events: 2,
            max_bytes: 16_384,
            max_batches: 2,
            max_batch_events: 2,
            max_batch_bytes: 16_384,
            max_age_ticks: 60_000,
        };
        let mut sink = BoundedLogSink::try_new(limits, OverflowAction::Drop)?;

        let first = sink.enqueue(
            "info",
            "fleet.tick",
            &json!({ "tick": 1 }),
            1_000,
            ObservationClass::BestEffortTelemetry,
        )?;
        assert!(matches!(first, QueueDecision::Enqueue(_)));

        let second = sink.enqueue(
            "info",
            "fleet.tick",
            &json!({ "tick": 2, "token": "ghp_secret123" }),
            2_000,
            ObservationClass::BestEffortTelemetry,
        )?;
        assert!(matches!(second, QueueDecision::Enqueue(_)));

        // Third best-effort event drops visibly without growing the queue.
        let third = sink.enqueue(
            "info",
            "fleet.tick",
            &json!({ "tick": 3 }),
            3_000,
            ObservationClass::BestEffortTelemetry,
        )?;
        assert_eq!(third, QueueDecision::Dropped);
        assert_eq!(sink.len(), 2);
        assert_eq!(sink.dropped_count(), 1);

        // Mandatory evidence fails closed with BlockingFailure when saturated.
        let mandatory = sink.enqueue(
            "warn",
            "fleet.audit",
            &json!({ "action": "force_clear" }),
            4_000,
            ObservationClass::MandatoryEvidence,
        )?;
        assert_eq!(mandatory, QueueDecision::BlockingFailure);
        assert_eq!(sink.blocked_count(), 1);

        let drained = sink.drain_all();
        assert_eq!(drained.len(), 2);
        assert!(sink.is_empty());
        assert!(drained.iter().all(|line| !line.contains("ghp_secret123")));
        Ok(())
    }

    #[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord, iroh_metrics::EncodeLabelSet)]
    struct TestPeerLabels {
        peer: String,
    }

    #[derive(Debug, Default, iroh_metrics::MetricsGroup)]
    #[metrics(name = "kiln_iroh_test")]
    struct TestIrohTransportMetrics {
        #[metrics(help = "Total packets relayed")]
        packets_relayed: iroh_metrics::Counter,
        #[metrics(help = "Connected peers gauge")]
        active_peers: iroh_metrics::Gauge,
        #[metrics(help = "Per-peer requests")]
        peer_requests: iroh_metrics::Family<TestPeerLabels, iroh_metrics::Counter>,
    }

    #[test]
    fn iroh_metrics_registry_exports_counters_gauges_and_deltas_into_bounded_registry()
    -> Result<(), MetricRecordError> {
        let metrics = std::sync::Arc::new(TestIrohTransportMetrics::default());
        metrics.packets_relayed.inc_by(5);
        metrics.active_peers.set(3);
        metrics
            .peer_requests
            .get_or_create(&TestPeerLabels {
                peer: "aspen1".into(),
            })
            .inc_by(2);

        let mut iroh_reg = iroh_metrics::Registry::default();
        iroh_reg.register(
            std::sync::Arc::clone(&metrics) as std::sync::Arc<dyn iroh_metrics::MetricsGroup>
        );

        let mut bounded = BoundedMetricRegistry::new();
        let mut bridge = IrohMetricsBridge::new();

        let first = bridge.sync_registry(&iroh_reg, &mut bounded)?;
        assert_eq!(first.exported_series, 3);
        assert_eq!(first.overflow_series, 0);

        // Second scrape after incrementing by 4 more packets (total = 9) must
        // record only the delta (+4), not double-count the prior 5.
        metrics.packets_relayed.inc_by(4);
        metrics.active_peers.set(2);
        let second = bridge.sync_registry(&iroh_reg, &mut bounded)?;
        assert_eq!(second.overflow_series, 0);

        let rendered = bounded.render_openmetrics();
        assert!(rendered.contains("kiln_iroh_test_packets_relayed 9"));
        assert!(rendered.contains("kiln_iroh_test_active_peers 2"));
        assert!(rendered.contains("kiln_iroh_test_peer_requests{peer=\"aspen1\"} 2"));

        // One-shot helper also projects cleanly into a fresh registry.
        let mut one_shot = BoundedMetricRegistry::new();
        let one_shot_summary = one_shot.record_iroh_registry(&iroh_reg)?;
        assert_eq!(one_shot_summary.exported_series, 3);
        assert!(
            one_shot
                .render_openmetrics()
                .contains("kiln_iroh_test_packets_relayed 9")
        );
        Ok(())
    }

    #[test]
    fn iroh_metrics_export_folds_excess_cardinality_into_overflow_and_denies_when_configured()
    -> Result<(), MetricRecordError> {
        let metrics = std::sync::Arc::new(TestIrohTransportMetrics::default());
        let total_peers = MAX_SERIES_PER_METRIC.saturating_add(50);
        for idx in 0..total_peers {
            metrics
                .peer_requests
                .get_or_create(&TestPeerLabels {
                    peer: format!("node-{idx}"),
                })
                .inc();
        }

        let mut iroh_reg = iroh_metrics::Registry::default();
        iroh_reg.register(
            std::sync::Arc::clone(&metrics) as std::sync::Arc<dyn iroh_metrics::MetricsGroup>
        );

        // Coalescing registry caps active series at MAX_SERIES_PER_METRIC and folds 50 into __overflow__.
        let mut coalescing = BoundedMetricRegistry::new();
        let summary = coalescing.record_iroh_registry(&iroh_reg)?;
        assert_eq!(
            coalescing.active_series_count("kiln_iroh_test_peer_requests"),
            usize::try_from(MAX_SERIES_PER_METRIC).unwrap_or(0)
        );
        assert_eq!(
            coalescing.overflow_count("kiln_iroh_test_peer_requests"),
            50
        );
        assert_eq!(
            coalescing.overflow_counter_total("kiln_iroh_test_peer_requests"),
            50
        );
        assert_eq!(summary.overflow_series, 50);

        let rendered = coalescing.render_openmetrics();
        assert!(rendered.contains("kiln_iroh_test_peer_requests{series=\"__overflow__\"} 50"));
        assert!(rendered.contains("kiln_iroh_test_peer_requests_overflow_total 50"));

        // Strict SeriesOverflow::Deny registry refuses excess iroh-metrics cardinality fail-closed.
        let mut denying = BoundedMetricRegistry::try_with_limits(8, SeriesOverflow::Deny)?;
        assert_eq!(
            denying.record_iroh_registry(&iroh_reg),
            Err(MetricRecordError::CardinalityDenied)
        );
        Ok(())
    }

    #[test]
    fn readiness_watch_delivers_latest_state_without_backpressure_and_notifies_async_readers()
    -> Result<(), String> {
        use n0_watcher::Watcher as _;

        #[derive(Clone, Debug, PartialEq, Eq)]
        enum FleetReadiness {
            Booting,
            Syncing { peers: u32 },
            Ready { generation: u64 },
        }

        let watch = ReadinessWatch::new(FleetReadiness::Booting);
        assert!(!watch.has_watchers());
        assert_eq!(watch.current(), FleetReadiness::Booting);

        let mut slow_observer = watch.watch();
        let mut fast_observer = watch.watch();
        assert!(watch.has_watchers());
        assert!(slow_observer.is_connected());

        // Publishing identical state is a no-op returning false.
        assert!(!watch.publish(FleetReadiness::Booting));

        // Rapid producer updates never block; slow_observer skips intermediate
        // states and observes only the latest state.
        assert!(watch.publish(FleetReadiness::Syncing { peers: 2 }));
        assert!(watch.publish(FleetReadiness::Syncing { peers: 4 }));
        assert!(watch.publish(FleetReadiness::Ready { generation: 7 }));

        assert!(slow_observer.update());
        assert_eq!(
            slow_observer.peek(),
            &FleetReadiness::Ready { generation: 7 }
        );
        assert!(!slow_observer.update());
        assert_eq!(fast_observer.get(), FleetReadiness::Ready { generation: 7 });

        // Async updated() wakes on change and reports Disconnected once dropped.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        rt.block_on(async move {
            let mut async_obs = watch.watch();
            let next_watch = watch.clone();
            let handle = tokio::spawn(async move {
                next_watch.publish(FleetReadiness::Ready { generation: 8 });
            });
            let updated = async_obs
                .updated()
                .await
                .map_err(|e| format!("unexpected disconnect: {e}"))?;
            assert_eq!(updated, FleetReadiness::Ready { generation: 8 });
            handle.await.map_err(|e| e.to_string())?;

            drop(watch);
            let disconnected = async_obs.updated().await;
            assert!(disconnected.is_err());
            assert!(!async_obs.is_connected());
            Ok::<(), String>(())
        })?;

        Ok(())
    }
}
