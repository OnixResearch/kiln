//! Lifecycle action request validation, candidate verification, and dispatch.

pub(super) const LIFECYCLE_RESULT_SCHEMA: &str = "kiln.implementation-lifecycle-result.v1";
const MAX_CANDIDATE_TEXT_BYTES: usize = 256;

#[derive(serde::Deserialize)]
#[serde(untagged)]
pub(super) enum CandidateIdentityInput {
    External(kiln_core::types::ExternalRef),
    Text(String),
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LifecycleActionBody {
    pub(super) work_id: kiln_core::types::ContentId,
    pub(super) attempt_id: kiln_core::types::ContentId,
    pub(super) fence: u64,
    pub(super) candidate_identity: CandidateIdentityInput,
    pub(super) reason: String,
    pub(super) request_id: String,
    #[serde(default = "super::super::no_value")]
    pub(super) branch: Option<String>,
    #[serde(default = "super::super::no_value")]
    pub(super) base_branch: Option<String>,
    #[serde(default = "super::super::no_value")]
    pub(super) title: Option<String>,
    #[serde(default = "super::super::no_value")]
    pub(super) body: Option<String>,
}

pub(super) struct ResolvedLifecycleContext {
    pub(super) work: kiln_core::implementation::ImplementationWork,
    pub(super) attempt: kiln_core::implementation::ImplementationAttempt,
    pub(super) candidate: kiln_core::types::ExternalRef,
}

fn candidate_matches(
    input: &CandidateIdentityInput,
    expected: &kiln_core::types::ExternalRef,
) -> bool {
    match input {
        CandidateIdentityInput::External(ext) => ext == expected,
        CandidateIdentityInput::Text(raw) => {
            raw == expected.native_id.as_str()
                || raw
                    == &format!(
                        "{}:{}:{}",
                        expected.provider_namespace.as_str(),
                        expected.native_kind.as_str(),
                        expected.native_id.as_str()
                    )
        }
    }
}

fn is_valid_candidate_input(input: &CandidateIdentityInput) -> bool {
    match input {
        CandidateIdentityInput::External(ext) => ext.validate().is_ok(),
        CandidateIdentityInput::Text(raw) => {
            !raw.trim().is_empty()
                && raw.len() <= MAX_CANDIDATE_TEXT_BYTES
                && !raw.chars().any(char::is_control)
        }
    }
}

pub(super) fn is_valid_optional_text(value: &str, max_bytes: usize, allow_newlines: bool) -> bool {
    !value.trim().is_empty()
        && value.len() <= max_bytes
        && !value
            .chars()
            .any(|ch| ch.is_control() && (!allow_newlines || ch != '\n'))
}

fn validate_lifecycle_request<'a>(
    request: &'a crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> Result<(&'a str, LifecycleActionBody), super::super::AdmissionFailure> {
    if principal.role != crate::engine::Role::Operator {
        return Err((403, "operator_required"));
    }
    if request.method != "POST" {
        return Err((405, "lifecycle_method_denied"));
    }
    if request.target.contains('?') {
        return Err((400, "lifecycle_query_invalid"));
    }
    let Some(action) = request
        .target
        .strip_prefix("/api/implementation/lifecycle/")
    else {
        return Err((404, "lifecycle_action_unknown"));
    };
    if !matches!(
        action,
        "prepare-publication" | "publish" | "recover-integration" | "close-source"
    ) {
        return Err((404, "lifecycle_action_unknown"));
    }
    let body: LifecycleActionBody =
        serde_json::from_slice(&request.body).map_err(|_| (400, "lifecycle_invalid"))?;
    if !crate::profile::identifier(&body.request_id) {
        return Err((400, "request_id_invalid"));
    }
    if !super::super::is_valid_reason(&body.reason) {
        return Err((400, "lifecycle_reason_invalid"));
    }
    if body.fence == 0 {
        return Err((400, "lifecycle_fence_invalid"));
    }
    if !is_valid_candidate_input(&body.candidate_identity) {
        return Err((400, "lifecycle_candidate_invalid"));
    }
    if context.profile.restricted_projection {
        return Err((403, "lifecycle_authority_absent"));
    }
    Ok((action, body))
}

fn resolve_current_work(
    work_ledger: Option<&kiln_core::implementation::WorkLedger>,
    work_id: &kiln_core::types::ContentId,
) -> Result<kiln_core::implementation::ImplementationWork, crate::engine::ApiResponse> {
    let Some(ledger) = work_ledger else {
        return Err(crate::server::error_response(404, "lifecycle_work_missing"));
    };
    if let Some(current) = ledger
        .current()
        .find(|item| item.identity().is_ok_and(|id| &id == work_id))
    {
        return Ok(current.clone());
    }
    if ledger
        .superseded()
        .iter()
        .any(|item| item.identity().is_ok_and(|id| &id == work_id))
    {
        return Err(crate::server::error_response(409, "lifecycle_work_stale"));
    }
    Err(crate::server::error_response(404, "lifecycle_work_missing"))
}

