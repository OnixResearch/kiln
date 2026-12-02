pub(super) struct RecoverInput<'a> {
    pub(super) config: &'a super::RecoveryConfig,
    pub(super) database: &'a std::path::Path,
    pub(super) identity: &'a kiln_core::types::ContentId,
    pub(super) fence: u64,
    pub(super) work: &'a kiln_core::types::ContentId,
    pub(super) plan: &'a kiln_core::types::ContentId,
}

pub(super) fn unknown(
    identity: &kiln_core::types::ContentId,
    fence: u64,
    work: &kiln_core::types::ContentId,
) -> crate::engine::ApiResponse {
    super::json_response(
        503,
        serde_json::json!({
            "schema": super::RESULT_SCHEMA,
            "attempt": identity,
            "fence": fence,
            "work_identity": work,
            "outcome": "unknown",
            "code": "dispatch_recovery_unknown",
        }),
    )
}

fn is_dispatch_record_eligible(
    owner: &mut kiln_implementer::Implementer,
    input: &RecoverInput<'_>,
) -> bool {
    owner.dispatch_record(input.identity).is_ok_and(|record| {
        record.is_some_and(|record| {
            record.transport_started
                && record.launch.is_none()
                && record.request.is_none()
                && record.attempt.fence == input.fence
                && &record.attempt.work_identity == input.work
                && record
                    .attempt
                    .dispatch
                    .as_ref()
                    .is_some_and(|reservation| &reservation.plan == input.plan)
                && record
                    .attempt
                    .dispatch_request_binding
                    .as_ref()
                    .is_some_and(|seal| {
                        seal.validate_for(
                            input.identity,
                            input.fence,
                            input.plan,
                            &input.config.request_digest,
                        )
                        .is_ok()
                    })
                && record.attempt.workflow.is_none()
        })
    })
}

fn recover_via_transport(input: &RecoverInput<'_>) -> Option<kiln_core::types::ExternalRef> {
    let mut transport = kiln_adapter_lattice::UnixWorkflowExchange::new(
        input.config.profile.socket_path.clone(),
        input.config.profile.transport_profile.clone(),
        input.config.profile.profile.clone(),
        input.config.profile.maximum_records,
    )
    .ok()?;
    let accepted = kiln_adapter_lattice::recover_implementation_request(
        &mut transport,
        &input.config.profile.profile,
        &input.config.request,
    )
    .ok()?;
    kiln_core::types::ExternalRef::new("lattice", "workflow", accepted.execution_identity.as_str())
        .ok()
}

pub(super) fn recover_original(input: &RecoverInput<'_>) -> crate::engine::ApiResponse {
    let mut owner = match kiln_implementer::Implementer::open(
        input.database,
        input.config.profile.enrollment.clone(),
    ) {
        Ok(owner) => owner,
        Err(_) => return unknown(input.identity, input.fence, input.work),
    };
    if owner
        .select_local_operator(input.config.profile.local_operator.clone())
        .is_err()
    {
        return unknown(input.identity, input.fence, input.work);
    }
    if owner
        .authorize_current(
            input.identity,
            input.fence,
            kiln_implementer::current_unix_ms(),
        )
        .is_err()
        || !is_dispatch_record_eligible(&mut owner, input)
    {
        return super::error(409, "dispatch_recovery_not_admitted");
    }
    let Some(workflow) = recover_via_transport(input) else {
        return unknown(input.identity, input.fence, input.work);
    };
    let now_ms = kiln_implementer::current_unix_ms();
    if owner
        .start_execution(input.identity, input.fence, now_ms, &workflow)
        .is_err()
        || owner
            .admission_execution_observed(input.identity, input.fence, now_ms)
            .is_err()
    {
        return unknown(input.identity, input.fence, input.work);
    }
    super::json_response(
        200,
        serde_json::json!({
            "schema": super::RESULT_SCHEMA,
            "attempt": input.identity,
            "fence": input.fence,
            "work_identity": input.work,
            "outcome": "accepted",
            "workflow": workflow,
        }),
    )
}
