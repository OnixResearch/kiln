//! Closed observability envelope types.

/// Supported envelope schema version.
pub const ENVELOPE_SCHEMA_VERSION: u16 = 1;

/// Closed envelope kind.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnvelopeKind {
    /// One metric sample.
    Metric,
    /// One discrete event.
    Event,
    /// One bounded log record.
    Log,
    /// One span transition.
    Span,
}

impl EnvelopeKind {
    /// Returns the canonical kind label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Metric => "metric",
            Self::Event => "event",
            Self::Log => "log",
            Self::Span => "span",
        }
    }
}

/// Metric value with explicit monotonic meaning.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MetricValue {
    /// Monotonic counter value.
    Counter(u64),
    /// Signed gauge value.
    Gauge(i64),
}

/// Closed log level.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogLevel {
    /// Informational record.
    Info,
    /// Warning record.
    Warning,
    /// Error record.
    Error,
}

/// Closed span phase.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpanPhase {
    /// Span started.
    Start,
    /// Span completed.
    Complete,
    /// Span failed.
    Failed,
}

/// Kind-specific envelope body.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnvelopeBody {
    /// Metric body.
    Metric {
        /// Metric name.
        name: alloc::string::String,
        /// Metric value.
        value: MetricValue,
    },
    /// Event body.
    Event {
        /// Event name.
        name: alloc::string::String,
    },
    /// Log body.
    Log {
        /// Log target.
        name: alloc::string::String,
        /// Log level.
        level: LogLevel,
    },
    /// Span body.
    Span {
        /// Span operation name.
        name: alloc::string::String,
        /// Span phase.
        phase: SpanPhase,
    },
}

impl EnvelopeBody {
    /// Returns the closed envelope kind.
    #[must_use]
    pub const fn kind(&self) -> EnvelopeKind {
        match self {
            Self::Metric { .. } => EnvelopeKind::Metric,
            Self::Event { .. } => EnvelopeKind::Event,
            Self::Log { .. } => EnvelopeKind::Log,
            Self::Span { .. } => EnvelopeKind::Span,
        }
    }

    /// Returns the metric, event, target, or span name.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Metric { name, .. }
            | Self::Event { name }
            | Self::Log { name, .. }
            | Self::Span { name, .. } => name.as_str(),
        }
    }

    /// Returns the metric value for a metric body.
    #[must_use]
    pub const fn metric_value(&self) -> Option<MetricValue> {
        match self {
            Self::Metric { value, .. } => Some(*value),
            Self::Event { .. } | Self::Log { .. } | Self::Span { .. } => None,
        }
    }
}

/// Field value before admission.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FieldValue {
    /// UTF-8 text.
    Text(alloc::string::String),
    /// Signed integer.
    Signed(i64),
    /// Unsigned integer.
    Unsigned(u64),
    /// Boolean value.
    Boolean(bool),
}

/// One untrusted field before profile admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FieldDraft {
    /// Field name.
    pub name: alloc::string::String,
    /// Field value.
    pub value: FieldValue,
}

/// Untrusted envelope before profile admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnvelopeDraft {
    /// Schema version.
    pub schema_version: u16,
    /// Product-supplied subject identity.
    pub subject_identity: bounded_observability_identity::Identity,
    /// Product-supplied operation identity.
    pub operation_identity: bounded_observability_identity::Identity,
    /// Explicit observation time tick.
    pub observed_tick: u64,
    /// Kind-specific body.
    pub body: EnvelopeBody,
    /// Untrusted fields.
    pub fields: alloc::vec::Vec<FieldDraft>,
}

/// Value that passed projection and can enter a sink.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SafeValue {
    /// Admitted text.
    Text(alloc::string::String),
    /// Admitted signed integer.
    Signed(i64),
    /// Admitted unsigned integer.
    Unsigned(u64),
    /// Admitted boolean.
    Boolean(bool),
    /// Approved payload metadata without payload bytes.
    PayloadMetadata {
        /// Original payload byte count.
        original_bytes: u64,
        /// BLAKE3 identity of the payload.
        content_identity: bounded_observability_identity::Identity,
    },
}

/// A profile-admitted safe field.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SafeField {
    name: alloc::string::String,
    value: SafeValue,
    cardinality_role: crate::policy::CardinalityRole,
}

