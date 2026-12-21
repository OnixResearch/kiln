//! Atomic multi-scope claim acquisition, idempotent same-session widening, and auto-carving.

mod admit;
mod blend;
mod trim;

pub(in super::super) struct AcquireSetRequest {
    pub(in super::super) scopes: alloc::vec::Vec<crate::scope::FleetScope>,
    pub(in super::super) holder: super::FleetAgent,
    pub(in super::super) purpose: alloc::string::String,
    pub(in super::super) lease_ms: u64,
    pub(in super::super) attempt: Option<crate::types::ContentId>,
    pub(in super::super) force_whole: bool,
    pub(in super::super) whole_reason: Option<alloc::string::String>,
    pub(in super::super) pinned: alloc::vec::Vec<alloc::string::String>,
    pub(in super::super) known_units: alloc::vec::Vec<alloc::string::String>,
    pub(in super::super) holder_pid: Option<u32>,
    pub(in super::super) rex_block_id: Option<alloc::string::String>,
}

pub(super) struct NormalizedSet {
    pub(super) scopes: alloc::vec::Vec<crate::scope::FleetScope>,
    pub(super) pinned: alloc::vec::Vec<alloc::string::String>,
    pub(super) whole_reason: Option<alloc::string::String>,
}

pub(in super::super) fn acquire_set(
    registry: &super::FleetClaimRegistry,
    req: AcquireSetRequest,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    let norm = admit::validate_request(&req)?;
    let now_ms = context.now_ms;
    let first_scope = norm
        .scopes
        .first()
        .ok_or_else(|| {
            crate::support::refusal("fleet_claim_scopes", "scopes", "scopes must not be empty")
        })?
        .clone();
    if req.attempt.is_none()
        && let Some(existing) = registry.live(now_ms).find(|claim| {
            claim.holder == req.holder
                && claim.attempt.is_none()
                && claim.scope.target == first_scope.target
        })
    {
        return blend::widen_existing(registry, existing, &req, norm, context);
    }
    if let Some(existing) = check_own_claims(registry, &req.holder, &norm.scopes, now_ms)? {
        return Ok((
            registry.clone(),
            super::ClaimOutcome::Existing(existing),
            alloc::vec::Vec::new(),
        ));
    }
    let carves = match trim::resolve_conflicts(
        registry,
        &norm.scopes,
        &req.holder,
        req.attempt.as_ref(),
        context,
    ) {
        trim::ConflictCheck::Conflict(found) => {
            return Ok((
                registry.clone(),
                super::ClaimOutcome::Conflict(found),
                alloc::vec::Vec::new(),
            ));
        }
        trim::ConflictCheck::Ready(carves) => carves,
    };
    super::checks::admit_holder_bounds(registry, &req.holder, &first_scope, None, now_ms)?;
    if registry.live(now_ms).count() >= super::MAX_OPEN_FLEET_CLAIMS {
        return Err(crate::support::refusal(
            "fleet_claim_limit",
            "claims",
            "open fleet claims reached their bound",
        ));
    }
    mint_set(registry, req, norm, carves, context)
}

fn check_own_claims(
    registry: &super::FleetClaimRegistry,
    holder: &super::FleetAgent,
    scopes: &[crate::scope::FleetScope],
    now_ms: u64,
) -> crate::types::CoreResult<Option<super::FleetClaim>> {
    if let Some(existing) = registry
        .live(now_ms)
        .find(|claim| claim.holder == *holder && scopes.iter().all(|s| claim.covers_scope(s)))
    {
        return Ok(Some(existing.clone()));
    }
    if let Some(existing) = registry
        .live(now_ms)
        .find(|claim| claim.holder == *holder && scopes.iter().any(|s| claim.overlaps_scope(s)))
    {
        return Err(crate::support::refusal(
            "fleet_claim_overclaim",
            "scopes",
            &alloc::format!(
                "holder already holds overlapping claim {} (fence {}); acquire disjoint scopes or widen explicitly",
                existing.scope.text(),
                existing.fence
            ),
        ));
    }
    Ok(None)
}

fn mint_set(
    registry: &super::FleetClaimRegistry,
    req: AcquireSetRequest,
    norm: NormalizedSet,
    carves: trim::CarvePlan,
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
    let expires_ms = now_ms.checked_add(req.lease_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            "claim lease overflows the clock",
        )
    })?;
    let mut scopes_iter = norm.scopes.into_iter();
    let primary = scopes_iter.next().ok_or_else(|| {
        crate::support::refusal("fleet_claim_scopes", "scopes", "scopes must not be empty")
    })?;
    let extra_scopes: alloc::vec::Vec<crate::scope::FleetScope> = scopes_iter.collect();
    let identity = super::ops::claim_identity(&primary, &req.holder, now_ms, fence)?;
    if registry.claims.contains_key(&identity) {
        return Err(crate::support::refusal(
            "fleet_claim_identity",
            "claim.identity",
            "claim identity already exists",
        ));
    }
    let has_liveness = req.holder_pid.is_some() || req.rex_block_id.is_some();
    let claim = super::FleetClaim {
        identity: identity.clone(),
        scope: primary,
        extra_scopes,
        holder: req.holder.clone(),
        purpose: req.purpose,
        fence,
        initial_fence: Some(fence),
        granted_ms: now_ms,
        expires_ms,
        state: super::ClaimState::Open,
        attempt: req.attempt,
        claim_mirror: super::MirrorStatus::Pending,
        release_mirror: super::MirrorStatus::Pending,
        touched: alloc::vec::Vec::new(),
        pinned: norm.pinned,
        carved_units: alloc::vec::Vec::new(),
        renew_count: 0,
        whole_reason: norm.whole_reason,
        holder_pid: req.holder_pid,
        rex_block_id: req.rex_block_id,
        last_heartbeat_ms: has_liveness.then_some(now_ms),
        orphaned_since_ms: None,
    };
    let post = super::checks::claim_effect(&claim, context.coordinator)?;
    let mut next = registry.clone();
    next.next_fence = next_fence;
    let mut effects = trim::apply_carves(&mut next, carves, &req.holder)?;
    effects.push(post);
    next.claims.insert(identity, claim.clone());
    Ok((next, super::ClaimOutcome::Granted(claim), effects))
}
