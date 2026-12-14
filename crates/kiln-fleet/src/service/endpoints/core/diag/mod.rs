//! Shared request parsing, identity decoding, ETag hashing, and response mappers.

pub(in crate::gateway) mod html;
pub(in crate::gateway) mod mappers;

use serde::de::DeserializeOwned;

pub(in crate::gateway) fn parse_bool_query(
    key: &str,
    value: &str,
) -> Result<bool, crate::gateway::core::ReplyErr> {
    match value {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            format!("{key} must be true or false"),
        )),
    }
}

pub(in crate::gateway) fn decode_query_repo(
    raw: &str,
) -> Result<String, crate::gateway::core::ReplyErr> {
    let decoded = raw.replace("%2F", "/").replace("%2f", "/");
    if decoded.contains('%') {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_query",
            "repository query parameter contains unsupported percent encoding",
        ));
    }
    crate::projects::validate_repo_name(&decoded)
        .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))
}

pub(in crate::gateway) fn short_hex(hex: &str) -> &str {
    hex.get(..16).unwrap_or(hex)
}

pub(in crate::gateway) fn compute_json_etag(
    prefix: &str,
    rv: u64,
    payload: &serde_json::Value,
) -> String {
    let encoded = serde_json::to_vec(payload).unwrap_or_default();
    let digest = blake3::hash(&encoded).to_hex().to_string();
    format!("\"{prefix}-{rv}-{}\"", short_hex(&digest))
}

pub(in crate::gateway) fn parse_body<T: DeserializeOwned>(
    body: &[u8],
) -> Result<T, crate::gateway::core::ReplyErr> {
    serde_json::from_slice(body).map_err(|error| {
        crate::gateway::core::err_reply(
            400,
            "fleet_body",
            format!("request body is invalid: {error}"),
        )
    })
}

pub(in crate::gateway) fn path_identity(
    id: &str,
) -> Result<kiln_types::ContentId, crate::gateway::core::ReplyErr> {
    kiln_types::ContentId::from_blake3_hex(id).map_err(|_| {
        crate::gateway::core::err_reply(
            400,
            "fleet_identity",
            "path identity is not a BLAKE3 hex id",
        )
    })
}

/// One store refusal as a response.
#[must_use]
pub fn store_error(error: &str) -> crate::http::Response {
    let class = crate::store::classify(error);
    let code = crate::store::error_code(error).unwrap_or("fleet_store");
    crate::http::Response::error(class.status(), code, error)
}

pub(in crate::gateway) const fn session_state_label(
    state: &kiln_fleet_core::SessionState,
) -> &'static str {
    match state {
        kiln_fleet_core::SessionState::Placing => "placing",
        kiln_fleet_core::SessionState::Starting => "starting",
        kiln_fleet_core::SessionState::Prompted => "prompted",
        kiln_fleet_core::SessionState::Working => "working",
        kiln_fleet_core::SessionState::Blocked { .. } => "blocked",
        kiln_fleet_core::SessionState::Ready { .. } => "ready",
        kiln_fleet_core::SessionState::HandoffReceived { .. } => "handoff_received",
        kiln_fleet_core::SessionState::Captured => "captured",
        kiln_fleet_core::SessionState::Failed { .. } => "failed",
        kiln_fleet_core::SessionState::Cancelled { .. } => "cancelled",
    }
}

pub(in crate::gateway) fn redact_token_record(
    record: &kiln_fleet_core::tokens::ApiTokenRecord,
) -> serde_json::Value {
    serde_json::json!({
        "token_id": record.token_id,
        "label": record.label,
        "owner": record.owner,
        "role": record.role,
        "allowed_repos": record.allowed_repos,
        "created_ms": record.created_ms,
        "expires_ms": record.expires_ms,
        "revoked_at_ms": record.revoked_at_ms,
    })
}

pub(in crate::gateway) fn claim_response(
    outcome: kiln_fleet_core::ClaimOutcome,
) -> crate::http::Response {
    match outcome {
        kiln_fleet_core::ClaimOutcome::Renewed(claim) => crate::http::Response::new(
            200,
            serde_json::json!({ "outcome": "renewed", "claim": claim }),
        ),
        kiln_fleet_core::ClaimOutcome::Released(claim) => crate::http::Response::new(
            200,
            serde_json::json!({ "outcome": "released", "claim": claim }),
        ),
        kiln_fleet_core::ClaimOutcome::Widened(claim) => crate::http::Response::new(
            200,
            serde_json::json!({ "outcome": "widened", "claim": claim }),
        ),
        kiln_fleet_core::ClaimOutcome::Narrowed(claim) => crate::http::Response::new(
            200,
            serde_json::json!({ "outcome": "narrowed", "claim": claim }),
        ),
        kiln_fleet_core::ClaimOutcome::Touched(claim) => crate::http::Response::new(
            200,
            serde_json::json!({ "outcome": "touched", "claim": claim }),
        ),
        kiln_fleet_core::ClaimOutcome::Conflict(conflict) => crate::http::Response::new(
            409,
            serde_json::json!({
                "outcome": "conflict",
                "code": "fleet_claim_conflict",
                "error": "the scope overlaps an existing claim",
                "conflict": conflict
            }),
        ),
        other => crate::http::Response::new(200, serde_json::json!({ "outcome": other })),
    }
}