fn verify_attempt_candidate(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    body: &LifecycleActionBody,
) -> Result<kiln_core::types::ExternalRef, crate::engine::ApiResponse> {
    if attempt.work_identity != body.work_id {
        return Err(crate::server::error_response(
            409,
            "lifecycle_work_mismatch",
        ));
    }
    if attempt.fence != body.fence {
        return Err(crate::server::error_response(
            409,
            "lifecycle_fence_mismatch",
        ));
    }
    if attempt.superseded_by.is_some()
        || attempt.phase == kiln_core::implementation::AttemptPhase::Superseded
    {
        return Err(crate::server::error_response(
            409,
            "lifecycle_attempt_superseded",
        ));
    }
    let Some(attempt_candidate) = attempt
        .publication
        .as_ref()
        .map(|pub_rec| &pub_rec.plan.candidate)
        .or_else(|| attempt.verification.as_ref().map(|ver| &ver.candidate))
        .or(attempt.candidate.as_ref())
    else {
        return Err(crate::server::error_response(
            409,
            "lifecycle_candidate_missing",
        ));
    };
    if !candidate_matches(&body.candidate_identity, attempt_candidate)
        || attempt
            .verification
            .as_ref()
            .is_some_and(|ver| &ver.candidate != attempt_candidate)
        || attempt
            .handoff
            .as_ref()
            .is_some_and(|hand| &hand.candidate != attempt_candidate)
    {
        return Err(super::super::json_error_with(
            409,
            serde_json::json!({
                "code": "lifecycle_candidate_mismatch",
                "message": "Candidate identity does not match the current verified attempt candidate.",
                "actual_candidate": attempt_candidate,
            }),
        ));
    }
    Ok(attempt_candidate.clone())
}

fn load_lifecycle_context(
    database: &std::path::Path,
    body: &LifecycleActionBody,
) -> Result<ResolvedLifecycleContext, crate::engine::ApiResponse> {
    let (work_ledger, attempt_ledger) =
        kiln_implementer::observation::ImplementationObservation::open(database)
            .and_then(|obs| obs.dispatch_recovery_ledgers())
            .map_err(|_| crate::server::error_response(503, "implementation_work_unavailable"))?;
    let work = resolve_current_work(work_ledger.as_ref(), &body.work_id)?;
    let Some(attempt_ledger) = attempt_ledger else {
        return Err(crate::server::error_response(
            404,
            "lifecycle_attempt_missing",
        ));
    };
    let Some(attempt) = attempt_ledger.get(&body.attempt_id) else {
        return Err(crate::server::error_response(
            404,
            "lifecycle_attempt_missing",
        ));
    };
    let candidate = verify_attempt_candidate(attempt, body)?;
    Ok(ResolvedLifecycleContext {
        work,
        attempt: attempt.clone(),
        candidate,
    })
}

// r[impl kiln.cairn.gate_passport_surface]
pub(crate) fn lifecycle_action_response(
    request: &crate::server::Request,
    context: &crate::server::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let (action, body) = match validate_lifecycle_request(request, context, principal) {
        Ok(parsed) => parsed,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let Some(database) = context.implementation_work else {
        return crate::server::error_response(503, "implementation_work_not_configured");
    };
    let resolved = match load_lifecycle_context(database, &body) {
        Ok(resolved) => resolved,
        Err(response) => return response,
    };
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from([resolved.work.repository.clone()]),
        actors: std::collections::BTreeSet::from([
            resolved.work.actor.clone(),
            principal.id.clone(),
        ]),
    };
    if action == "prepare-publication" {
        return super::ship::prepare_publication_action(&super::ship::PreparePublicationInput {
            action,
            database,
            context,
            principal,
            body: &body,
            resolved: &resolved,
            enrollment,
        });
    }
    let Some(publication) = resolved.attempt.publication.as_ref() else {
        return crate::server::error_response(409, "lifecycle_publication_not_prepared");
    };
    let mut implementer = match kiln_implementer::Implementer::open(database, enrollment) {
        Ok(implementer) => implementer,
        Err(_) => return crate::server::error_response(503, "implementation_work_unavailable"),
    };
    if let Some(response) = super::reply::idempotent_lifecycle_readback(
        action,
        &body,
        &resolved.candidate,
        publication,
        &mut implementer,
    ) {
        return response;
    }
    super::reply::provider_mutation_denied(action, database, &body, &resolved.candidate)
}
