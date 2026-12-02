//! Admission error types, field preparation, identity derivation, and extraction.

/// Bounded, redaction-checked log fields ready for emission.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmittedLog {
    pub fields: serde_json::Map<String, serde_json::Value>,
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

impl std::fmt::Display for LogAdmissionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

pub(super) struct PreparedFields {
    pub(super) rules: Vec<bounded_observability_core::policy::FieldRule>,
    pub(super) drafts: Vec<bounded_observability_core::model::FieldDraft>,
    pub(super) preserved: Vec<(String, serde_json::Value)>,
}

pub(super) struct EnvelopeIdentities {
    pub(super) profile: bounded_observability_identity::Identity,
    pub(super) subject: bounded_observability_identity::Identity,
    pub(super) operation: bounded_observability_identity::Identity,
    pub(super) inventory: bounded_observability_identity::Identity,
    pub(super) window: bounded_observability_identity::Identity,
}

pub(super) fn parse_level(
    level: &str,
) -> Result<bounded_observability_core::model::LogLevel, LogAdmissionError> {
    match level {
        "info" => Ok(bounded_observability_core::model::LogLevel::Info),
        "warn" | "warning" => Ok(bounded_observability_core::model::LogLevel::Warning),
        "error" => Ok(bounded_observability_core::model::LogLevel::Error),
        _ => Err(LogAdmissionError::InvalidLevel),
    }
}

fn classify_number(
    number: &serde_json::Number,
) -> (
    bounded_observability_core::policy::FieldType,
    bounded_observability_core::model::FieldValue,
) {
    if let Some(unsigned) = number.as_u64() {
        (
            bounded_observability_core::policy::FieldType::Unsigned,
            bounded_observability_core::model::FieldValue::Unsigned(unsigned),
        )
    } else if let Some(signed) = number.as_i64() {
        (
            bounded_observability_core::policy::FieldType::Signed,
            bounded_observability_core::model::FieldValue::Signed(signed),
        )
    } else {
        (
            bounded_observability_core::policy::FieldType::Text,
            bounded_observability_core::model::FieldValue::Text(number.to_string()),
        )
    }
}

fn classify_json_value(
    key: &str,
    value: &serde_json::Value,
    is_sensitive: bool,
    preserved: &mut impl std::iter::Extend<(String, serde_json::Value)>,
) -> Result<
    (
        bounded_observability_core::policy::FieldType,
        bounded_observability_core::model::FieldValue,
    ),
    LogAdmissionError,
> {
    match value {
        serde_json::Value::String(text) => Ok((
            bounded_observability_core::policy::FieldType::Text,
            bounded_observability_core::model::FieldValue::Text(text.clone()),
        )),
        serde_json::Value::Bool(flag) => Ok((
            bounded_observability_core::policy::FieldType::Boolean,
            bounded_observability_core::model::FieldValue::Boolean(*flag),
        )),
        serde_json::Value::Number(number) => Ok(classify_number(number)),
        serde_json::Value::Null => {
            if !is_sensitive {
                preserved.extend([(key.to_owned(), serde_json::Value::Null)]);
            }
            Ok((
                bounded_observability_core::policy::FieldType::Text,
                bounded_observability_core::model::FieldValue::Text(String::new()),
            ))
        }
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            let encoded =
                serde_json::to_string(value).map_err(|_| LogAdmissionError::InvalidFieldsShape)?;
            if !is_sensitive {
                preserved.extend([(key.to_owned(), value.clone())]);
            }
            Ok((
                bounded_observability_core::policy::FieldType::Text,
                bounded_observability_core::model::FieldValue::Text(encoded),
            ))
        }
    }
}

