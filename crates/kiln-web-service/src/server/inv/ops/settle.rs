//! Unknown termination reconciliation endpoint.

const RECONCILE_TERMINATION_SCHEMA: &str = "kiln.termination-reconciliation-result.v1";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ReconcileTerminationBody {
    #[serde(default = "super::super::no_value")]
    campaign_id: Option<String>,
    work_id: kiln_core::types::ContentId,
    attempt_id: kiln_core::types::ContentId,
    fence: u64,
    request_id: String,
    #[serde(default = "super::super::no_value")]
    termination: Option<kiln_core::types::ExternalRef>,
    #[serde(default = "super::super::no_value")]
    reason: Option<String>,
}

fn validate_reconcile_request(
    request: &crate::server::Request,
    principal: &crate::access::Principal,
) -> Result<ReconcileTerminationBody, super::super::AdmissionFailure> {
    if principal.role != crate::engine::Role::Operator {
        return Err((403, "operator_required"));
    }
    if request.method != "POST" {
        return Err((405, "reconcile_method_denied"));
    }
    if request.target != "/api/implementation/reconcile-termination" {
        return Err((400, "reconcile_query_invalid"));
    }
    let body: ReconcileTerminationBody =
        serde_json::from_slice(&request.body).map_err(|_| (400, "reconcile_invalid"))?;
    if !crate::profile::identifier(&body.request_id) {
        return Err((400, "request_id_invalid"));
    }
    if body.fence == 0 {
        return Err((400, "reconcile_fence_invalid"));
    }
    if body.campaign_id.as_deref().is_some_and(|cid| {
        cid.trim().is_empty()
            || cid.len() > kiln_core::implementation::campaign::MAX_ID_BYTES
            || cid.chars().any(char::is_control)
    }) {
        return Err((400, "campaign_id_invalid"));
    }
    if body
        .reason
        .as_deref()
        .is_some_and(|reason| !super::super::is_valid_reason(reason))
    {
        return Err((400, "reconcile_reason_invalid"));
    }
    if let Some(term) = &body.termination
        && term.validate().is_err()
    {
        return Err((400, "reconcile_termination_invalid"));
    }
    Ok(body)
}

fn verify_campaign_binding(
    database: &std::path::Path,
    campaign_id: &str,
    body: &ReconcileTerminationBody,
    work_ledger: Option<&kiln_core::implementation::WorkLedger>,
) -> Result<(), super::super::AdmissionFailure> {
    let campaign_obs = kiln_implementer::campaign::CampaignObservation::open(database)
        .map_err(|_| (503, "campaign_store_unavailable"))?;
    let (state, _) = match campaign_obs.inspect(campaign_id) {
        Ok(Some(found)) => found,
        Ok(None) => return Err((404, "campaign_not_found")),
        Err(_) => return Err((503, "campaign_store_unavailable")),
    };
    let has_obs_conflict = state.observations.values().any(|obs| {
        obs.attempt_identity.as_ref() == Some(&body.attempt_id)
            && (obs.attempt_fence != Some(body.fence)
                || obs.work_identity.as_ref() != Some(&body.work_id))
    });
    if has_obs_conflict {
        return Err((409, "reconcile_campaign_mismatch"));
    }
    let work_item = work_ledger.and_then(|ledger| {
        ledger
            .current()
            .chain(ledger.superseded().iter())
            .find(|item| item.identity().is_ok_and(|id| id == body.work_id))
    });
    let cairn_change = work_item.and_then(super::super::triage::merge::cairn_change_for_work);
    let is_campaign_match = state.observations.values().any(|obs| {
        obs.attempt_identity.as_ref() == Some(&body.attempt_id)
            || obs.work_identity.as_ref() == Some(&body.work_id)
    }) || state.pending_effects.values().any(|eff| {
        eff.attempt_identity.as_ref() == Some(&body.attempt_id)
            || eff.work_identity.as_ref() == Some(&body.work_id)
    }) || work_item.is_some_and(|item| {
        item.repository == state.contract.repository
            && cairn_change.as_deref().is_some_and(|change| {
                state.contract.members.iter().any(|member| {
                    super::super::triage::merge::selector_change(&member.selector) == change
                })
            })
    });
    if !is_campaign_match {
        return Err((409, "reconcile_campaign_mismatch"));
    }
    Ok(())
}

