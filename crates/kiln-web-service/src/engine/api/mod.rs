mod dash;
mod http;
pub(crate) mod rep;
mod sum;
pub(crate) mod synd;

pub(crate) fn decoded(value: &str) -> Result<String, ()> {
    kiln_review_service::support::decoded(value)
}

pub(crate) fn error(status: u16, code: &str) -> Result<crate::engine::ApiResponse, String> {
    kiln_review_service::support::error(status, code)
}

pub(crate) fn json_response(
    status: u16,
    value: impl serde::Serialize,
) -> Result<crate::engine::ApiResponse, String> {
    kiln_review_service::support::json_response(status, value)
}

pub(crate) fn blake3_json_hex(
    value: &impl serde::Serialize,
    error: &str,
) -> Result<String, String> {
    let bytes = serde_json::to_vec(value).map_err(|_| error.to_owned())?;
    Ok(blake3::hash(&bytes).to_hex().to_string())
}

#[cfg(test)]
pub(crate) fn cache_control_header(resp: &crate::engine::ApiResponse) -> Option<&str> {
    resp.headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("cache-control"))
        .map(|(_, value)| value.as_str())
}

#[cfg(test)]
pub(crate) fn test_ci_check(name: &str, outcome: &str) -> kiln_review_core::change_review::CiCheck {
    kiln_review_core::change_review::CiCheck {
        name: name.to_owned(),
        kind: "test".to_owned(),
        outcome: outcome.to_owned(),
        artifact_digest: None,
    }
}

impl crate::engine::Engine {
    pub(crate) fn run_json(
        &self,
        id: &str,
        build: impl FnOnce(&crate::engine::model::RunRecord) -> serde_json::Value,
    ) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        json_response(200, build(run))
    }
}

pub(crate) fn query(target: &str) -> Result<(&str, std::collections::BTreeMap<&str, &str>), ()> {
    kiln_review_service::support::query(target)
}

pub(crate) fn deserialize_execution<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<kiln_types::ExternalRef, D::Error> {
    http::wire::deserialize_execution(deserializer)
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SnapshotCursor {
    pub(super) version: u8,
    pub(super) snapshot: u64,
    pub(super) ordinal: u64,
    pub(super) id: String,
    pub(super) query: String,
    pub(super) order: String,
}

const ALL_OUTCOMES: [kiln_ci_core::domain::Outcome; 8] = [
    kiln_ci_core::domain::Outcome::Pending,
    kiln_ci_core::domain::Outcome::Success,
    kiln_ci_core::domain::Outcome::DomainFailure,
    kiln_ci_core::domain::Outcome::Denied,
    kiln_ci_core::domain::Outcome::Cancelled,
    kiln_ci_core::domain::Outcome::TimedOut,
    kiln_ci_core::domain::Outcome::ProviderError,
    kiln_ci_core::domain::Outcome::Unknown,
];

pub(super) const fn outcome_names(
    outcome: kiln_ci_core::domain::Outcome,
) -> (&'static str, &'static str) {
    match outcome {
        kiln_ci_core::domain::Outcome::Pending => ("pending", "Pending"),
        kiln_ci_core::domain::Outcome::Success => ("success", "Success"),
        kiln_ci_core::domain::Outcome::DomainFailure => ("domain_failure", "Domain failure"),
        kiln_ci_core::domain::Outcome::Denied => ("denied", "Denied"),
        kiln_ci_core::domain::Outcome::Cancelled => ("cancelled", "Cancelled"),
        kiln_ci_core::domain::Outcome::TimedOut => ("timed_out", "Timed out"),
        kiln_ci_core::domain::Outcome::ProviderError => ("provider_error", "Provider error"),
        kiln_ci_core::domain::Outcome::Unknown => ("unknown", "Unknown"),
    }
}

pub(super) const fn outcome_name(outcome: kiln_ci_core::domain::Outcome) -> &'static str {
    outcome_names(outcome).0
}

pub(super) const fn outcome_label(outcome: kiln_ci_core::domain::Outcome) -> &'static str {
    outcome_names(outcome).1
}

pub(super) fn normalize_outcome_filter(raw: &str) -> Option<&'static str> {
    let normalized = match raw {
        "DomainFailure" => return Some("domain_failure"),
        "TimedOut" => return Some("timed_out"),
        "ProviderError" => return Some("provider_error"),
        _ => raw.to_ascii_lowercase(),
    };
    ALL_OUTCOMES
        .into_iter()
        .map(outcome_name)
        .find(|name| *name == normalized)
}

pub(super) fn decode_non_cursor_params<'a>(
    params: &std::collections::BTreeMap<&'a str, &str>,
    max_len: usize,
) -> Result<std::collections::BTreeMap<&'a str, String>, ()> {
    params
        .iter()
        .filter(|(key, _)| **key != "cursor")
        .map(|(key, value)| match decoded(value) {
            Ok(v) if v.len() <= max_len && !v.bytes().any(|b| b.is_ascii_control()) => {
                Ok((*key, v))
            }
            Ok(_) | Err(()) => Err(()),
        })
        .collect()
}

pub(super) fn decode_base64_cursor<T: serde::de::DeserializeOwned>(raw: &str) -> Option<T> {
    let decoded_bytes =
        base64::Engine::decode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, raw)
            .ok()
            .filter(|v| v.len() <= 4096)?;
    serde_json::from_slice(&decoded_bytes).ok()
}

pub(super) fn encode_base64_cursor<T: serde::Serialize>(
    cursor: &T,
    err_message: &str,
) -> Result<String, String> {
    let encoded = serde_json::to_vec(cursor).map_err(|_| err_message.to_owned())?;
    Ok(base64::Engine::encode(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD,
        encoded,
    ))
}

pub(super) fn decode_snapshot_cursor(
    raw: &str,
    fingerprint: &str,
    order: &str,
    valid_anchor: impl Fn(&SnapshotCursor) -> bool,
) -> Option<SnapshotCursor> {
    let cursor: SnapshotCursor = decode_base64_cursor(raw)?;
    if cursor.version != 1
        || cursor.query != fingerprint
        || cursor.order != order
        || cursor.ordinal > cursor.snapshot
        || !valid_anchor(&cursor)
    {
        return None;
    }
    Some(cursor)
}

pub(super) fn encode_snapshot_cursor(
    last: Option<&&crate::engine::model::RunRecord>,
    fingerprint: &str,
    order: &str,
    snapshot: u64,
    err_message: &str,
) -> Result<Option<String>, String> {
    let Some(run) = last else {
        return Ok(None);
    };
    encode_base64_cursor(
        &SnapshotCursor {
            version: 1,
            snapshot,
            ordinal: run.ordinal,
            id: run.id.clone(),
            query: fingerprint.to_owned(),
            order: order.to_owned(),
        },
        err_message,
    )
    .map(Some)
}
