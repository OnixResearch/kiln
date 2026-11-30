//! Safe field projection and canonical envelope identities.

const PAYLOAD_IDENTITY_DOMAIN: &str = "bounded-observability.payload-metadata.v1";
const FIELD_IDENTITY_DOMAIN: &str = "bounded-observability.safe-field.v1";
const FIELD_SET_IDENTITY_DOMAIN: &str = "bounded-observability.safe-field-set.v1";
const BODY_IDENTITY_DOMAIN: &str = "bounded-observability.body.v1";
const ENVELOPE_IDENTITY_DOMAIN: &str = "bounded-observability.envelope.v1";
const SERIES_IDENTITY_DOMAIN: &str = "bounded-observability.series.v1";
const SERIES_FIXED_PART_COUNT: usize = 2;

pub(crate) struct ProjectedEnvelope {
    pub(crate) envelope_identity: bounded_observability_identity::Identity,
    pub(crate) candidate_series_identity: bounded_observability_identity::Identity,
    pub(crate) safe_fields: alloc::vec::Vec<crate::model::SafeField>,
    pub(crate) safe_bytes: u64,
    pub(crate) redacted_field_count: u32,
    pub(crate) source_field_count: u32,
}

pub(crate) fn project_fields(
    profile: &crate::policy::Profile,
    draft: &crate::model::EnvelopeDraft,
) -> Result<ProjectedEnvelope, crate::admit::AdmissionError> {
    debug_assert!(profile.validate().is_ok());
    debug_assert_eq!(draft.body.kind(), profile.envelope_kind);
    let mut safe_fields = alloc::vec::Vec::with_capacity(draft.fields.len());
    let mut redacted_field_count = 0_u32;
    for field in &draft.fields {
        let rule = profile
            .field_rule(field.name.as_str())
            .ok_or(crate::admit::AdmissionError::UnknownField)?;
        validate_field_value(rule, &field.value)?;
        match project_field(rule, field)? {
            Some(safe_field) => safe_fields.push(safe_field),
            None => {
                redacted_field_count = redacted_field_count
                    .checked_add(1)
                    .ok_or(crate::admit::AdmissionError::ArithmeticOverflow)?;
            }
        }
        if rule.projection == crate::policy::Projection::LengthAndIdentity {
            redacted_field_count = redacted_field_count
                .checked_add(1)
                .ok_or(crate::admit::AdmissionError::ArithmeticOverflow)?;
        }
    }
    safe_fields.sort_by(|left, right| left.name().cmp(right.name()));
    let safe_bytes = safe_envelope_bytes(draft.body.name(), safe_fields.as_slice())?;
    if safe_bytes > profile.limits.max_envelope_bytes {
        return Err(crate::admit::AdmissionError::EnvelopeOverBound);
    }
    let field_set_identity = field_set_identity(safe_fields.as_slice())?;
    let body_identity = body_identity(&draft.body)?;
    let envelope_identity = envelope_identity(
        profile,
        draft,
        body_identity,
        field_set_identity,
        redacted_field_count,
    )?;
    let candidate_series_identity = series_identity(profile, draft, safe_fields.as_slice())?;
    let source_field_count = u32::try_from(draft.fields.len())
        .map_err(|_| crate::admit::AdmissionError::TooManyFields)?;
    Ok(ProjectedEnvelope {
        envelope_identity,
        candidate_series_identity,
        safe_fields,
        safe_bytes,
        redacted_field_count,
        source_field_count,
    })
}

fn validate_field_value(
    rule: &crate::policy::FieldRule,
    value: &crate::model::FieldValue,
) -> Result<(), crate::admit::AdmissionError> {
    if field_type(value) != rule.value_type {
        return Err(crate::admit::AdmissionError::WrongFieldType);
    }
    let source_bytes = field_value_bytes(value);
    let byte_count = u32::try_from(source_bytes.len())
        .map_err(|_| crate::admit::AdmissionError::FieldOverBound)?;
    if byte_count > rule.max_bytes {
        Err(crate::admit::AdmissionError::FieldOverBound)
    } else {
        Ok(())
    }
}

const fn field_type(value: &crate::model::FieldValue) -> crate::policy::FieldType {
    match value {
        crate::model::FieldValue::Text(_) => crate::policy::FieldType::Text,
        crate::model::FieldValue::Signed(_) => crate::policy::FieldType::Signed,
        crate::model::FieldValue::Unsigned(_) => crate::policy::FieldType::Unsigned,
        crate::model::FieldValue::Boolean(_) => crate::policy::FieldType::Boolean,
    }
}

