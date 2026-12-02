//! Fair-admission policy, shares, root account, and revocation mutations.

const ADMISSION_RESULT_SCHEMA: &str = "kiln.implementation-admission-result.v1";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AdmissionPolicyUpdateBody {
    request_id: String,
    #[serde(default = "super::super::no_value")]
    expected_policy_id: Option<kiln_core::types::ContentId>,
    #[serde(default = "super::super::no_value")]
    command: Option<String>,
    #[serde(default = "super::super::no_value")]
    shares: Option<std::collections::BTreeMap<String, u64>>,
    #[serde(default = "super::super::no_value")]
    policy: Option<kiln_core::fair_admission::AdmissionPolicy>,
    #[serde(default = "super::super::no_value")]
    account: Option<serde_json::Value>,
}

fn parse_shares_policy(
    raw_shares: std::collections::BTreeMap<String, u64>,
    current_policy: Option<kiln_core::fair_admission::AdmissionPolicy>,
) -> Result<kiln_core::fair_admission::AdmissionPolicy, super::super::AdmissionFailure> {
    if raw_shares.is_empty() || raw_shares.len() > kiln_core::fair_admission::MAX_RECORDS {
        return Err((400, "admission_shares_invalid"));
    }
    let mut shares = std::collections::BTreeMap::new();
    for (name, share) in raw_shares {
        if shares.len() >= kiln_core::fair_admission::MAX_RECORDS {
            return Err((400, "admission_shares_invalid"));
        }
        if share == 0 {
            return Err((400, "admission_shares_invalid"));
        }
        let Ok(alias) = kiln_core::types::Alias::new(name) else {
            return Err((400, "admission_shares_invalid"));
        };
        shares.insert(alias, share);
    }
    let Some(mut base) = current_policy else {
        return Err((400, "admission_policy_invalid"));
    };
    base.shares = shares;
    Ok(base)
}

fn parse_admission_command(
    body: AdmissionPolicyUpdateBody,
    current_policy: Option<kiln_core::fair_admission::AdmissionPolicy>,
) -> Result<(String, kiln_implementer::admission::AdmissionCommand), super::super::AdmissionFailure>
{
    let request_id = body.request_id;
    let command_name = body.command.as_deref().unwrap_or("configure");
    let command = match command_name {
        "configure" => {
            let next_policy = match (body.policy, body.shares) {
                (Some(policy), None) => policy,
                (None, Some(raw_shares)) => parse_shares_policy(raw_shares, current_policy)?,
                _ => return Err((400, "admission_policy_invalid")),
            };
            if next_policy.validate().is_err() {
                return Err((400, "admission_policy_invalid"));
            }
            kiln_implementer::admission::AdmissionCommand::Configure {
                policy: next_policy,
            }
        }
        "root" => {
            let Some(account_val) = body.account else {
                return Err((400, "admission_account_invalid"));
            };
            let Ok(account) =
                serde_json::from_value::<kiln_core::fair_admission::BudgetAccount>(account_val)
            else {
                return Err((400, "admission_account_invalid"));
            };
            kiln_implementer::admission::AdmissionCommand::Root { account }
        }
        "revoke" => {
            let Some(account_val) = body.account else {
                return Err((400, "admission_account_invalid"));
            };
            let Ok(account) = serde_json::from_value::<kiln_core::types::ContentId>(account_val)
            else {
                return Err((400, "admission_account_invalid"));
            };
            kiln_implementer::admission::AdmissionCommand::Revoke { account }
        }
        _ => return Err((400, "admission_command_invalid")),
    };
    Ok((request_id, command))
}

fn map_admission_apply_error(
    err: &str,
    current_policy_id: Option<&kiln_core::types::ContentId>,
) -> crate::engine::ApiResponse {
    if err.contains("admission_policy_frozen") {
        return super::super::json_error_with(
            409,
            serde_json::json!({
                "code": "admission_policy_frozen",
                "message": "Queue admission policy is immutable for an active ledger.",
                "policy_identity": current_policy_id,
            }),
        );
    }
    if err.contains("admission_disabled")
        || err.contains("admission_root_conflict")
        || err.contains("admission_campaign_root")
    {
        return crate::server::error_response(409, "admission_state_conflict");
    }
    if err.contains("admission_") {
        return crate::server::error_response(400, "admission_policy_invalid");
    }
    crate::server::error_response(503, "implementation_work_unavailable")
}

