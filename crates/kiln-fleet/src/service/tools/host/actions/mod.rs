//! Request routing and argument validation for core and add-on MCP operations.

mod access;
mod compute;
pub(in crate::service::tools::host) mod ergonomics;
mod group;
mod leases;
mod policy;

pub(super) enum ClaimTrackEffect {
    None,
    Claim { lease_minutes: Option<u64> },
    Renew { claim_id: String, used_fence: u64 },
    Touch { claim_id: String, used_fence: u64 },
    Release { claim_id: String },
    RenewSession,
}

pub(super) struct JsonRequest {
    pub(super) method: &'static str,
    pub(super) path: String,
    pub(super) body: Option<serde_json::Value>,
    pub(super) tracking: ClaimTrackEffect,
}

pub(super) struct TextRequest {
    pub(super) method: &'static str,
    pub(super) path: String,
    pub(super) body: Option<serde_json::Value>,
    pub(super) read_timeout_ms: Option<u64>,
    pub(super) max_bytes: u64,
}

pub(super) struct StatusRequest {
    pub(super) repo: Option<String>,
    pub(super) work_limit: usize,
}

pub(super) enum PreparedRequest {
    Json(JsonRequest),
    Text(TextRequest),
    StatusDigest(StatusRequest),
}

pub(super) fn resolve_request(
    name: &str,
    arguments: &serde_json::Value,
    holder_tool: &str,
    tracker: &super::cadence::ClaimTracker,
) -> Result<PreparedRequest, String> {
    match name {
        "kiln_claims" => Ok(json_get("/v1/claims".to_owned())),
        "kiln_work" => self::ergonomics::build_work(arguments),
        "kiln_status" => self::ergonomics::build_status(arguments),
        "kiln_fence" => self::ergonomics::build_fence(arguments, holder_tool, tracker),
        "kiln_attempts" => Ok(json_get("/v1/attempts".to_owned())),
        "kiln_decisions" => Ok(json_get("/v1/decisions".to_owned())),
        "kiln_claim" => self::leases::build_acquire(arguments, holder_tool),
        "kiln_renew" => self::leases::build_renew(arguments, tracker),
        "kiln_touched" => self::leases::build_touched(arguments, tracker),
        "kiln_release" => self::leases::build_release(arguments, tracker),
        "kiln_renew_session" => self::leases::build_batch_renew(arguments),
        "kiln_handoff" => self::leases::build_handoff(arguments),
        "kiln_swarm_create" => self::group::build_create(arguments),
        "kiln_swarm_spawn" => self::group::build_spawn(arguments, holder_tool),
        "kiln_swarm_post" => self::group::build_post(arguments),
        "kiln_swarm_read" => self::group::build_read(arguments),
        "kiln_swarm_verdict" => self::group::build_verdict(arguments),
        "kiln_swarm_watchdog" => self::group::build_watchdog(arguments),
        "kiln_swarm_failover" => self::group::build_failover(arguments),
        "kiln_swarm_status" => self::group::build_status(arguments),
        "kiln_drift" => Ok(json_get("/v1/machines/drift".to_owned())),
        "kiln_disruption_budgets" => Ok(json_get("/v1/disruption-budgets".to_owned())),
        "kiln_finalizers" => Ok(json_get("/v1/finalizers".to_owned())),
        "kiln_reconcile_plan" => Ok(json_get("/v1/reconcile/plan".to_owned())),
        "kiln_machine_pause" => self::compute::build_machine_pause(arguments),
        "kiln_machine_resume" => self::compute::build_machine_resume(arguments),
        "kiln_machine_forget" => build_id_post(
            arguments,
            "kiln_machine_forget",
            "machine",
            super::codec::valid_machine_label,
            |host| format!("/v1/machines/{host}/forget"),
            serde_json::json!({}),
        ),
        "kiln_id_token" => self::access::build_id_token(arguments),
        "kiln_tokens" => Ok(json_get("/v1/tokens".to_owned())),
        "kiln_token_create" => self::access::build_token_create(arguments),
        "kiln_token_revoke" => build_id_post(
            arguments,
            "kiln_token_revoke",
            "token_id",
            |raw| super::codec::valid_path_id(raw, "token_id"),
            |token_id| format!("/v1/tokens/{token_id}/revoke"),
            serde_json::json!({}),
        ),
        "kiln_approvals" => Ok(json_get("/v1/approvals".to_owned())),
        "kiln_approve_pr" => self::access::build_approve_pr(arguments),
        "kiln_remediate_plan" => Ok(json_post(
            "/v1/remediate/plan".to_owned(),
            self::compute::build_remediate_body("kiln_remediate_plan", arguments, true)?,
        )),
        "kiln_config_reload" => Ok(json_post(
            "/v1/config/reload".to_owned(),
            self::policy::build_reload_body(arguments)?,
        )),
        "kiln_remediate_apply" => Ok(json_post(
            "/v1/remediate/apply".to_owned(),
            self::compute::build_remediate_body("kiln_remediate_apply", arguments, false)?,
        )),
        "kiln_scale_plan" => Ok(json_post(
            "/v1/compute/scale/plan".to_owned(),
            self::compute::build_scale_body("kiln_scale_plan", arguments)?,
        )),
        "kiln_scale_apply" => Ok(json_post(
            "/v1/compute/scale/apply".to_owned(),
            self::compute::build_scale_body("kiln_scale_apply", arguments)?,
        )),
        "kiln_speculative_plan" => self::compute::build_speculative_plan(arguments),
        "kiln_canary_plan" => self::compute::build_canary_plan(arguments),
        "kiln_watchdog_probe" => self::compute::build_watchdog_probe(arguments),
        "kiln_watchdog_probes" => self::compute::build_watchdog_probes(arguments),
        "kiln_rollout_status" => self::compute::build_rollout_status(arguments),
        _ => resolve_addon(name, arguments, tracker),
    }
}

