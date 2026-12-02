//! Envelope evaluation, JSONL formatting, wall-clock timestamps, and stderr output.

use std::io::Write as _;

fn extract_admitted_fields(
    envelope: &bounded_observability_core::model::SafeEnvelope,
    prepared: &mut super::check::PreparedFields,
) -> serde_json::Map<String, serde_json::Value> {
    let mut admitted_fields = serde_json::Map::with_capacity(envelope.fields().len());
    for field in envelope.fields() {
        let json_value = if let Some(pos) = prepared
            .preserved
            .iter()
            .position(|(k, _)| k == field.name())
        {
            prepared.preserved.swap_remove(pos).1
        } else {
            match field.value() {
                bounded_observability_core::model::SafeValue::Text(text) => {
                    serde_json::Value::String(text.clone())
                }
                bounded_observability_core::model::SafeValue::Signed(number) => {
                    serde_json::Value::from(*number)
                }
                bounded_observability_core::model::SafeValue::Unsigned(number) => {
                    serde_json::Value::from(*number)
                }
                bounded_observability_core::model::SafeValue::Boolean(flag) => {
                    serde_json::Value::from(*flag)
                }
                bounded_observability_core::model::SafeValue::PayloadMetadata {
                    original_bytes,
                    content_identity,
                } => serde_json::json!({
                    "redacted": true,
                    "original_bytes": original_bytes,
                    "content_identity": content_identity.to_hex(),
                }),
            }
        };
        admitted_fields.insert(field.name().to_owned(), json_value);
    }
    admitted_fields
}

fn evaluate_envelope(
    parsed_level: bounded_observability_core::model::LogLevel,
    event: &str,
    prepared: &mut super::check::PreparedFields,
    identities: super::check::EnvelopeIdentities,
    observation_class: bounded_observability_core::policy::ObservationClass,
) -> Result<bounded_observability_core::model::SafeEnvelope, super::check::LogAdmissionError> {
    let profile = bounded_observability_core::policy::Profile {
        schema_version: bounded_observability_core::policy::PROFILE_SCHEMA_VERSION,
        profile_identity: identities.profile,
        envelope_kind: bounded_observability_core::model::EnvelopeKind::Log,
        field_rules: std::mem::take(&mut prepared.rules),
        limits: bounded_observability_core::policy::ProfileLimits {
            max_name_bytes: super::super::policy::MAX_LOG_NAME_BYTES,
            max_fields: super::super::policy::MAX_LOG_FIELDS,
            max_envelope_bytes: super::super::policy::MAX_LOG_ENVELOPE_BYTES,
            max_active_series: 1,
            max_inventory_entries: 1,
        },
        sampling: bounded_observability_core::policy::SamplingRule::All,
        series_overflow: bounded_observability_core::policy::SeriesOverflow::Coalesce,
        observation_class,
    };
    let draft = bounded_observability_core::model::EnvelopeDraft {
        schema_version: bounded_observability_core::model::ENVELOPE_SCHEMA_VERSION,
        subject_identity: identities.subject,
        operation_identity: identities.operation,
        observed_tick: 0,
        body: bounded_observability_core::model::EnvelopeBody::Log {
            name: event.to_owned(),
            level: parsed_level,
        },
        fields: std::mem::take(&mut prepared.drafts),
    };
    let cardinality = bounded_observability_core::series::CardinalityObservation {
        inventory_identity: identities.inventory,
        window_identity: identities.window,
        active_series: Vec::new(),
    };

    let outcome = bounded_observability_core::admit::evaluate(
        &profile,
        &draft,
        bounded_observability_core::admit::AdmissionContext {
            cardinality: Some(&cardinality),
            sampling_entropy: None,
        },
    )
    .map_err(super::check::map_admission_error)?;

    match outcome {
        bounded_observability_core::admit::AdmissionOutcome::Admitted { envelope, .. }
        | bounded_observability_core::admit::AdmissionOutcome::Coalesced { envelope, .. } => {
            Ok(envelope)
        }
        bounded_observability_core::admit::AdmissionOutcome::SampledOut { .. } => {
            Err(super::check::LogAdmissionError::AdmissionRejected)
        }
    }
}

pub(in crate::service::observe::journal) fn admit_envelope(
    level: &str,
    event: &str,
    fields: &serde_json::Value,
    observation_class: bounded_observability_core::policy::ObservationClass,
) -> Result<
    (
        bounded_observability_core::model::SafeEnvelope,
        super::check::AdmittedLog,
    ),
    super::check::LogAdmissionError,
> {
    let parsed_level = super::check::parse_level(level)?;
    let empty_map = serde_json::Map::new();
    let fields_map = match fields {
        serde_json::Value::Object(map) => map,
        serde_json::Value::Null => &empty_map,
        _ => return Err(super::check::LogAdmissionError::InvalidFieldsShape),
    };
    let mut prepared = super::check::prepare_fields(fields_map)?;
    let identities = super::check::derive_identities(event)?;
    let envelope = evaluate_envelope(
        parsed_level,
        event,
        &mut prepared,
        identities,
        observation_class,
    )?;
    let admitted_fields = extract_admitted_fields(&envelope, &mut prepared);
    let admitted = super::check::AdmittedLog {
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
/// Returns [`super::check::LogAdmissionError`] (failing closed without panicking) when
/// level, event name, field shape, field count, field length, or total
/// envelope size violates configured bounds.
pub fn admit_log_fields(
    level: &str,
    event: &str,
    fields: &serde_json::Value,
) -> Result<super::check::AdmittedLog, super::check::LogAdmissionError> {
    admit_envelope(
        level,
        event,
        fields,
        bounded_observability_core::policy::ObservationClass::BestEffortTelemetry,
    )
    .map(|(_, admitted)| admitted)
}

/// Purely format one JSONL log line after bounded admission and secret redaction.
#[must_use]
pub fn format_log_line(level: &str, event: &str, fields: &serde_json::Value, ts_ms: u64) -> String {
    let mut line = serde_json::Map::new();
    line.insert("ts_ms".into(), serde_json::Value::from(ts_ms));
    match admit_log_fields(level, event, fields) {
        Ok(admitted) => {
            line.insert("level".into(), serde_json::Value::from(level));
            line.insert("event".into(), serde_json::Value::from(event));
            if admitted.redacted_count > 0 && !admitted.fields.contains_key("redacted_fields") {
                line.insert(
                    "redacted_fields".into(),
                    serde_json::Value::from(admitted.redacted_count),
                );
            }
            line.extend(admitted.fields);
        }
        Err(error) => {
            line.insert("level".into(), serde_json::Value::from("warn"));
            line.insert("event".into(), serde_json::Value::from("log.rejected"));
            line.insert("reason".into(), serde_json::Value::from(error.as_str()));
        }
    }
    serde_json::Value::Object(line).to_string()
}

/// Wall-clock milliseconds since the Unix epoch; zero if the clock is before it.
#[must_use]
pub fn now_ms() -> u64 {
    crate::runtime::now_epoch_ms()
}

/// Write `{"ts_ms", "level", "event", ...fields}` as one line after bounded
/// admission and redaction.
pub fn event(level: &str, event: &str, fields: serde_json::Value) {
    let rendered = format_log_line(level, event, &fields, now_ms());
    let mut stderr = std::io::stderr().lock();
    if writeln!(stderr, "{rendered}").is_err() {
        // Best-effort stderr logging cannot recover from a closed pipe.
    }
}

pub fn info(name: &str, fields: serde_json::Value) {
    event("info", name, fields);
}

pub fn warn(name: &str, fields: serde_json::Value) {
    event("warn", name, fields);
}
