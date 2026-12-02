//! Metric types, admission errors, bucket structures, and name validators.

/// Metric aggregation kind stored in [`super::BoundedMetricRegistry`].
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

impl std::fmt::Display for MetricRecordError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Outcome of admitting one metric sample into [`super::BoundedMetricRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MetricRecordOutcome {
    /// Sample recorded under an active bounded series.
    Admitted {
        series_identity: bounded_observability_identity::Identity,
        redacted_count: u32,
    },
    /// Series exceeded `max_series_per_metric` and folded into the deterministic
    /// [`super::super::policy::OVERFLOW_LABEL_VALUE`] (`"__overflow__"`) bucket.
    CoalescedOverflow {
        overflow_series_identity: bounded_observability_identity::Identity,
        redacted_count: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MetricSeriesPoint {
    pub(super) labels: Vec<(String, String)>,
    pub(super) counter_total: u64,
    pub(super) gauge_value: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MetricBucket {
    pub(super) kind: MetricKind,
    pub(super) series:
        std::collections::BTreeMap<bounded_observability_identity::Identity, MetricSeriesPoint>,
    pub(super) active_count: u64,
    pub(super) overflow_series_identity: Option<bounded_observability_identity::Identity>,
    pub(super) overflow_count: u64,
    pub(super) overflow_counter_total: u64,
    pub(super) overflow_gauge_value: i64,
}

pub(super) fn valid_metric_name(name: &str) -> bool {
    let Ok(name_len) = u32::try_from(name.len()) else {
        return false;
    };
    !name.is_empty()
        && name_len <= super::super::policy::MAX_METRIC_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':'))
}

pub(super) fn valid_label_name(name: &str) -> bool {
    let Ok(name_len) = u32::try_from(name.len()) else {
        return false;
    };
    !name.is_empty()
        && name_len <= super::super::policy::MAX_LOG_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}
