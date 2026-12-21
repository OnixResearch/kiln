pub(super) struct Acquisition {
    pub(super) scope: crate::scope::FleetScope,
    pub(super) holder: super::FleetAgent,
    pub(super) purpose: alloc::string::String,
    pub(super) lease_ms: u64,
    pub(super) attempt: Option<crate::types::ContentId>,
}

// r[impl kiln.fleet.claims] r[impl kiln.fleet.mirror]
/// Decide one claim command.
pub fn decide(
    registry: &super::FleetClaimRegistry,
    command: super::ClaimCommand,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    match command {
        super::ClaimCommand::Acquire {
            scope,
            holder,
            purpose,
            lease_ms,
            attempt,
        } => acquire(
            registry,
            Acquisition {
                scope,
                holder,
                purpose,
                lease_ms,
                attempt,
            },
            context,
        ),
        super::ClaimCommand::AcquireSet {
            scopes,
            holder,
            purpose,
            lease_ms,
            attempt,
            force_whole,
            whole_reason,
            pinned,
            known_units,
            holder_pid,
            rex_block_id,
        } => super::batch::acquire_set(
            registry,
            super::batch::AcquireSetRequest {
                scopes,
                holder,
                purpose,
                lease_ms,
                attempt,
                force_whole,
                whole_reason,
                pinned,
                known_units,
                holder_pid,
                rex_block_id,
            },
            context,
        ),
        super::ClaimCommand::ReportTouched {
            identity,
            fence,
            files,
            pinned,
        } => super::queue::report_touched(
            registry,
            &super::queue::TouchReport {
                identity: &identity,
                fence,
                files: &files,
                pinned: &pinned,
            },
            context.now_ms,
        ),
        super::ClaimCommand::ReportLiveness {
            host,
            live_pids,
            live_rex_blocks,
            grace_ms,
        } => super::liveness::evaluate_liveness(
            registry,
            &super::liveness::LivenessReport {
                host: &host,
                live_pids: &live_pids,
                live_rex_blocks: &live_rex_blocks,
                grace_ms,
            },
            context,
        ),
        other @ (super::ClaimCommand::RegisterWaiter { .. }
        | super::ClaimCommand::Renew { .. }
        | super::ClaimCommand::Release { .. }
        | super::ClaimCommand::Widen { .. }
        | super::ClaimCommand::Narrow { .. }
        | super::ClaimCommand::Sweep
        | super::ClaimCommand::MirrorObserved { .. }) => decide_lifecycle(registry, other, context),
    }
}

fn decide_lifecycle(
    registry: &super::FleetClaimRegistry,
    command: super::ClaimCommand,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    match command {
        super::ClaimCommand::RegisterWaiter {
            claim_identity,
            waiter,
            requested_scope,
        } => super::queue::register_waiter(
            registry,
            &claim_identity,
            waiter,
            requested_scope,
            context.now_ms,
        ),
        super::ClaimCommand::Renew {
            identity,
            fence,
            lease_ms,
        } => super::ops::renew(registry, &identity, fence, lease_ms, context.now_ms),
        super::ClaimCommand::Release {
            identity,
            fence,
            note,
        } => super::ops::release(registry, &identity, fence, note, context),
        super::ClaimCommand::Widen {
            identity,
            fence,
            new_scope,
            lease_ms,
        } => super::resize::widen(
            registry,
            super::resize::WidenRequest {
                identity: &identity,
                fence,
                new_scope,
                lease_ms,
                force_whole: false,
                whole_reason: None,
            },
            context,
        ),
        super::ClaimCommand::Narrow {
            identity,
            fence,
            new_scope,
        } => super::resize::narrow(registry, &identity, fence, new_scope, context),
        super::ClaimCommand::Sweep => super::ops::sweep(registry, context),
        super::ClaimCommand::MirrorObserved {
            identity,
            release,
            status,
        } => super::ops::mirror_observed(registry, &identity, release, status),
        super::ClaimCommand::Acquire { .. }
        | super::ClaimCommand::AcquireSet { .. }
        | super::ClaimCommand::ReportTouched { .. }
        | super::ClaimCommand::ReportLiveness { .. } => Err(crate::support::refusal(
            "fleet_claim_dispatch",
            "command",
            "command is handled by decide",
        )),
    }
}

