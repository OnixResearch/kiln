//! Operator plan review decision endpoint and shared plan revision verification.

const PLAN_REVIEW_SCHEMA: &str = "kiln.plan-review-result.v1";

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanReviewHttpBody {
    work_id: kiln_types::ContentId,
    plan_id: kiln_types::ContentId,
    #[serde(default = "super::super::no_value")]
    expected_revision: Option<u32>,
    verdict: kiln_impl_core::PlanVerdict,
    request_id: String,
}

pub(super) fn plan_receipt_digest(
    work_id: &kiln_types::ContentId,
    plan_id: &kiln_types::ContentId,
    revision: u32,
    gate: &kiln_impl_core::PlanGate,
) -> String {
    let encoded =
        serde_json::to_vec(&(work_id, plan_id, revision, gate)).unwrap_or_else(|_| Vec::new());
    blake3::hash(&encoded).to_hex().to_string()
}

pub(super) fn plan_revision_mismatch_response(
    expected_revision: Option<u32>,
    expected_plan_id: &kiln_types::ContentId,
    actual_revision: u32,
    actual_plan_id: &kiln_types::ContentId,
) -> crate::engine::ApiResponse {
    super::super::json_error_with(
        409,
        serde_json::json!({
            "code": "implementation_plan_revision",
            "message": "Plan revision changed since observation; inspect the new plan revision.",
            "expected_revision": expected_revision,
            "expected_plan_id": expected_plan_id,
            "actual_revision": actual_revision,
            "actual_plan_id": actual_plan_id,
        }),
    )
}

pub(super) fn verify_latest_plan(
    database: &std::path::Path,
    work_id: &kiln_types::ContentId,
    plan_id: &kiln_types::ContentId,
    expected_revision: Option<u32>,
) -> Result<u32, crate::engine::ApiResponse> {
    let snapshot = kiln_implementer::observation::ImplementationObservation::open(database)
        .and_then(|obs| obs.snapshot())
        .map_err(|_| crate::server::error_response(503, "implementation_work_unavailable"))?;
    let Some(ledger) = snapshot.work.as_ref() else {
        return Err(crate::server::error_response(
            404,
            "implementation_plan_work",
        ));
    };
    if !ledger
        .current()
        .any(|work| work.identity().is_ok_and(|id| &id == work_id))
    {
        return Err(crate::server::error_response(
            404,
            "implementation_plan_work",
        ));
    }
    let Some(thread) = ledger.plan_thread(work_id) else {
        return Err(crate::server::error_response(
            409,
            "implementation_plan_missing",
        ));
    };
    let Some(latest) = thread.plans.last() else {
        return Err(crate::server::error_response(
            409,
            "implementation_plan_missing",
        ));
    };
    let Ok(latest_id) = latest.identity() else {
        return Err(crate::server::error_response(
            503,
            "implementation_work_unavailable",
        ));
    };
    if &latest_id != plan_id
        || expected_revision.is_some_and(|expected| expected != latest.revision)
    {
        return Err(plan_revision_mismatch_response(
            expected_revision,
            plan_id,
            latest.revision,
            &latest_id,
        ));
    }
    Ok(latest.revision)
}

const PLAN_REVIEW_ERROR_MAPPING: &[(&str, u16, &str)] = &[
    (
        "implementation_plan_reviewer",
        403,
        "implementation_plan_reviewer",
    ),
    (
        "implementation_plan_review_disabled",
        409,
        "implementation_plan_review_disabled",
    ),
    ("implementation_plan_work", 409, "implementation_plan_work"),
    (
        "implementation_plan_revision",
        409,
        "implementation_plan_revision",
    ),
    (
        "implementation_plan_decision",
        409,
        "implementation_plan_decision",
    ),
    (
        "implementation_plan_missing",
        409,
        "implementation_plan_missing",
    ),
];

fn apply_plan_review_decision(
    database: &std::path::Path,
    body: &PlanReviewHttpBody,
    latest_revision: u32,
    context: &crate::server::Context<'_>,
    reviewer: &str,
) -> crate::engine::ApiResponse {
    let mut implementer = match kiln_implementer::Implementer::open(
        database,
        kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::new(),
            actors: std::collections::BTreeSet::new(),
        },
    ) {
        Ok(implementer) => implementer,
        Err(_) => return crate::server::error_response(503, "implementation_work_unavailable"),
    };
    let result = implementer.plan_review(&kiln_impl_core::PlanReviewCommand::Decide {
        work: body.work_id.clone(),
        decision: kiln_impl_core::PlanDecision {
            plan: body.plan_id.clone(),
            reviewer: reviewer.to_owned(),
            verdict: body.verdict,
        },
    });
    let gate = match result {
        Ok(kiln_impl_core::PlanReviewResult::Reviewed { gate }) => gate,
        Ok(
            kiln_impl_core::PlanReviewResult::Configured
            | kiln_impl_core::PlanReviewResult::Proposed { .. },
        ) => return crate::server::error_response(503, "implementation_work_unavailable"),
        Err(err) => {
            return super::super::map_error_response(
                &err,
                PLAN_REVIEW_ERROR_MAPPING,
                (503, "implementation_work_unavailable"),
            );
        }
    };
    let feedback = implementer.plan_feedback(&body.work_id).ok();
    let receipt_digest = plan_receipt_digest(&body.work_id, &body.plan_id, latest_revision, &gate);
    if let Some(hub) = context.events {
        hub.wake_watcher();
    }
    super::super::json_ok(serde_json::json!({
        "schema": PLAN_REVIEW_SCHEMA,
        "work_id": body.work_id,
        "plan_id": body.plan_id,
        "revision": latest_revision,
        "reviewer": reviewer,
        "verdict": body.verdict,
        "gate": gate,
        "receipt_digest": receipt_digest,
        "feedback": feedback,
        "request_id": body.request_id,
    }))
}

// r[impl kiln.implementation.campaign.unified_attention_and_recovery]
// r[impl kiln.implementation.plan_review_console_surface]
pub(crate) fn plan_review_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role != crate::engine::Role::Operator {
        return crate::server::error_response(403, "operator_required");
    }
    if request.method != "POST" {
        return crate::server::error_response(405, "plan_review_method_denied");
    }
    if request.target != "/api/implementation/plan-review" {
        return crate::server::error_response(400, "plan_review_query_invalid");
    }
    let body: PlanReviewHttpBody = match serde_json::from_slice(&request.body) {
        Ok(body) => body,
        Err(_) => return crate::server::error_response(400, "plan_review_invalid"),
    };
    if !crate::profile::identifier(&body.request_id) {
        return crate::server::error_response(400, "request_id_invalid");
    }
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    let latest_revision = match verify_latest_plan(
        database,
        &body.work_id,
        &body.plan_id,
        body.expected_revision,
    ) {
        Ok(revision) => revision,
        Err(response) => return response,
    };
    apply_plan_review_decision(database, &body, latest_revision, context, &principal.id)
}