fn format_admission_result(
    result: kiln_implementer::admission::AdmissionResult,
    current_policy_id: Option<&kiln_core::types::ContentId>,
    request_id: &str,
) -> crate::engine::ApiResponse {
    match result {
        kiln_implementer::admission::AdmissionResult::Policy { identity } => {
            super::super::json_ok(serde_json::json!({
                "schema": ADMISSION_RESULT_SCHEMA,
                "result": "configured",
                "policy_identity": identity,
                "request_id": request_id,
            }))
        }
        kiln_implementer::admission::AdmissionResult::Updated => {
            super::super::json_ok(serde_json::json!({
                "schema": ADMISSION_RESULT_SCHEMA,
                "result": "updated",
                "policy_identity": current_policy_id,
                "request_id": request_id,
            }))
        }
        kiln_implementer::admission::AdmissionResult::Revoked { accounts } => {
            super::super::json_ok(serde_json::json!({
                "schema": ADMISSION_RESULT_SCHEMA,
                "result": "revoked",
                "revoked_accounts": accounts,
                "policy_identity": current_policy_id,
                "request_id": request_id,
            }))
        }
        kiln_implementer::admission::AdmissionResult::Queued { .. }
        | kiln_implementer::admission::AdmissionResult::Selected { .. }
        | kiln_implementer::admission::AdmissionResult::Claimed { .. }
        | kiln_implementer::admission::AdmissionResult::Overlapped { .. }
        | kiln_implementer::admission::AdmissionResult::NotWinner { .. }
        | kiln_implementer::admission::AdmissionResult::WriterBusy
        | kiln_implementer::admission::AdmissionResult::Owner { .. }
        | kiln_implementer::admission::AdmissionResult::Retained { .. }
        | kiln_implementer::admission::AdmissionResult::Lineage { .. }
        | kiln_implementer::admission::AdmissionResult::GrantIntended { .. }
        | kiln_implementer::admission::AdmissionResult::GrantIssued { .. }
        | kiln_implementer::admission::AdmissionResult::GrantsReconciled { .. } => {
            crate::server::error_response(503, "implementation_work_unavailable")
        }
    }
}

fn validate_admission_policy_request(
    request: &crate::server::Request,
    principal: &crate::access::Principal,
) -> Result<AdmissionPolicyUpdateBody, super::super::AdmissionFailure> {
    if principal.role != crate::engine::Role::Operator {
        return Err((403, "operator_required"));
    }
    if request.method != "POST" {
        return Err((405, "admission_method_denied"));
    }
    if request.target != "/api/implementation/admission/policy"
        && request.target != "/api/implementation/admission/shares"
    {
        return Err((400, "admission_query_invalid"));
    }
    let body: AdmissionPolicyUpdateBody =
        serde_json::from_slice(&request.body).map_err(|_| (400, "admission_policy_invalid"))?;
    if !crate::profile::identifier(&body.request_id) {
        return Err((400, "request_id_invalid"));
    }
    Ok(body)
}

// r[impl kiln.admission.live_console_governance]
pub(crate) fn admission_policy_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let body = match validate_admission_policy_request(request, principal) {
        Ok(body) => body,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    let Ok(now_ms) = crate::engine::host_time_ms() else {
        return crate::server::error_response(503, "clock_unavailable");
    };
    let current = match super::store::read_admission_ledger(database) {
        Ok(ledger) => ledger,
        Err(code) => return crate::server::error_response(503, code),
    };
    let current_policy_id = current.policy.as_ref().and_then(|pol| pol.identity().ok());
    if let Some(expected) = &body.expected_policy_id
        && current_policy_id.as_ref() != Some(expected)
    {
        return super::super::json_error_with(
            409,
            serde_json::json!({
                "code": "admission_policy_stale",
                "message": "Fair-admission policy changed since observation.",
                "expected_policy_id": expected,
                "actual_policy_id": current_policy_id,
            }),
        );
    }
    let (request_id, command) = match parse_admission_command(body, current.policy) {
        Ok(parsed) => parsed,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let mut implementer = match kiln_implementer::Implementer::open(
        database,
        kiln_core::implementation::Enrollment {
            repositories: std::collections::BTreeSet::new(),
            actors: std::collections::BTreeSet::new(),
        },
    ) {
        Ok(implementer) => implementer,
        Err(_) => return crate::server::error_response(503, "implementation_work_unavailable"),
    };
    let result = match implementer.admission_apply(command, now_ms) {
        Ok(result) => result,
        Err(err) => return map_admission_apply_error(&err, current_policy_id.as_ref()),
    };
    if let Some(hub) = context.events {
        hub.wake_watcher();
    }
    format_admission_result(result, current_policy_id.as_ref(), &request_id)
}