impl SafeField {
    /// Returns the admitted field name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    /// Returns the admitted field value.
    #[must_use]
    pub const fn value(&self) -> &SafeValue {
        &self.value
    }

    /// Returns the field cardinality role.
    #[must_use]
    pub const fn cardinality_role(&self) -> crate::policy::CardinalityRole {
        self.cardinality_role
    }

    pub(crate) fn admitted(
        name: alloc::string::String,
        value: SafeValue,
        cardinality_role: crate::policy::CardinalityRole,
    ) -> Self {
        Self {
            name,
            value,
            cardinality_role,
        }
    }
}

/// Parts used internally to construct a safe envelope.
pub(crate) struct SafeEnvelopeParts {
    pub schema_version: u16,
    pub subject_identity: bounded_observability_identity::Identity,
    pub operation_identity: bounded_observability_identity::Identity,
    pub profile_identity: bounded_observability_identity::Identity,
    pub envelope_identity: bounded_observability_identity::Identity,
    pub series_identity: bounded_observability_identity::Identity,
    pub observed_tick: u64,
    pub body: EnvelopeBody,
    pub fields: alloc::vec::Vec<SafeField>,
    pub estimated_bytes: u64,
    pub redacted_field_count: u32,
}

/// An envelope that passed shape, sensitivity, redaction, and cardinality checks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SafeEnvelope {
    schema_version: u16,
    subject_identity: bounded_observability_identity::Identity,
    operation_identity: bounded_observability_identity::Identity,
    profile_identity: bounded_observability_identity::Identity,
    envelope_identity: bounded_observability_identity::Identity,
    series_identity: bounded_observability_identity::Identity,
    observed_tick: u64,
    body: EnvelopeBody,
    fields: alloc::vec::Vec<SafeField>,
    estimated_bytes: u64,
    redacted_field_count: u32,
}

impl SafeEnvelope {
    pub(crate) fn admitted(parts: SafeEnvelopeParts) -> Self {
        Self {
            schema_version: parts.schema_version,
            subject_identity: parts.subject_identity,
            operation_identity: parts.operation_identity,
            profile_identity: parts.profile_identity,
            envelope_identity: parts.envelope_identity,
            series_identity: parts.series_identity,
            observed_tick: parts.observed_tick,
            body: parts.body,
            fields: parts.fields,
            estimated_bytes: parts.estimated_bytes,
            redacted_field_count: parts.redacted_field_count,
        }
    }

    /// Returns the schema version.
    #[must_use]
    pub const fn schema_version(&self) -> u16 {
        self.schema_version
    }

    /// Returns the subject identity.
    #[must_use]
    pub const fn subject_identity(&self) -> bounded_observability_identity::Identity {
        self.subject_identity
    }

    /// Returns the operation identity.
    #[must_use]
    pub const fn operation_identity(&self) -> bounded_observability_identity::Identity {
        self.operation_identity
    }

    /// Returns the profile identity.
    #[must_use]
    pub const fn profile_identity(&self) -> bounded_observability_identity::Identity {
        self.profile_identity
    }

    /// Returns the envelope identity.
    #[must_use]
    pub const fn envelope_identity(&self) -> bounded_observability_identity::Identity {
        self.envelope_identity
    }

    /// Returns the series identity.
    #[must_use]
    pub const fn series_identity(&self) -> bounded_observability_identity::Identity {
        self.series_identity
    }

    /// Returns the supplied observation tick.
    #[must_use]
    pub const fn observed_tick(&self) -> u64 {
        self.observed_tick
    }

    /// Returns the closed envelope kind.
    #[must_use]
    pub const fn kind(&self) -> EnvelopeKind {
        self.body.kind()
    }

    /// Returns the admitted kind-specific body.
    #[must_use]
    pub const fn body(&self) -> &EnvelopeBody {
        &self.body
    }

    /// Returns safe fields in canonical name order.
    #[must_use]
    pub fn fields(&self) -> &[SafeField] {
        self.fields.as_slice()
    }

    /// Returns the bounded estimated byte count.
    #[must_use]
    pub const fn estimated_bytes(&self) -> u64 {
        self.estimated_bytes
    }

    /// Returns the number of removed or metadata-projected fields.
    #[must_use]
    pub const fn redacted_field_count(&self) -> u32 {
        self.redacted_field_count
    }
}
