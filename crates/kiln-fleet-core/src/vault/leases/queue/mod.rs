//! Touched-path reporting, waiter registration, and auto-carve sweeps.

pub(in super::super) mod extend;

const WAITER_SCHEMA: &str = "kiln.fleet-claim-waiter.v1";

pub(in super::super) struct TouchReport<'a> {
    pub(in super::super) identity: &'a crate::types::ContentId,
    pub(in super::super) fence: u64,
    pub(in super::super) files: &'a [alloc::string::String],
    pub(in super::super) pinned: &'a [alloc::string::String],
}

pub(in super::super) fn report_touched(
    registry: &super::FleetClaimRegistry,
    report: &TouchReport<'_>,
    now_ms: u64,
) -> crate::types::CoreResult<super::Decided> {
    let claim = super::checks::current_claim(registry, report.identity, report.fence)?;
    if claim.expires_ms <= now_ms {
        return Err(super::checks::stale("claim lease has already expired"));
    }
    let mut updated = claim.clone();
    for raw in report.files {
        let norm = super::checks::validate_relative_path(raw, "fleet_claim_touched", "files")?;
        if updated.scope.is_whole_repo()
            && super::checks::is_path_protected_by(&updated.carved_units, &norm)
        {
            return Err(crate::support::refusal(
                "fleet_claim_carved",
                "files",
                "path was already carved from this whole-repository claim",
            ));
        }
        if !updated.touched.contains(&norm) {
            updated.touched.push(norm);
        }
    }
    if updated.touched.len() > super::MAX_TOUCHED_PATHS_PER_CLAIM {
        return Err(crate::support::refusal(
            "fleet_claim_touched_limit",
            "files",
            "touched paths exceed maximum per-claim bound",
        ));
    }
    for raw in report.pinned {
        let norm = super::checks::validate_relative_path(raw, "fleet_claim_pinned", "pinned")?;
        if updated.scope.is_whole_repo()
            && super::checks::is_path_protected_by(&updated.carved_units, &norm)
        {
            return Err(crate::support::refusal(
                "fleet_claim_carved",
                "pinned",
                "path was already carved from this whole-repository claim",
            ));
        }
        if !updated.pinned.contains(&norm) {
            updated.pinned.push(norm);
        }
    }
    if updated.pinned.len() > super::MAX_SCOPES_PER_CLAIM {
        return Err(crate::support::refusal(
            "fleet_claim_pinned_limit",
            "pinned",
            "pinned units exceed maximum scope bound",
        ));
    }
    updated.last_heartbeat_ms = Some(now_ms);
    updated.orphaned_since_ms = None;
    let mut next = registry.clone();
    next.claims.insert(report.identity.clone(), updated.clone());
    Ok((
        next,
        super::ClaimOutcome::Touched(updated),
        alloc::vec::Vec::new(),
    ))
}

pub(in super::super) fn register_waiter(
    registry: &super::FleetClaimRegistry,
    claim_identity: &crate::types::ContentId,
    waiter: super::FleetAgent,
    requested_scope: crate::scope::FleetScope,
    now_ms: u64,
) -> crate::types::CoreResult<super::Decided> {
    waiter.validate()?;
    requested_scope.validate()?;
    let claim = registry
        .claims
        .get(claim_identity)
        .ok_or_else(super::checks::unknown_claim)?;
    if !claim.is_live(now_ms) {
        return Err(super::checks::stale("claim is not live"));
    }
    if claim.holder == waiter {
        return Err(crate::support::refusal(
            "fleet_claim_waiter",
            "waiter",
            "holder cannot register a waiter on its own claim",
        ));
    }
    if !claim.overlaps_scope(&requested_scope) {
        return Err(crate::support::refusal(
            "fleet_claim_waiter",
            "requested_scope",
            "requested scope does not overlap the target claim",
        ));
    }
    if let Some(existing) = registry.waiters.iter().find(|entry| {
        entry.claim_identity == *claim_identity
            && entry.waiter == waiter
            && entry.requested_scope == requested_scope
    }) {
        return Ok((
            registry.clone(),
            super::ClaimOutcome::WaiterRegistered(existing.clone()),
            alloc::vec::Vec::new(),
        ));
    }
    if registry.waiters.len() >= super::MAX_CLAIM_WAITERS {
        return Err(crate::support::refusal(
            "fleet_claim_waiter_limit",
            "waiters",
            "registered claim waiters reached their bound",
        ));
    }
    mint_waiter(registry, claim, waiter, requested_scope, now_ms)
}

