//! Bounded `OpenMetrics` projection for admitted metric envelopes.

#![forbid(unsafe_code)]

const COUNTER_TYPE: &str = "counter";
const GAUGE_TYPE: &str = "gauge";

/// `OpenMetrics` projection limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectionLimits {
    /// Maximum projected labels.
    pub max_labels: u32,
    /// Maximum rendered output bytes.
    pub max_output_bytes: u64,
}

/// Bounded projection metadata.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectionMetadata {
    /// Profile identity that admitted the metric.
    pub profile_identity: bounded_observability_identity::Identity,
    /// Admitted series identity.
    pub series_identity: bounded_observability_identity::Identity,
    /// Envelope identity.
    pub envelope_identity: bounded_observability_identity::Identity,
    /// Selected field-count bound.
    pub max_fields: u32,
    /// Selected output-byte bound.
    pub max_output_bytes: u64,
    /// Fields removed or metadata-projected before this adapter.
    pub redacted_field_count: u32,
}

/// One safe `OpenMetrics` label.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Label {
    name: String,
    value: String,
}

impl Label {
    /// Returns the label name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    /// Returns the label value.
    #[must_use]
    pub fn value(&self) -> &str {
        self.value.as_str()
    }
}

/// Projected `OpenMetrics` sample and bounded metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenMetricsSample {
    name: String,
    value: bounded_observability_core::model::MetricValue,
    labels: Vec<Label>,
    rendered: String,
    metadata: ProjectionMetadata,
}

impl OpenMetricsSample {
    /// Returns the metric name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    /// Returns the metric value.
    #[must_use]
    pub const fn value(&self) -> bounded_observability_core::model::MetricValue {
        self.value
    }

    /// Returns projected labels.
    #[must_use]
    pub fn labels(&self) -> &[Label] {
        self.labels.as_slice()
    }

    /// Returns bounded `OpenMetrics` text.
    #[must_use]
    pub fn rendered(&self) -> &str {
        self.rendered.as_str()
    }

    /// Returns profile, series, identity, bound, and loss metadata.
    #[must_use]
    pub const fn metadata(&self) -> ProjectionMetadata {
        self.metadata
    }
}

/// `OpenMetrics` projection failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectionError {
    /// Selected limits are zero.
    InvalidLimit,
    /// Envelope is not a metric.
    WrongEnvelopeKind,
    /// Metric name is invalid.
    InvalidMetricName,
    /// Series label is not bounded text.
    UnsupportedLabelValue,
    /// Label name is invalid.
    InvalidLabelName,
    /// Label count exceeds its limit.
    TooManyLabels,
    /// Rendered output exceeds its byte limit.
    OutputOverBound,
    /// Count conversion overflowed.
    ArithmeticOverflow,
}

/// Projects one admitted metric envelope.
///
/// # Errors
///
/// Returns [`ProjectionError`] for non-metrics, invalid names or labels, and
/// exceeded field or byte bounds.
pub fn project(
    envelope: &bounded_observability_core::model::SafeEnvelope,
    limits: ProjectionLimits,
) -> Result<OpenMetricsSample, ProjectionError> {
    validate_limits(limits)?;
    let bounded_observability_core::model::EnvelopeBody::Metric { name, value } = envelope.body()
    else {
        return Err(ProjectionError::WrongEnvelopeKind);
    };
    debug_assert_eq!(
        envelope.kind(),
        bounded_observability_core::model::EnvelopeKind::Metric
    );
    if !valid_metric_name(name) {
        return Err(ProjectionError::InvalidMetricName);
    }
    let labels = project_labels(envelope, limits.max_labels)?;
    let rendered = render(name, *value, labels.as_slice());
    let rendered_bytes =
        u64::try_from(rendered.len()).map_err(|_| ProjectionError::ArithmeticOverflow)?;
    if rendered_bytes > limits.max_output_bytes {
        return Err(ProjectionError::OutputOverBound);
    }
    debug_assert!(rendered_bytes <= limits.max_output_bytes);
    Ok(OpenMetricsSample {
        name: name.clone(),
        value: *value,
        labels,
        rendered,
        metadata: ProjectionMetadata {
            profile_identity: envelope.profile_identity(),
            series_identity: envelope.series_identity(),
            envelope_identity: envelope.envelope_identity(),
            max_fields: limits.max_labels,
            max_output_bytes: limits.max_output_bytes,
            redacted_field_count: envelope.redacted_field_count(),
        },
    })
}

const fn validate_limits(limits: ProjectionLimits) -> Result<(), ProjectionError> {
    if limits.max_labels == 0 || limits.max_output_bytes == 0 {
        Err(ProjectionError::InvalidLimit)
    } else {
        Ok(())
    }
}

fn project_labels(
    envelope: &bounded_observability_core::model::SafeEnvelope,
    max_labels: u32,
) -> Result<Vec<Label>, ProjectionError> {
    let labels = envelope
        .fields()
        .iter()
        .filter(|field| {
            field.cardinality_role() == bounded_observability_core::policy::CardinalityRole::Series
        })
        .map(|field| {
            if !valid_label_name(field.name()) {
                return Err(ProjectionError::InvalidLabelName);
            }
            let bounded_observability_core::model::SafeValue::Text(value) = field.value() else {
                return Err(ProjectionError::UnsupportedLabelValue);
            };
            Ok(Label {
                name: field.name().to_owned(),
                value: value.clone(),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let label_count = u32::try_from(labels.len()).map_err(|_| ProjectionError::TooManyLabels)?;
    if label_count > max_labels {
        return Err(ProjectionError::TooManyLabels);
    }
    debug_assert!(labels.len() <= envelope.fields().len());
    debug_assert!(max_labels > 0);
    Ok(labels)
}

fn render(
    name: &str,
    value: bounded_observability_core::model::MetricValue,
    labels: &[Label],
) -> String {
    let mut output = String::new();
    output.push_str("# TYPE ");
    output.push_str(name);
    output.push(' ');
    output.push_str(metric_type(value));
    output.push('\n');
    output.push_str(name);
    output.push_str(rendered_labels(labels).as_str());
    output.push(' ');
    match value {
        bounded_observability_core::model::MetricValue::Counter(number) => {
            output.push_str(number.to_string().as_str());
        }
        bounded_observability_core::model::MetricValue::Gauge(number) => {
            output.push_str(number.to_string().as_str());
        }
    }
    output.push('\n');
    debug_assert!(valid_metric_name(name));
    debug_assert!(output.ends_with('\n'));
    output
}

pub(crate) fn rendered_labels(labels: &[Label]) -> String {
    if labels.is_empty() {
        return String::new();
    }
    let mut output = String::new();
    output.push('{');
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            output.push(',');
        }
        output.push_str(label.name());
        output.push_str("=\"");
        output.push_str(escaped_label_value(label.value()).as_str());
        output.push('"');
    }
    output.push('}');
    output
}

fn escaped_label_value(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            other => escaped.push(other),
        }
    }
    escaped
}

const fn metric_type(value: bounded_observability_core::model::MetricValue) -> &'static str {
    match value {
        bounded_observability_core::model::MetricValue::Counter(_) => COUNTER_TYPE,
        bounded_observability_core::model::MetricValue::Gauge(_) => GAUGE_TYPE,
    }
}

fn valid_metric_name(name: &str) -> bool {
    valid_identifier(name)
}

fn valid_label_name(name: &str) -> bool {
    valid_identifier(name)
}

pub(crate) fn valid_identifier(name: &str) -> bool {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}