pub(super) fn prepare_fields(
    fields_map: &serde_json::Map<String, serde_json::Value>,
) -> Result<PreparedFields, LogAdmissionError> {
    let field_count =
        u32::try_from(fields_map.len()).map_err(|_| LogAdmissionError::TooManyFields)?;
    if field_count > super::super::policy::MAX_LOG_FIELDS {
        return Err(LogAdmissionError::TooManyFields);
    }

    let mut rules = Vec::with_capacity(fields_map.len());
    let mut drafts = Vec::with_capacity(fields_map.len());
    let mut preserved = Vec::with_capacity(fields_map.len());

    for (key, value) in fields_map {
        let is_sensitive = super::super::sanitize::is_sensitive_key(key)
            || super::super::sanitize::value_has_secret(value);
        let (value_type, field_value) =
            classify_json_value(key, value, is_sensitive, &mut preserved)?;
        let (sensitivity, projection) = if is_sensitive {
            (
                bounded_observability_core::policy::Sensitivity::Secret,
                bounded_observability_core::policy::Projection::Remove,
            )
        } else {
            (
                bounded_observability_core::policy::Sensitivity::Public,
                bounded_observability_core::policy::Projection::Keep,
            )
        };
        rules.push(bounded_observability_core::policy::FieldRule {
            name: key.clone(),
            value_type,
            sensitivity,
            projection,
            max_bytes: super::super::policy::MAX_LOG_FIELD_VALUE_BYTES,
            cardinality_role: bounded_observability_core::policy::CardinalityRole::Metadata,
        });
        drafts.push(bounded_observability_core::model::FieldDraft {
            name: key.clone(),
            value: field_value,
        });
    }

    Ok(PreparedFields {
        rules,
        drafts,
        preserved,
    })
}

pub(super) fn derive_identities(event: &str) -> Result<EnvelopeIdentities, LogAdmissionError> {
    let profile = bounded_observability_identity::Identity::derive(
        super::super::policy::LOG_PROFILE_DOMAIN,
        &[event.as_bytes()],
    )
    .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let subject = bounded_observability_identity::Identity::derive(
        super::super::policy::LOG_SUBJECT_DOMAIN,
        &[b"kiln-fleet"],
    )
    .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let operation = bounded_observability_identity::Identity::derive(
        super::super::policy::LOG_OPERATION_DOMAIN,
        &[event.as_bytes()],
    )
    .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let inventory = bounded_observability_identity::Identity::derive(
        super::super::policy::LOG_INVENTORY_DOMAIN,
        &[b"empty"],
    )
    .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    let window = bounded_observability_identity::Identity::derive(
        super::super::policy::LOG_WINDOW_DOMAIN,
        &[b"stderr"],
    )
    .map_err(|_| LogAdmissionError::AdmissionRejected)?;
    Ok(EnvelopeIdentities {
        profile,
        subject,
        operation,
        inventory,
        window,
    })
}

pub(super) fn map_admission_error(
    error: bounded_observability_core::admit::AdmissionError,
) -> LogAdmissionError {
    match error {
        bounded_observability_core::admit::AdmissionError::InvalidBodyName => {
            LogAdmissionError::InvalidEventName
        }
        bounded_observability_core::admit::AdmissionError::TooManyFields
        | bounded_observability_core::admit::AdmissionError::Profile(
            bounded_observability_core::policy::ProfileError::TooManyFields,
        ) => LogAdmissionError::TooManyFields,
        bounded_observability_core::admit::AdmissionError::FieldOverBound => {
            LogAdmissionError::FieldOverBound
        }
        bounded_observability_core::admit::AdmissionError::EnvelopeOverBound => {
            LogAdmissionError::EnvelopeOverBound
        }
        bounded_observability_core::admit::AdmissionError::ForbiddenField => {
            LogAdmissionError::ForbiddenField
        }
        bounded_observability_core::admit::AdmissionError::Profile(
            bounded_observability_core::policy::ProfileError::InvalidFieldName,
        ) => LogAdmissionError::InvalidFieldsShape,
        _ => LogAdmissionError::AdmissionRejected,
    }
}