fn project_field(
    rule: &crate::policy::FieldRule,
    field: &crate::model::FieldDraft,
) -> Result<Option<crate::model::SafeField>, crate::admit::AdmissionError> {
    match (rule.sensitivity, rule.projection) {
        (
            crate::policy::Sensitivity::Public | crate::policy::Sensitivity::Identifier,
            crate::policy::Projection::Keep,
        ) => Ok(Some(crate::model::SafeField::admitted(
            field.name.clone(),
            kept_value(&field.value),
            rule.cardinality_role,
        ))),
        (
            crate::policy::Sensitivity::Secret | crate::policy::Sensitivity::Payload,
            crate::policy::Projection::Remove,
        ) => Ok(None),
        (crate::policy::Sensitivity::Payload, crate::policy::Projection::LengthAndIdentity) => {
            let source = field_value_bytes(&field.value);
            let original_bytes = u64::try_from(source.len())
                .map_err(|_| crate::admit::AdmissionError::FieldOverBound)?;
            let content_identity = bounded_observability_identity::Identity::derive(
                PAYLOAD_IDENTITY_DOMAIN,
                &[source.as_slice()],
            )?;
            Ok(Some(crate::model::SafeField::admitted(
                field.name.clone(),
                crate::model::SafeValue::PayloadMetadata {
                    original_bytes,
                    content_identity,
                },
                rule.cardinality_role,
            )))
        }
        (
            crate::policy::Sensitivity::Public
            | crate::policy::Sensitivity::Identifier
            | crate::policy::Sensitivity::Secret
            | crate::policy::Sensitivity::Payload
            | crate::policy::Sensitivity::Forbidden,
            crate::policy::Projection::Keep
            | crate::policy::Projection::Remove
            | crate::policy::Projection::LengthAndIdentity
            | crate::policy::Projection::Deny,
        ) => Err(crate::admit::AdmissionError::ForbiddenField),
    }
}

pub(crate) fn kept_value(value: &crate::model::FieldValue) -> crate::model::SafeValue {
    match value {
        crate::model::FieldValue::Text(text) => crate::model::SafeValue::Text(text.clone()),
        crate::model::FieldValue::Signed(number) => crate::model::SafeValue::Signed(*number),
        crate::model::FieldValue::Unsigned(number) => crate::model::SafeValue::Unsigned(*number),
        crate::model::FieldValue::Boolean(flag) => crate::model::SafeValue::Boolean(*flag),
    }
}

pub(crate) fn field_value_bytes(value: &crate::model::FieldValue) -> alloc::vec::Vec<u8> {
    match value {
        crate::model::FieldValue::Text(text) => text.as_bytes().to_vec(),
        crate::model::FieldValue::Signed(number) => number.to_le_bytes().to_vec(),
        crate::model::FieldValue::Unsigned(number) => number.to_le_bytes().to_vec(),
        crate::model::FieldValue::Boolean(flag) => alloc::vec![u8::from(*flag)],
    }
}

pub(crate) fn safe_value_bytes(value: &crate::model::SafeValue) -> alloc::vec::Vec<u8> {
    match value {
        crate::model::SafeValue::Text(text) => text.as_bytes().to_vec(),
        crate::model::SafeValue::Signed(number) => number.to_le_bytes().to_vec(),
        crate::model::SafeValue::Unsigned(number) => number.to_le_bytes().to_vec(),
        crate::model::SafeValue::Boolean(flag) => alloc::vec![u8::from(*flag)],
        crate::model::SafeValue::PayloadMetadata {
            original_bytes,
            content_identity,
        } => {
            let mut bytes = original_bytes.to_le_bytes().to_vec();
            bytes.extend_from_slice(content_identity.as_bytes());
            bytes
        }
    }
}

fn safe_envelope_bytes(
    body_name: &str,
    fields: &[crate::model::SafeField],
) -> Result<u64, crate::admit::AdmissionError> {
    let mut total = u64::try_from(body_name.len())
        .map_err(|_| crate::admit::AdmissionError::ArithmeticOverflow)?;
    for field in fields {
        let name_bytes = u64::try_from(field.name().len())
            .map_err(|_| crate::admit::AdmissionError::ArithmeticOverflow)?;
        let value_bytes = u64::try_from(safe_value_bytes(field.value()).len())
            .map_err(|_| crate::admit::AdmissionError::ArithmeticOverflow)?;
        total = total
            .checked_add(name_bytes)
            .and_then(|value| value.checked_add(value_bytes))
            .ok_or(crate::admit::AdmissionError::ArithmeticOverflow)?;
    }
    Ok(total)
}

