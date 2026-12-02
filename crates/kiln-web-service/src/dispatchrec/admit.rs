pub(super) struct AdmissionContext<'a> {
    pub(super) config: &'a super::RecoveryConfig,
    pub(super) database: &'a std::path::Path,
    pub(super) work: Option<&'a kiln_core::implementation::WorkLedger>,
    pub(super) ledger: &'a kiln_core::implementation::AttemptLedger,
    pub(super) attempt: &'a kiln_core::implementation::ImplementationAttempt,
}

pub(super) fn pinned_request_admitted(ctx: &AdmissionContext<'_>) -> bool {
    if ctx.config.request_bytes.is_empty() || ctx.database != ctx.config.profile.database.as_path()
    {
        return false;
    }
    let Some(binding) = ctx.attempt.dispatch_request_binding.as_ref() else {
        return false;
    };
    let Some(reservation) = ctx.attempt.dispatch.as_ref() else {
        return false;
    };
    let Some(plan) = ctx
        .ledger
        .dispatch_plan(&ctx.attempt.identity)
        .filter(|plan| plan.execution.is_none())
    else {
        return false;
    };
    let Some(work) = ctx.work.and_then(|work| {
        work.current().chain(work.superseded().iter()).find(|work| {
            work.identity()
                .is_ok_and(|identity| identity == ctx.attempt.work_identity)
        })
    }) else {
        return false;
    };
    binding.request_digest == ctx.config.request_digest
        && binding
            .validate_for(
                &ctx.attempt.identity,
                ctx.attempt.fence,
                &reservation.plan,
                &ctx.config.request_digest,
            )
            .is_ok()
        && kiln_core::implementation::admit_dispatch_plan(work, ctx.attempt, plan)
            .is_ok_and(|identity| identity == reservation.plan)
        && plan.provider_profile == reservation.provider_profile
        && kiln_adapter_lattice::admit_implementation_request(
            plan,
            reservation,
            ctx.attempt,
            &ctx.config.request,
        )
        .is_ok()
        && lattice_workflow_contract::validate_request(
            &ctx.config.profile.profile,
            &ctx.config.request,
        )
        .is_ok()
}

pub(super) fn recovery_admitted(ctx: &AdmissionContext<'_>, now_ms: u64) -> bool {
    pinned_request_admitted(ctx)
        && ctx
            .ledger
            .is_current(&ctx.attempt.identity, ctx.attempt.fence, now_ms)
        && matches!(
            ctx.attempt.phase,
            kiln_core::implementation::AttemptPhase::Claimed
                | kiln_core::implementation::AttemptPhase::Executing
        )
        && ctx.attempt.workflow.is_none()
        && ctx.ledger.dispatch_requires_recovery(&ctx.attempt.identity)
}

pub(super) fn exact_query(target: &str) -> Option<(kiln_core::types::ContentId, u64)> {
    let query = target.strip_prefix(super::ROUTE)?.strip_prefix('?')?;
    let (attempt, fence) = query.strip_prefix("attempt=")?.split_once("&fence=")?;
    if attempt.len() != blake3::OUT_LEN * 2
        || !attempt
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        || fence.is_empty()
        || fence.starts_with('0')
        || !fence.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some((
        kiln_core::types::ContentId::from_blake3_hex(attempt.to_owned()).ok()?,
        fence.parse::<u64>().ok().filter(|fence| *fence > 0)?,
    ))
}
