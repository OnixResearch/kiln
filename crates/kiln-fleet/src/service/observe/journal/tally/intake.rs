//! Metric sample validation, label preparation, and bounded admission evaluation.

pub(super) struct PreparedLabels {
    pub(super) rules: Vec<bounded_observability_core::policy::FieldRule>,
    pub(super) drafts: Vec<bounded_observability_core::model::FieldDraft>,
}

pub(super) struct MetricIdentities {
    pub(super) profile: bounded_observability_identity::Identity,
    pub(super) subject: bounded_observability_identity::Identity,
    pub(super) operation: bounded_observability_identity::Identity,
    pub(super) inventory: bounded_observability_identity::Identity,
    pub(super) window: bounded_observability_identity::Identity,
}

pub(super) struct SeriesPolicy {
    pub(super) max_series_per_metric: u32,
    pub(super) series_overflow: bounded_observability_core::policy::SeriesOverflow,
    pub(super) active_series: Vec<bounded_observability_identity::Identity>,
}

pub(super) fn validate_metric_sample(
    metrics: &std::collections::BTreeMap<String, super::model::MetricBucket>,
    metric: &str,
    value: bounded_observability_core::model::MetricValue,
    labels: &[(&str, &str)],
) -> Result<super::model::MetricKind, super::model::MetricRecordError> {
    if !super::model::valid_tally_name(metric, super::super::policy::MAX_METRIC_NAME_BYTES, b':') {
        return Err(super::model::MetricRecordError::InvalidMetricName);
    }
    let kind = match value {
        bounded_observability_core::model::MetricValue::Counter(_) => {
            super::model::MetricKind::Counter
        }
        bounded_observability_core::model::MetricValue::Gauge(_) => super::model::MetricKind::Gauge,
    };
    if let Some(existing) = metrics.get(metric)
        && existing.kind != kind
    {
        return Err(super::model::MetricRecordError::KindMismatch);
    }
    let label_count =
        u32::try_from(labels.len()).map_err(|_| super::model::MetricRecordError::TooManyLabels)?;
    if label_count > super::super::policy::MAX_LABELS_PER_METRIC {
        return Err(super::model::MetricRecordError::TooManyLabels);
    }
    Ok(kind)
}

pub(super) fn prepare_metric_labels(
    labels: &[(&str, &str)],
) -> Result<PreparedLabels, super::model::MetricRecordError> {
    let mut rules = Vec::with_capacity(labels.len());
    let mut drafts = Vec::with_capacity(labels.len());
    let mut seen_keys = Vec::with_capacity(labels.len());
    for &(key, raw_value) in labels {
        if !super::model::valid_tally_name(key, super::super::policy::MAX_LOG_NAME_BYTES, b'-') {
            return Err(super::model::MetricRecordError::InvalidLabelName);
        }
        if seen_keys.contains(&key) {
            return Err(super::model::MetricRecordError::DuplicateLabel);
        }
        seen_keys.push(key);

        let is_sensitive = super::super::sanitize::is_sensitive_key(key)
            || super::super::sanitize::contains_secret_marker(raw_value);
        let (sensitivity, projection, cardinality_role) = if is_sensitive {
            (
                bounded_observability_core::policy::Sensitivity::Secret,
                bounded_observability_core::policy::Projection::Remove,
                bounded_observability_core::policy::CardinalityRole::Metadata,
            )
        } else {
            (
                bounded_observability_core::policy::Sensitivity::Public,
                bounded_observability_core::policy::Projection::Keep,
                bounded_observability_core::policy::CardinalityRole::Series,
            )
        };
        rules.push(bounded_observability_core::policy::FieldRule {
            name: key.to_owned(),
            value_type: bounded_observability_core::policy::FieldType::Text,
            sensitivity,
            projection,
            max_bytes: super::super::policy::MAX_LABEL_VALUE_BYTES,
            cardinality_role,
        });
        drafts.push(bounded_observability_core::model::FieldDraft {
            name: key.to_owned(),
            value: bounded_observability_core::model::FieldValue::Text(raw_value.to_owned()),
        });
    }
    Ok(PreparedLabels { rules, drafts })
}