fn field_set_identity(
    fields: &[crate::model::SafeField],
) -> Result<bounded_observability_identity::Identity, crate::admit::AdmissionError> {
    let identities = fields
        .iter()
        .map(field_identity)
        .collect::<Result<alloc::vec::Vec<_>, _>>()?;
    let parts = identities
        .iter()
        .map(|identity| identity.as_bytes().as_slice())
        .collect::<alloc::vec::Vec<_>>();
    Ok(bounded_observability_identity::Identity::derive(
        FIELD_SET_IDENTITY_DOMAIN,
        parts.as_slice(),
    )?)
}

fn field_identity(
    field: &crate::model::SafeField,
) -> Result<bounded_observability_identity::Identity, crate::admit::AdmissionError> {
    let value = safe_value_bytes(field.value());
    Ok(bounded_observability_identity::Identity::derive(
        FIELD_IDENTITY_DOMAIN,
        &[field.name().as_bytes(), value.as_slice()],
    )?)
}

fn body_identity(
    body: &crate::model::EnvelopeBody,
) -> Result<bounded_observability_identity::Identity, crate::admit::AdmissionError> {
    let detail = body_detail_bytes(body);
    Ok(bounded_observability_identity::Identity::derive(
        BODY_IDENTITY_DOMAIN,
        &[
            body.kind().as_str().as_bytes(),
            body.name().as_bytes(),
            detail.as_slice(),
        ],
    )?)
}

pub(crate) fn body_detail_bytes(body: &crate::model::EnvelopeBody) -> alloc::vec::Vec<u8> {
    match body {
        crate::model::EnvelopeBody::Metric { value, .. } => match value {
            crate::model::MetricValue::Counter(number) => number.to_le_bytes().to_vec(),
            crate::model::MetricValue::Gauge(number) => number.to_le_bytes().to_vec(),
        },
        crate::model::EnvelopeBody::Event { .. } => b"event".to_vec(),
        crate::model::EnvelopeBody::Log { level, .. } => match level {
            crate::model::LogLevel::Info => b"info".to_vec(),
            crate::model::LogLevel::Warning => b"warning".to_vec(),
            crate::model::LogLevel::Error => b"error".to_vec(),
        },
        crate::model::EnvelopeBody::Span { phase, .. } => match phase {
            crate::model::SpanPhase::Start => b"start".to_vec(),
            crate::model::SpanPhase::Complete => b"complete".to_vec(),
            crate::model::SpanPhase::Failed => b"failed".to_vec(),
        },
    }
}

fn envelope_identity(
    profile: &crate::policy::Profile,
    draft: &crate::model::EnvelopeDraft,
    body_identity: bounded_observability_identity::Identity,
    field_set_identity: bounded_observability_identity::Identity,
    redacted_field_count: u32,
) -> Result<bounded_observability_identity::Identity, crate::admit::AdmissionError> {
    let observed_tick = draft.observed_tick.to_le_bytes();
    let redacted_count = redacted_field_count.to_le_bytes();
    Ok(bounded_observability_identity::Identity::derive(
        ENVELOPE_IDENTITY_DOMAIN,
        &[
            profile.profile_identity.as_bytes(),
            draft.subject_identity.as_bytes(),
            draft.operation_identity.as_bytes(),
            &observed_tick,
            body_identity.as_bytes(),
            field_set_identity.as_bytes(),
            &redacted_count,
        ],
    )?)
}

fn series_identity(
    profile: &crate::policy::Profile,
    draft: &crate::model::EnvelopeDraft,
    safe_fields: &[crate::model::SafeField],
) -> Result<bounded_observability_identity::Identity, crate::admit::AdmissionError> {
    let identities = safe_fields
        .iter()
        .filter(|field| field.cardinality_role() == crate::policy::CardinalityRole::Series)
        .map(field_identity)
        .collect::<Result<alloc::vec::Vec<_>, _>>()?;
    let part_slots = identities
        .len()
        .checked_add(SERIES_FIXED_PART_COUNT)
        .ok_or(crate::admit::AdmissionError::ArithmeticOverflow)?;
    debug_assert!(identities.len() <= safe_fields.len());
    debug_assert!(part_slots >= SERIES_FIXED_PART_COUNT);
    let mut parts = alloc::vec::Vec::with_capacity(part_slots);
    parts.push(profile.profile_identity.as_bytes().as_ref());
    parts.push(draft.body.name().as_bytes());
    for identity in &identities {
        parts.push(identity.as_bytes().as_ref());
    }
    Ok(bounded_observability_identity::Identity::derive(
        SERIES_IDENTITY_DOMAIN,
        parts.as_slice(),
    )?)
}
