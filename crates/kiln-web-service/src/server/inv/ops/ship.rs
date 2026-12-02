//! Publication preparation for verified implementation candidates.

pub(super) struct PreparePublicationInput<'a> {
    pub(super) action: &'a str,
    pub(super) database: &'a std::path::Path,
    pub(super) context: &'a crate::server::Context<'a>,
    pub(super) principal: &'a crate::access::Principal,
    pub(super) body: &'a super::gate::LifecycleActionBody,
    pub(super) resolved: &'a super::gate::ResolvedLifecycleContext,
    pub(super) enrollment: kiln_core::implementation::Enrollment,
}

struct PlanFieldOverrides {
    branch: String,
    base_branch: String,
    title: String,
    pr_body: String,
}

fn parse_optional_field(
    override_value: Option<&str>,
    max_bytes: usize,
    allow_newlines: bool,
    error_code: &'static str,
    fallback: impl FnOnce() -> String,
) -> Result<String, super::super::AdmissionFailure> {
    match override_value {
        Some(value) if super::gate::is_valid_optional_text(value, max_bytes, allow_newlines) => {
            Ok(value.to_owned())
        }
        Some(_) => Err((400, error_code)),
        None => Ok(fallback()),
    }
}

fn resolve_plan_fields(
    body: &super::gate::LifecycleActionBody,
    resolved: &super::gate::ResolvedLifecycleContext,
) -> Result<PlanFieldOverrides, super::super::AdmissionFailure> {
    let existing = resolved.attempt.publication.as_ref().map(|rec| &rec.plan);
    let branch = parse_optional_field(
        body.branch.as_deref(),
        kiln_core::implementation::MAX_BRANCH_BYTES,
        false,
        "lifecycle_branch_invalid",
        || {
            existing.map(|plan| plan.branch.clone()).unwrap_or_else(|| {
                kiln_core::implementation::branch_for(&body.work_id, &body.attempt_id)
            })
        },
    )?;
    let base_branch = parse_optional_field(
        body.base_branch.as_deref(),
        kiln_core::implementation::MAX_BRANCH_BYTES,
        false,
        "lifecycle_branch_invalid",
        || {
            existing
                .map(|plan| plan.base_branch.clone())
                .unwrap_or_else(|| "main".to_owned())
        },
    )?;
    let title = parse_optional_field(
        body.title.as_deref(),
        kiln_core::implementation::MAX_TITLE_BYTES,
        false,
        "lifecycle_title_invalid",
        || {
            existing
                .map(|plan| plan.title.clone())
                .unwrap_or_else(|| resolved.work.title.clone())
        },
    )?;
    let pr_body = parse_optional_field(
        body.body.as_deref(),
        kiln_core::implementation::MAX_BODY_BYTES,
        true,
        "lifecycle_body_invalid",
        || {
            existing
                .map(|plan| plan.body.clone())
                .unwrap_or_else(|| resolved.work.requested_outcome.clone())
        },
    )?;
    Ok(PlanFieldOverrides {
        branch,
        base_branch,
        title,
        pr_body,
    })
}

fn build_publication_plan<'a>(
    body: &super::gate::LifecycleActionBody,
    resolved: &'a super::gate::ResolvedLifecycleContext,
) -> Result<
    (
        &'a kiln_core::implementation::CandidateHandoff,
        &'a kiln_core::implementation::CandidateVerification,
        kiln_core::implementation::PublicationPlan,
    ),
    super::super::AdmissionFailure,
> {
    if resolved.attempt.phase != kiln_core::implementation::AttemptPhase::Verified {
        return Err((409, "lifecycle_publication_unverified"));
    }
    let Some(handoff) = resolved.attempt.handoff.as_ref() else {
        return Err((409, "lifecycle_publication_unverified"));
    };
    let Some(verification) = resolved.attempt.verification.as_ref() else {
        return Err((409, "lifecycle_publication_unverified"));
    };
    let Some(base) = handoff.base.clone() else {
        return Err((409, "lifecycle_handoff_base_missing"));
    };
    let handoff_id = kiln_core::implementation::admit_candidate_handoff(
        &resolved.work,
        &resolved.attempt,
        handoff,
    )
    .map_err(|_| (409, "lifecycle_publication_unverified"))?;
    let verification_id = kiln_core::implementation::admit_candidate_verification(
        &resolved.work,
        &resolved.attempt,
        handoff,
        verification,
    )
    .map_err(|_| (409, "lifecycle_publication_unverified"))?;
    let fields = resolve_plan_fields(body, resolved)?;
    let plan = kiln_core::implementation::PublicationPlan {
        schema: kiln_core::implementation::PUBLICATION_SCHEMA.to_owned(),
        work_identity: body.work_id.clone(),
        work_revision: resolved.work.revision,
        attempt: body.attempt_id.clone(),
        fence: body.fence,
        handoff: handoff_id,
        verification: verification_id,
        repository: resolved.work.repository.clone(),
        base,
        base_branch: fields.base_branch,
        candidate: resolved.candidate.clone(),
        tree: handoff.tree.clone(),
        branch: fields.branch,
        title: fields.title,
        body: fields.pr_body,
    };
    Ok((handoff, verification, plan))
}

fn map_prepare_publication_error(err: &str) -> crate::engine::ApiResponse {
    let mapping = [
        ("authority:", 403, "lifecycle_authority_absent"),
        (
            "implementation_publication_conflict",
            409,
            "lifecycle_publication_conflict",
        ),
        ("implementation_", 409, "lifecycle_publication_unverified"),
    ];
    for (needle, status, code) in mapping {
        if err.contains(needle) {
            return crate::server::error_response(status, code);
        }
    }
    crate::server::error_response(503, "implementation_work_unavailable")
}

pub(super) fn prepare_publication_action(
    input: &PreparePublicationInput<'_>,
) -> crate::engine::ApiResponse {
    let (handoff, verification, plan) = match build_publication_plan(input.body, input.resolved) {
        Ok(parts) => parts,
        Err((status, code)) => return crate::server::error_response(status, code),
    };
    let mut implementer = match kiln_implementer::Implementer::open_with_local_operator(
        input.database,
        input.enrollment.clone(),
        &input.principal.id,
    ) {
        Ok(implementer) => implementer,
        Err(_) => return crate::server::error_response(503, "implementation_work_unavailable"),
    };
    let Ok(now_ms) = crate::engine::host_time_ms() else {
        return crate::server::error_response(503, "clock_unavailable");
    };
    let is_already_recorded = input
        .resolved
        .attempt
        .publication
        .as_ref()
        .is_some_and(|rec| rec.plan == plan);
    let digest = match implementer.prepare_publication(
        &input.resolved.work,
        &input.body.attempt_id,
        input.body.fence,
        now_ms,
        handoff,
        verification,
        &plan,
    ) {
        Ok(digest) => digest,
        Err(err) => return map_prepare_publication_error(&err),
    };
    let publication = implementer
        .publication_record(&input.body.attempt_id)
        .ok()
        .flatten();
    if let Some(hub) = input.context.events {
        hub.wake_watcher();
    }
    super::super::json_ok(serde_json::json!({
        "schema": super::gate::LIFECYCLE_RESULT_SCHEMA,
        "action": input.action,
        "work_id": input.body.work_id,
        "attempt_id": input.body.attempt_id,
        "fence": input.body.fence,
        "candidate_identity": input.resolved.candidate,
        "publication_digest": digest,
        "publication": publication,
        "already_recorded": is_already_recorded,
        "request_id": input.body.request_id,
    }))
}
