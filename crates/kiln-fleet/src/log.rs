//! Structured log: bounded, redaction-first JSON objects on stderr.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Write;

use bounded_observability_core::admit::{
    AdmissionContext, AdmissionError, AdmissionOutcome, evaluate,
};
use bounded_observability_core::model::{
    ENVELOPE_SCHEMA_VERSION, EnvelopeBody, EnvelopeDraft, EnvelopeKind, FieldDraft, FieldValue,
    LogLevel, SafeValue,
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

const LOG_PROFILE_DOMAIN: &str = "kiln.fleet.log.profile.v1";
const LOG_SUBJECT_DOMAIN: &str = "kiln.fleet.log.subject.v1";
const LOG_OPERATION_DOMAIN: &str = "kiln.fleet.log.operation.v1";
const LOG_INVENTORY_DOMAIN: &str = "kiln.fleet.log.inventory.v1";
const LOG_WINDOW_DOMAIN: &str = "kiln.fleet.log.window.v1";

const SECRET_KEY_FRAGMENTS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "api_key",
    "apikey",
    "private_key",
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
    "API_KEY=",
    "SECRET_KEY=",
    "PASSWORD=",
    "RAW_SECRET:",
    "Bearer ",
    "ghp_",
    "github_pat_",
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
        observation_class: ObservationClass::BestEffortTelemetry,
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

    Ok(AdmittedLog {
        fields: admitted_fields,
        redacted_count: envelope.redacted_field_count(),
        estimated_bytes: envelope.estimated_bytes(),
    })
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
    let mut line = Map::new();
    line.insert("ts_ms".into(), Value::from(now_ms()));
    match admit_log_fields(level, event, &fields) {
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
    let mut stderr = std::io::stderr().lock();
    let _ = writeln!(stderr, "{}", Value::Object(line));
}

pub fn info(name: &str, fields: Value) {
    event("info", name, fields);
}

pub fn warn(name: &str, fields: Value) {
    event("warn", name, fields);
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
}