fn validate_acquisition(request: &Acquisition) -> crate::types::CoreResult<()> {
    request.scope.validate()?;
    request.holder.validate()?;
    if !crate::support::bounded_line(&request.purpose, super::MAX_PURPOSE_BYTES) {
        return Err(crate::support::refusal(
            "fleet_claim_purpose",
            "purpose",
            "purpose is empty, oversized or contains a control character",
        ));
    }
    super::checks::admit_lease_for(&request.scope, request.lease_ms)?;
    if let Some(attempt) = &request.attempt {
        attempt.validate()?;
    }
    Ok(())
}

fn acquire(
    registry: &super::FleetClaimRegistry,
    request: Acquisition,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    let now_ms = context.now_ms;
    validate_acquisition(&request)?;
    if let Some(existing) = registry
        .live(now_ms)
        .find(|claim| claim.holder == request.holder && claim.covers_scope(&request.scope))
    {
        return Ok((
            registry.clone(),
            super::ClaimOutcome::Existing(existing.clone()),
            alloc::vec::Vec::new(),
        ));
    }
    if let Some(existing) = registry
        .live(now_ms)
        .find(|claim| claim.holder == request.holder && claim.overlaps_scope(&request.scope))
    {
        return Err(crate::support::refusal(
            "fleet_claim_overclaim",
            "scope",
            &alloc::format!(
                "holder already holds narrower overlapping claim {} (fence {}); acquire a disjoint path or use explicit Widen",
                existing.scope.text(),
                existing.fence
            ),
        ));
    }
    if let Some(found) = super::checks::find_conflict(registry, &request, context) {
        return Ok((
            registry.clone(),
            super::ClaimOutcome::Conflict(found),
            alloc::vec::Vec::new(),
        ));
    }
    super::checks::admit_holder_bounds(registry, &request.holder, &request.scope, None, now_ms)?;
    if registry.live(now_ms).count() >= super::MAX_OPEN_FLEET_CLAIMS {
        return Err(crate::support::refusal(
            "fleet_claim_limit",
            "claims",
            "open fleet claims reached their bound",
        ));
    }
    mint_acquired_claim(registry, request, context)
}

fn mint_acquired_claim(
    registry: &super::FleetClaimRegistry,
    request: Acquisition,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    let now_ms = context.now_ms;
    let fence = registry.next_fence;
    let next_fence = fence.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_fence",
            "next_fence",
            "fleet claim fences are exhausted",
        )
    })?;
    let expires_ms = now_ms.checked_add(request.lease_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            "claim lease overflows the clock",
        )
    })?;
    let identity = super::ops::claim_identity(&request.scope, &request.holder, now_ms, fence)?;
    if registry.claims.contains_key(&identity) {
        return Err(crate::support::refusal(
            "fleet_claim_identity",
            "claim.identity",
            "claim identity already exists",
        ));
    }
    let claim = super::FleetClaim {
        identity: identity.clone(),
        scope: request.scope,
        extra_scopes: alloc::vec::Vec::new(),
        holder: request.holder,
        purpose: request.purpose,
        fence,
        initial_fence: Some(fence),
        granted_ms: now_ms,
        expires_ms,
        state: super::ClaimState::Open,
        attempt: request.attempt,
        claim_mirror: super::MirrorStatus::Pending,
        release_mirror: super::MirrorStatus::Pending,
        touched: alloc::vec::Vec::new(),
        pinned: alloc::vec::Vec::new(),
        carved_units: alloc::vec::Vec::new(),
        renew_count: 0,
        whole_reason: None,
        holder_pid: None,
        rex_block_id: None,
        last_heartbeat_ms: None,
        orphaned_since_ms: None,
    };
    let effect = super::checks::claim_effect(&claim, context.coordinator)?;
    let mut next = registry.clone();
    next.next_fence = next_fence;
    next.claims.insert(identity, claim.clone());
    Ok((
        next,
        super::ClaimOutcome::Granted(claim),
        alloc::vec![effect],
    ))
}