fn resolve_addon(
    name: &str,
    arguments: &serde_json::Value,
    tracker: &super::cadence::ClaimTracker,
) -> Result<PreparedRequest, String> {
    let resolve_fence = |claim_id: &str, provided: Option<u64>, operation_name: &str| {
        tracker.resolve_fence(claim_id, provided, operation_name)
    };
    match crate::service::tools::addon::route_operation(name, arguments, &resolve_fence)? {
        Some(crate::service::tools::addon::DispatchRoute::Json {
            method,
            path,
            body,
            claim_fence_update,
        }) => {
            let tracking = match claim_fence_update {
                Some((claim_id, used_fence)) => ClaimTrackEffect::Renew {
                    claim_id,
                    used_fence,
                },
                None => ClaimTrackEffect::None,
            };
            Ok(PreparedRequest::Json(JsonRequest {
                method,
                path,
                body,
                tracking,
            }))
        }
        Some(crate::service::tools::addon::DispatchRoute::Text {
            method,
            path,
            body,
            read_timeout_ms,
            max_bytes,
        }) => Ok(PreparedRequest::Text(TextRequest {
            method,
            path,
            body,
            read_timeout_ms,
            max_bytes,
        })),
        None => Err(format!("unknown tool {name}")),
    }
}

fn json_get(path: String) -> PreparedRequest {
    PreparedRequest::Json(JsonRequest {
        method: "GET",
        path,
        body: None,
        tracking: ClaimTrackEffect::None,
    })
}

fn json_post(path: String, body: serde_json::Value) -> PreparedRequest {
    PreparedRequest::Json(JsonRequest {
        method: "POST",
        path,
        body: Some(body),
        tracking: ClaimTrackEffect::None,
    })
}

fn json_tracked(
    method: &'static str,
    path: String,
    body: Option<serde_json::Value>,
    tracking: ClaimTrackEffect,
) -> PreparedRequest {
    PreparedRequest::Json(JsonRequest {
        method,
        path,
        body,
        tracking,
    })
}

fn require_str(
    arguments: &serde_json::Value,
    operation: &str,
    key: &str,
) -> Result<String, String> {
    arguments
        .get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("{operation} needs a string {key}"))
}

fn require_u64(arguments: &serde_json::Value, operation: &str, key: &str) -> Result<u64, String> {
    arguments
        .get(key)
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| format!("{operation} needs an integer {key}"))
}

fn opt_u64(arguments: &serde_json::Value, key: &str) -> Option<u64> {
    arguments.get(key).and_then(serde_json::Value::as_u64)
}

fn opt_str<'a>(arguments: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(serde_json::Value::as_str)
}

fn build_id_post(
    arguments: &serde_json::Value,
    tool: &str,
    key: &str,
    validate: impl FnOnce(&str) -> Result<String, String>,
    path: impl FnOnce(&str) -> String,
    body: serde_json::Value,
) -> Result<PreparedRequest, String> {
    let id = validate(&require_str(arguments, tool, key)?)?;
    Ok(json_post(path(&id), body))
}

fn copy_opt_strs(
    arguments: &serde_json::Value,
    object: &mut serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) {
    for &key in keys {
        if let Some(value) = opt_str(arguments, key) {
            object.insert(key.into(), serde_json::json!(value));
        }
    }
}
