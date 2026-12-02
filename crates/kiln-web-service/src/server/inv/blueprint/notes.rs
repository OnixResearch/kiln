//! Plan feedback read and dispatch endpoints.

const PLAN_FEEDBACK_SCHEMA: &str = "kiln.plan-feedback.v1";
pub(super) const MAX_PLAN_NAME_BYTES: usize = 128;
pub(super) const MAX_PLAN_TEXT_BYTES: usize = 4_096;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PlanFeedbackHttpBody {
    pub(super) work_id: kiln_core::types::ContentId,
    pub(super) plan_id: kiln_core::types::ContentId,
    #[serde(default = "super::super::no_value")]
    pub(super) expected_revision: Option<u32>,
    #[serde(default = "super::super::no_value")]
    pub(super) action: Option<String>,
    #[serde(default = "super::super::no_value")]
    pub(super) step_id: Option<String>,
    #[serde(default = "super::super::no_value")]
    pub(super) span: Option<kiln_core::implementation::TextSpan>,
    #[serde(default = "super::super::no_value")]
    pub(super) comment: Option<String>,
    #[serde(default = "super::super::no_value")]
    pub(super) note_kind: Option<String>,
    #[serde(default = "super::super::no_value")]
    pub(super) blocking: Option<bool>,
    #[serde(default = "super::super::no_value")]
    pub(super) annotation_id: Option<String>,
    pub(super) request_id: String,
}

pub(super) struct PlanFeedbackPayloadInput<'a> {
    pub(super) work_id: &'a kiln_core::types::ContentId,
    pub(super) plan_id: &'a kiln_core::types::ContentId,
    pub(super) latest: &'a kiln_core::implementation::ImplementationPlan,
    pub(super) thread: &'a kiln_core::implementation::PlanThread,
    pub(super) feedback: &'a kiln_core::implementation::PlanFeedback,
    pub(super) request_id: Option<&'a str>,
}

pub(super) fn plan_feedback_payload(input: &PlanFeedbackPayloadInput<'_>) -> serde_json::Value {
    let receipt_digest = super::verdict::plan_receipt_digest(
        input.work_id,
        input.plan_id,
        input.latest.revision,
        &input.feedback.gate,
    );
    let mut payload = serde_json::json!({
        "schema": PLAN_FEEDBACK_SCHEMA,
        "work_id": input.work_id,
        "plan_id": input.plan_id,
        "revision": input.latest.revision,
        "author": input.latest.author,
        "steps": input.latest.steps,
        "gate": input.feedback.gate,
        "items": input.feedback.items,
        "comparison": input.feedback.comparison,
        "decisions": input.thread.decisions,
        "receipt_digest": receipt_digest,
    });
    if let (Some(req_id), Some(obj)) = (input.request_id, payload.as_object_mut()) {
        obj.insert("request_id".into(), serde_json::json!(req_id));
    }
    payload
}

fn get_plan_feedback(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if principal.role == crate::engine::Role::Worker {
        return crate::server::error_response(403, "inventory_forbidden");
    }
    let work_id = match super::super::admit_request("GET", principal.role, &request.target) {
        Ok(Some(work_id)) => work_id,
        Ok(None) => return crate::server::error_response(400, "plan_feedback_query_invalid"),
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    let snapshot = match kiln_implementer::observation::ImplementationObservation::open(database)
        .and_then(|obs| obs.snapshot())
    {
        Ok(snapshot) => snapshot,
        Err(_) => return crate::server::error_response(503, "implementation_work_unavailable"),
    };
    let Some(ledger) = snapshot.work.as_ref() else {
        return crate::server::error_response(404, "implementation_plan_missing");
    };
    let Some(thread) = ledger.plan_thread(&work_id) else {
        return crate::server::error_response(404, "implementation_plan_missing");
    };
    let Some(latest) = thread.plans.last() else {
        return crate::server::error_response(404, "implementation_plan_missing");
    };
    let Ok(plan_id) = latest.identity() else {
        return crate::server::error_response(503, "implementation_work_unavailable");
    };
    let Ok(feedback) = thread.feedback() else {
        return crate::server::error_response(503, "implementation_work_unavailable");
    };
    super::super::json_ok(plan_feedback_payload(&PlanFeedbackPayloadInput {
        work_id: &work_id,
        plan_id: &plan_id,
        latest,
        thread,
        feedback: &feedback,
        request_id: None,
    }))
}

// r[impl kiln.implementation.plan_review_console_surface]
pub(crate) fn plan_feedback_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    if request.method == "GET" {
        return get_plan_feedback(request, context, principal);
    }
    if request.method != "POST" {
        return crate::server::error_response(405, "plan_feedback_method_denied");
    }
    if principal.role != crate::engine::Role::Operator {
        return crate::server::error_response(403, "operator_required");
    }
    if request.target != "/api/implementation/plan-feedback" {
        return crate::server::error_response(400, "plan_feedback_query_invalid");
    }
    let body: PlanFeedbackHttpBody = match serde_json::from_slice(&request.body) {
        Ok(body) => body,
        Err(_) => return crate::server::error_response(400, "plan_feedback_invalid"),
    };
    if !crate::profile::identifier(&body.request_id) {
        return crate::server::error_response(400, "request_id_invalid");
    }
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    if let Err(response) = super::verdict::verify_latest_plan(
        database,
        &body.work_id,
        &body.plan_id,
        body.expected_revision,
    ) {
        return response;
    }
    let command = match super::edits::build_feedback_command(&body, &principal.id) {
        Ok(command) => command,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    super::edits::apply_plan_feedback(database, &body, &command, context)
}