fn mint_waiter(
    registry: &super::FleetClaimRegistry,
    claim: &super::FleetClaim,
    waiter: super::FleetAgent,
    requested_scope: crate::scope::FleetScope,
    now_ms: u64,
) -> crate::types::CoreResult<super::Decided> {
    let auto_carve_at_ms = now_ms
        .checked_add(super::AUTO_CARVE_GRACE_MS)
        .ok_or_else(|| {
            crate::support::refusal(
                "fleet_claim_lease",
                "auto_carve_at_ms",
                "waiter auto-carve deadline overflows the clock",
            )
        })?;
    let id = waiter_identity(&claim.identity, &waiter, &requested_scope, now_ms)?;
    let entry = super::ClaimWaiter {
        id,
        claim_identity: claim.identity.clone(),
        waiter: waiter.clone(),
        requested_scope: requested_scope.clone(),
        requested_at_ms: now_ms,
        auto_carve_at_ms,
    };
    let effect = super::ClaimEffect::WaiterPing {
        claim_identity: claim.identity.clone(),
        holder: claim.holder.clone(),
        waiter,
        requested_scope,
        auto_carve_at_ms,
    };
    let mut next = registry.clone();
    next.waiters.push(entry.clone());
    Ok((
        next,
        super::ClaimOutcome::WaiterRegistered(entry),
        alloc::vec![effect],
    ))
}

pub(in super::super) fn has_blocking_waiter(
    registry: &super::FleetClaimRegistry,
    claim: &super::FleetClaim,
) -> bool {
    registry.waiters.iter().any(|waiter| {
        if waiter.claim_identity != claim.identity {
            return false;
        }
        match &waiter.requested_scope.path {
            crate::scope::ScopePath::Whole => claim.touched.is_empty(),
            crate::scope::ScopePath::Path(path) => {
                !super::checks::is_path_protected_by(&claim.touched, path)
            }
        }
    })
}

pub(in super::super) fn sweep_waiters(
    next: &mut super::FleetClaimRegistry,
    now_ms: u64,
) -> crate::types::CoreResult<alloc::vec::Vec<super::ClaimEffect>> {
    let mut effects = alloc::vec::Vec::with_capacity(next.waiters.len());
    let mut remaining = alloc::vec::Vec::with_capacity(next.waiters.len());
    let existing = core::mem::take(&mut next.waiters);
    for waiter in existing {
        let Some(live_and_whole) = next
            .claims
            .get(&waiter.claim_identity)
            .filter(|claim| claim.is_live(now_ms))
            .map(|claim| claim.scope.is_whole_repo())
        else {
            continue;
        };
        if now_ms >= waiter.auto_carve_at_ms && live_and_whole {
            if let crate::scope::ScopePath::Path(unit) = &waiter.requested_scope.path {
                // Never auto-carve a unit the holder actively touched during the grace window.
                let protected_or_present = next.claims.get(&waiter.claim_identity).map(|claim| {
                    (
                        super::checks::is_path_protected_by(&claim.touched, unit),
                        claim.carved_units.contains(unit),
                    )
                });
                let Some((is_protected, already_carved)) = protected_or_present else {
                    continue;
                };
                if is_protected {
                    continue;
                }
                let bumped_fence = if !already_carved {
                    let new_fence = next.next_fence;
                    next.next_fence = new_fence.checked_add(1).ok_or_else(|| {
                        crate::support::refusal(
                            "fleet_claim_fence",
                            "next_fence",
                            "fleet claim fences are exhausted",
                        )
                    })?;
                    Some(new_fence)
                } else {
                    None
                };
                if let Some(claim) = next.claims.get_mut(&waiter.claim_identity) {
                    if !already_carved {
                        claim.carved_units.push(unit.clone());
                    }
                    if let Some(new_fence) = bumped_fence {
                        claim.fence = new_fence;
                    }
                    effects.push(super::ClaimEffect::CarveNotice {
                        claim_identity: claim.identity.clone(),
                        holder: claim.holder.clone(),
                        carved_units: alloc::vec![unit.clone()],
                        requester: waiter.waiter,
                    });
                }
            }
            continue;
        }
        remaining.push(waiter);
    }
    next.waiters = remaining;
    Ok(effects)
}

fn waiter_identity(
    claim_identity: &crate::types::ContentId,
    waiter: &super::FleetAgent,
    requested_scope: &crate::scope::FleetScope,
    requested_at_ms: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let scope_text = requested_scope.text();
    crate::support::encode_timestamped_identity(
        &[
            WAITER_SCHEMA,
            claim_identity.as_str(),
            &waiter.tool,
            &waiter.host,
            &waiter.session,
            &scope_text,
        ],
        requested_at_ms,
        "waiter.id",
    )
}
