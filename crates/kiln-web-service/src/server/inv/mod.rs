//! Authenticated read-only projections and operator recovery actions over
//! explicitly supplied inventory and implementation observations.

mod blueprint;
mod ops;
mod quota;
mod rollout;
#[cfg(test)]
pub(crate) mod tests;
mod triage;

pub(super) const MAXIMUM_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
pub(super) const CONTENT_ID_HEX_BYTES: usize = blake3::OUT_LEN * 2;
pub(super) const MAX_CAMPAIGN_ROW_BYTES: i64 = 32 * 1024 * 1024;
pub(super) const CAMPAIGN_BUSY_TIMEOUT_MS: u64 = 10_000;
pub(super) const MAX_REASON_BYTES: usize = 1024;

pub(super) type AdmissionFailure = (u16, &'static str);

pub(super) fn attention_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::triage::http::attention_response(request, context, principal)
}

pub(super) fn attention_summary_for_event(
    now_ms: u64,
    ci_runs: Vec<crate::engine::model::RunView>,
    ci_repositories: Vec<String>,
    implementation_work: Option<&std::path::Path>,
    fleet_cached: Option<&crate::server::CachedFleetData>,
) -> Option<(String, Vec<u8>)> {
    self::triage::http::attention_summary_for_event(
        now_ms,
        ci_runs,
        ci_repositories,
        implementation_work,
        fleet_cached,
    )
}

pub(super) fn reconcile_termination_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::ops::settle::reconcile_termination_response(request, context, principal)
}

pub(super) fn plan_review_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::blueprint::verdict::plan_review_response(request, context, principal)
}

pub(super) fn plan_feedback_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::blueprint::notes::plan_feedback_response(request, context, principal)
}

pub(super) fn admission_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::quota::report::admission_response(request, context, principal)
}

pub(super) fn admission_policy_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::quota::mutate::admission_policy_response(request, context, principal)
}

pub(super) fn lifecycle_action_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::ops::gate::lifecycle_action_response(request, context, principal)
}

pub(super) fn campaign_wake_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::rollout::signal::campaign_wake_response(request, context, principal)
}

pub(super) fn campaign_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    self::rollout::db::campaign_response(request, context, principal)
}

pub(super) const fn no_value<T>() -> Option<T> {
    None
}

pub(super) const fn empty_string() -> String {
    String::new()
}

pub(super) const fn zero_u64() -> u64 {
    0
}

pub(super) fn is_valid_reason(reason: &str) -> bool {
    !reason.trim().is_empty()
        && reason.len() <= MAX_REASON_BYTES
        && !reason.chars().any(char::is_control)
}

pub(super) fn json_error_with(
    status: u16,
    payload: serde_json::Value,
) -> crate::engine::ApiResponse {
    crate::engine::ApiResponse {
        status,
        content_type: "application/json",
        body: payload.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}

pub(super) fn json_ok(payload: serde_json::Value) -> crate::engine::ApiResponse {
    match serde_json::to_vec(&payload) {
        Ok(body) if body.len() <= MAXIMUM_RESPONSE_BYTES => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: Vec::new(),
        },
        _ => crate::server::error_response(503, "inventory_projection_byte_bound"),
    }
}

pub(super) fn table_exists(
    connection: &rusqlite::Connection,
    table: &str,
) -> Result<bool, &'static str> {
    connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            rusqlite::params![table],
            |row| row.get::<_, i64>(0),
        )
        .map(|exists| exists != 0)
        .map_err(|_| "campaign_projection_unavailable")
}

pub(super) fn admit_request(
    method: &str,
    role: crate::engine::Role,
    target: &str,
) -> Result<Option<kiln_core::types::ContentId>, AdmissionFailure> {
    if role == crate::engine::Role::Worker {
        return Err((403, "inventory_forbidden"));
    }
    if method != "GET" {
        return Err((405, "inventory_read_only"));
    }
    let Some((_, query)) = target.split_once('?') else {
        return Ok(None);
    };
    let value = query
        .strip_prefix("work=")
        .filter(|value| {
            value.len() == CONTENT_ID_HEX_BYTES
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
        .ok_or((400, "inventory_work_query_invalid"))?;
    kiln_core::types::ContentId::from_blake3_hex(value)
        .map(Some)
        .map_err(|_| (400, "inventory_work_query_invalid"))
}

// r[impl kiln.cairn.workspace.agents.scenario.source]
/// The resource inventory beside a Cairn change detail, for the requesting
/// principal and the host clock. Its failure never fails the detail.
pub(super) fn cairn_observation(
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::cairn_workspace::agents::InventoryObservation {
    let Some(path) = context.inventory else {
        return crate::cairn_workspace::agents::InventoryObservation::NotConfigured;
    };
    let Ok(now) = crate::engine::host_time_ms() else {
        return crate::cairn_workspace::agents::InventoryObservation::Unavailable(
            "clock_unavailable".into(),
        );
    };
    match crate::inventory::read_inventory(path, &principal.id, now) {
        Ok(projection) => {
            crate::cairn_workspace::agents::InventoryObservation::Admitted(Box::new(projection))
        }
        Err(code) => crate::cairn_workspace::agents::InventoryObservation::Unavailable(code),
    }
}

// r[impl kiln.inventory.consumers]
pub(super) fn response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let work = match admit_request(&request.method, principal.role, &request.target) {
        Ok(work) => work,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let Some(path) = context.inventory else {
        return crate::server::error_response(503, "inventory_input_not_configured");
    };
    let now = match crate::engine::host_time_ms() {
        Ok(now) => now,
        Err(_) => return crate::server::error_response(503, "clock_unavailable"),
    };
    let projection = if let Some(work) = &work {
        let Some(database) = context.implementation_work else {
            return crate::server::error_response(503, "inventory_work_source_not_configured");
        };
        let observation =
            match kiln_implementer::observation::ImplementationObservation::open(database) {
                Ok(observation) => observation,
                Err(_) => {
                    return crate::server::error_response(
                        503,
                        "inventory_current_work_unavailable",
                    );
                }
            };
        crate::inventory::read_projection(path, &principal.id, Some(work), &observation, now)
    } else {
        crate::inventory::read_inventory(path, &principal.id, now)
    };
    let projection = match projection {
        Ok(projection) => projection,
        Err(code) => {
            let status = match code.as_str() {
                "inventory_principal_denied" => 403,
                "inventory_work_stale" => 409,
                _ => 503,
            };
            return crate::server::error_response(status, &code);
        }
    };
    match serde_json::to_vec(&projection) {
        Ok(body) if body.len() <= MAXIMUM_RESPONSE_BYTES => crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body,
            download_name: None,
            headers: Vec::new(),
        },
        _ => crate::server::error_response(503, "inventory_projection_byte_bound"),
    }
}
