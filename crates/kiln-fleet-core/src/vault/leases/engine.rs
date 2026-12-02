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
    }
}

/// Articles still owed for claims whose mirror status is `Pending`.
pub fn pending_mirror_effects(
    registry: &super::FleetClaimRegistry,
    coordinator: &str,
) -> crate::types::CoreResult<alloc::vec::Vec<super::ClaimEffect>> {
    let mut effects = alloc::vec::Vec::with_capacity(registry.claims.len() * 2);
    for claim in registry.claims.values() {
        if claim.claim_mirror == super::MirrorStatus::Pending {
            effects.push(super::checks::claim_effect(claim, coordinator)?);
        }
        if claim.state != super::ClaimState::Open
            && claim.release_mirror == super::MirrorStatus::Pending
        {
            effects.extend(super::checks::release_effect(claim, coordinator)?);
        }
    }
    Ok(effects)
}

/// Deterministic claim identity over the scope subject, holder, grant time and fence.
pub fn claim_identity(
    scope: &crate::scope::FleetScope,
    holder: &super::FleetAgent,
    granted_ms: u64,
    fence: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    crate::support::push_field(&mut bytes, super::FLEET_CLAIM_SCHEMA, "claim.identity")?;
    crate::support::push_field(
        &mut bytes,
        &crate::scope::scope_subject(crate::scope::ClaimVerb::Claim, scope),
        "claim.identity",
    )?;
    crate::support::push_field(&mut bytes, &holder.tool, "claim.identity")?;
    crate::support::push_field(&mut bytes, &holder.host, "claim.identity")?;
    crate::support::push_field(&mut bytes, &holder.session, "claim.identity")?;
    bytes.extend_from_slice(&granted_ms.to_be_bytes());
    bytes.extend_from_slice(&fence.to_be_bytes());
    crate::support::content_identity(&bytes)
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
    if let Some(existing) = registry.live(now_ms).find(|claim| {
        claim.holder == request.holder && crate::scope::contains_scope(&claim.scope, &request.scope)
    }) {
        return Ok((
            registry.clone(),
            super::ClaimOutcome::Existing(existing.clone()),
            alloc::vec::Vec::new(),
        ));
    }
    if let Some(existing) = registry.live(now_ms).find(|claim| {
        claim.holder == request.holder && crate::scope::overlaps(&claim.scope, &request.scope)
    }) {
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
    if let Some(found) = find_conflict(registry, &request, context) {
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
    let identity = claim_identity(&request.scope, &request.holder, now_ms, fence)?;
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

pub(super) fn find_conflict(
    registry: &super::FleetClaimRegistry,
    request: &Acquisition,
    context: &super::ClaimContext<'_>,
) -> Option<super::ClaimConflict> {
    let now_ms = context.now_ms;
    if let Some(claim) = registry.live(now_ms).find(|claim| {
        claim.holder != request.holder && crate::scope::overlaps(&claim.scope, &request.scope)
    }) {
        return Some(super::ClaimConflict::Claim {
            identity: claim.identity.clone(),
            holder: claim.holder.label(),
            scope: claim.scope.text(),
        });
    }
    if let Some(active) = context.attempts.iter().find(|active| {
        request.attempt.as_ref() != Some(&active.attempt)
            && crate::scope::overlaps(&active.scope, &request.scope)
    }) {
        return Some(super::ClaimConflict::Attempt {
            attempt: active.attempt.clone(),
            scope: active.scope.text(),
        });
    }
    context
        .foreign
        .iter()
        .find(|foreign| {
            now_ms.saturating_sub(foreign.date_unix_ms) <= super::FOREIGN_CLAIM_STALE_MS
                && crate::scope::overlaps(&foreign.scope, &request.scope)
        })
        .map(|foreign| super::ClaimConflict::Foreign {
            message_id: foreign.message_id.clone(),
            author: foreign.author.clone(),
            scope: foreign.scope.text(),
        })
}