pub(super) fn derive_metric_identities(
    metric: &str,
) -> Result<MetricIdentities, super::model::MetricRecordError> {
    let profile = bounded_observability_identity::Identity::derive(
        super::super::policy::METRIC_PROFILE_DOMAIN,
        &[metric.as_bytes()],
    )
    .map_err(|_| super::model::MetricRecordError::AdmissionRejected)?;
    let subject = bounded_observability_identity::Identity::derive(
        super::super::policy::LOG_SUBJECT_DOMAIN,
        &[b"kiln-fleet"],
    )
    .map_err(|_| super::model::MetricRecordError::AdmissionRejected)?;
    let operation = bounded_observability_identity::Identity::derive(
        super::super::policy::METRIC_OPERATION_DOMAIN,
        &[metric.as_bytes()],
    )
    .map_err(|_| super::model::MetricRecordError::AdmissionRejected)?;
    let inventory = bounded_observability_identity::Identity::derive(
        super::super::policy::METRIC_INVENTORY_DOMAIN,
        &[metric.as_bytes()],
    )
    .map_err(|_| super::model::MetricRecordError::AdmissionRejected)?;
    let window = bounded_observability_identity::Identity::derive(
        super::super::policy::METRIC_WINDOW_DOMAIN,
        &[b"process"],
    )
    .map_err(|_| super::model::MetricRecordError::AdmissionRejected)?;
    Ok(MetricIdentities {
        profile,
        subject,
        operation,
        inventory,
        window,
    })
}

pub(super) fn evaluate_metric_sample(
    metric: &str,
    value: bounded_observability_core::model::MetricValue,
    prepared: PreparedLabels,
    identities: MetricIdentities,
    policy: SeriesPolicy,
) -> Result<bounded_observability_core::admit::AdmissionOutcome, super::model::MetricRecordError> {
    let profile = bounded_observability_core::policy::Profile {
        schema_version: bounded_observability_core::policy::PROFILE_SCHEMA_VERSION,
        profile_identity: identities.profile,
        envelope_kind: bounded_observability_core::model::EnvelopeKind::Metric,
        field_rules: prepared.rules,
        limits: bounded_observability_core::policy::ProfileLimits {
            max_name_bytes: super::super::policy::MAX_METRIC_NAME_BYTES,
            max_fields: super::super::policy::MAX_LABELS_PER_METRIC,
            max_envelope_bytes: super::super::policy::MAX_METRIC_ENVELOPE_BYTES,
            max_active_series: policy.max_series_per_metric,
            max_inventory_entries: policy.max_series_per_metric,
        },
        sampling: bounded_observability_core::policy::SamplingRule::All,
        series_overflow: policy.series_overflow,
        observation_class:
            bounded_observability_core::policy::ObservationClass::BestEffortTelemetry,
    };
    let draft = bounded_observability_core::model::EnvelopeDraft {
        schema_version: bounded_observability_core::model::ENVELOPE_SCHEMA_VERSION,
        subject_identity: identities.subject,
        operation_identity: identities.operation,
        observed_tick: 0,
        body: bounded_observability_core::model::EnvelopeBody::Metric {
            name: metric.to_owned(),
            value,
        },
        fields: prepared.drafts,
    };
    let cardinality = bounded_observability_core::series::CardinalityObservation {
        inventory_identity: identities.inventory,
        window_identity: identities.window,
        active_series: policy.active_series,
    };
    bounded_observability_core::admit::evaluate(
        &profile,
        &draft,
        bounded_observability_core::admit::AdmissionContext {
            cardinality: Some(&cardinality),
            sampling_entropy: None,
        },
    )
    .map_err(map_metric_admission_error)
}

fn map_metric_admission_error(
    error: bounded_observability_core::admit::AdmissionError,
) -> super::model::MetricRecordError {
    match error {
        bounded_observability_core::admit::AdmissionError::InvalidBodyName => {
            super::model::MetricRecordError::InvalidMetricName
        }
        bounded_observability_core::admit::AdmissionError::TooManyFields
        | bounded_observability_core::admit::AdmissionError::Profile(
            bounded_observability_core::policy::ProfileError::TooManyFields,
        ) => super::model::MetricRecordError::TooManyLabels,
        bounded_observability_core::admit::AdmissionError::DuplicateField
        | bounded_observability_core::admit::AdmissionError::Profile(
            bounded_observability_core::policy::ProfileError::DuplicateField,
        ) => super::model::MetricRecordError::DuplicateLabel,
        bounded_observability_core::admit::AdmissionError::FieldOverBound => {
            super::model::MetricRecordError::LabelOverBound
        }
        bounded_observability_core::admit::AdmissionError::EnvelopeOverBound => {
            super::model::MetricRecordError::EnvelopeOverBound
        }
        bounded_observability_core::admit::AdmissionError::CardinalityDenied => {
            super::model::MetricRecordError::CardinalityDenied
        }
        bounded_observability_core::admit::AdmissionError::Profile(
            bounded_observability_core::policy::ProfileError::InvalidFieldName,
        ) => super::model::MetricRecordError::InvalidLabelName,
        _ => super::model::MetricRecordError::AdmissionRejected,
    }
}