fn verify_attempt_for_reconcile(
    database: &std::path::Path,
    body: &ReconcileTerminationBody,
) -> Result<(), super::super::AdmissionFailure> {
    let (work_ledger, attempt_ledger) =
        match kiln_implementer::observation::ImplementationObservation::open(database)
            .and_then(|obs| obs.dispatch_recovery_ledgers())
        {
            Ok((work, Some(attempts))) => (work, attempts),
            Ok((_, None)) => return Err((404, "implementation_attempt_missing")),
            Err(_) => return Err((503, "implementation_work_unavailable")),
        };
    let Some(attempt) = attempt_ledger.get(&body.attempt_id) else {
        return Err((404, "implementation_attempt_missing"));
    };
    if attempt.work_identity != body.work_id {
        return Err((409, "reconcile_work_mismatch"));
    }
    if attempt.fence != body.fence {
        return Err((409, "reconcile_fence_mismatch"));
    }
    if attempt.failure != Some(kiln_core::implementation::FailureClass::Unknown) {
        return Err((409, "implementation_reconciliation_binding"));
    }
    if let Some(campaign_id) = body.campaign_id.as_deref() {
        verify_campaign_binding(database, campaign_id, body, work_ledger.as_ref())?;
    }
    Ok(())
}

fn map_reconcile_error(err: &str) -> crate::engine::ApiResponse {
    let mapping = [
        ("implementation_reconciliation_conflict", 409),
        ("implementation_reconciliation_binding", 409),
        ("implementation_attempt_missing", 404),
    ];
    for (code, status) in mapping {
        if err.contains(code) {
            return crate::server::error_response(status, code);
        }
    }
    crate::server::error_response(503, "implementation_work_unavailable")
}

fn resolve_termination_ref(
    body: &ReconcileTerminationBody,
) -> Result<kiln_core::types::ExternalRef, super::super::AdmissionFailure> {
    if let Some(term) = &body.termination {
        return Ok(term.clone());
    }
    kiln_core::types::ExternalRef::new(
        "kiln-operator",
        "termination",
        &format!("{}-{}", body.attempt_id.as_str(), body.fence),
    )
    .map_err(|_| (400, "reconcile_termination_invalid"))
}

fn wake_reconciled_campaign(database: &std::path::Path, campaign_id: Option<&str>) -> bool {
    campaign_id.is_some_and(|id| {
        kiln_implementer::campaign::CampaignStore::open(database)
            .and_then(|mut store| {
                store.record_wake(
                    id,
                    kiln_core::implementation::continuation::WakeHint {
                        kind: kiln_core::implementation::continuation::WakeKind::Reconciliation,
                        observed_version: None,
                    },
                )
            })
            .is_ok()
    })
}

// r[impl kiln.implementation.campaign.unified_attention_and_recovery]
pub(crate) fn reconcile_termination_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let body = match validate_reconcile_request(request, principal) {
        Ok(body) => body,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    if let Err((status, code)) = verify_attempt_for_reconcile(database, &body) {
        return crate::server::error_response(status, code);
    }
    let termination = match resolve_termination_ref(&body) {
        Ok(term) => term,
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
    if let Err(err) = implementer.reconcile_unknown(&body.attempt_id, body.fence, &termination) {
        return map_reconcile_error(&err);
    }
    let was_campaign_woken = wake_reconciled_campaign(database, body.campaign_id.as_deref());
    if let Some(hub) = context.events {
        hub.wake_watcher();
    }
    let payload = serde_json::json!({
        "schema": RECONCILE_TERMINATION_SCHEMA,
        "reconciled": true,
        "campaign_id": body.campaign_id,
        "work_id": body.work_id,
        "attempt_id": body.attempt_id,
        "fence": body.fence,
        "request_id": body.request_id,
        "termination": termination,
        "campaign_woken": was_campaign_woken,
    });
    crate::engine::ApiResponse {
        status: 200,
        content_type: "application/json",
        body: payload.to_string().into_bytes(),
        download_name: None,
        headers: Vec::new(),
    }
}
