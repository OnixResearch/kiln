//! Operator campaign wake endpoint.

const WAKE_SCHEMA: &str = "kiln.campaign-wake-result.v1";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WakeBody {
    kind: String,
    #[serde(default = "super::super::no_value")]
    reason: Option<String>,
    #[serde(default = "super::super::no_value")]
    observed_version: Option<u64>,
    #[serde(default = "super::super::no_value")]
    request_id: Option<String>,
}

fn parse_wake_campaign_id(target: &str) -> Result<String, super::super::AdmissionFailure> {
    if target.contains('?') {
        return Err((400, "campaign_wake_query_invalid"));
    }
    let Some(raw_id) = target
        .strip_prefix("/api/implementation/campaigns/")
        .and_then(|rest| rest.strip_suffix("/wake"))
    else {
        return Err((404, "route_missing"));
    };
    if raw_id.is_empty() || raw_id.contains('/') {
        return Err((400, "campaign_id_invalid"));
    }
    let Ok(campaign_id) = crate::engine::api::decoded(raw_id) else {
        return Err((400, "campaign_id_invalid"));
    };
    if campaign_id.trim().is_empty()
        || campaign_id.len() > kiln_core::implementation::campaign::MAX_ID_BYTES
        || campaign_id.chars().any(char::is_control)
        || campaign_id.contains('/')
    {
        return Err((400, "campaign_id_invalid"));
    }
    Ok(campaign_id)
}

fn parse_wake_body(
    raw: &[u8],
) -> Result<
    (WakeBody, kiln_core::implementation::continuation::WakeKind),
    super::super::AdmissionFailure,
> {
    let body: WakeBody = serde_json::from_slice(raw).map_err(|_| (400, "campaign_wake_invalid"))?;
    let kind = kiln_core::implementation::continuation::WakeKind::parse(&body.kind)
        .map_err(|_| (400, "campaign_wake_kind_invalid"))?;
    if body
        .reason
        .as_deref()
        .is_some_and(|reason| !super::super::is_valid_reason(reason))
    {
        return Err((400, "campaign_wake_reason_invalid"));
    }
    if body
        .request_id
        .as_deref()
        .is_some_and(|id| !crate::profile::identifier(id))
    {
        return Err((400, "request_id_invalid"));
    }
    Ok((body, kind))
}

// r[impl kiln.implementation.campaign.unified_attention_and_recovery]
pub(crate) fn campaign_wake_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role != crate::engine::Role::Operator {
        return crate::server::error_response(403, "operator_required");
    }
    if request.method != "POST" {
        return crate::server::error_response(405, "campaign_wake_method_denied");
    }
    let campaign_id = match parse_wake_campaign_id(&request.target) {
        Ok(id) => id,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let (body, kind) = match parse_wake_body(&request.body) {
        Ok(parsed) => parsed,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    let Ok(observation) = kiln_implementer::campaign::CampaignObservation::open(database) else {
        return crate::server::error_response(503, "campaign_store_unavailable");
    };
    match observation.inspect(&campaign_id) {
        Ok(Some(_)) => {}
        Ok(None) => return crate::server::error_response(404, "campaign_not_found"),
        Err(_) => return crate::server::error_response(503, "campaign_store_unavailable"),
    }
    let Ok(mut store) = kiln_implementer::campaign::CampaignStore::open(database) else {
        return crate::server::error_response(503, "campaign_store_unavailable");
    };
    let (record, version) = match store.record_wake(
        &campaign_id,
        kiln_core::implementation::continuation::WakeHint {
            kind,
            observed_version: body.observed_version,
        },
    ) {
        Ok(res) => res,
        Err(_) => return crate::server::error_response(503, "campaign_store_unavailable"),
    };
    if let Some(hub) = context.events {
        hub.wake_watcher();
    }
    let payload = serde_json::json!({
        "schema": WAKE_SCHEMA,
        "campaign_id": campaign_id,
        "kind": body.kind,
        "reason": body.reason,
        "request_id": body.request_id,
        "observed_version": body.observed_version,
        "continuation": record,
        "continuation_version": version,
    });
    crate::engine::ApiResponse {
        status: 200,
        content_type: "application/json",
        body: payload.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}
