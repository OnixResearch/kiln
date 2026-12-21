//! Idempotent same-session widening under an existing fence.

pub(super) fn widen_existing(
    registry: &super::super::FleetClaimRegistry,
    existing: &super::super::FleetClaim,
    req: &super::AcquireSetRequest,
    norm: super::NormalizedSet,
    context: &super::super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::super::Decided> {
    let added_scopes: alloc::vec::Vec<crate::scope::FleetScope> = norm
        .scopes
        .into_iter()
        .filter(|scope| !existing.covers_scope(scope))
        .collect();
    let added_pinned: alloc::vec::Vec<alloc::string::String> = norm
        .pinned
        .into_iter()
        .filter(|unit| !existing.pinned.contains(unit))
        .collect();

    if added_scopes.is_empty() && added_pinned.is_empty() {
        let mut updated = existing.clone();
        let liveness_changed = apply_liveness_heartbeat(&mut updated, req, context.now_ms);
        if liveness_changed {
            let mut next = registry.clone();
            next.claims
                .insert(updated.identity.clone(), updated.clone());
            return Ok((
                next,
                super::super::ClaimOutcome::Existing(updated),
                alloc::vec::Vec::new(),
            ));
        }
        return Ok((
            registry.clone(),
            super::super::ClaimOutcome::Existing(existing.clone()),
            alloc::vec::Vec::new(),
        ));
    }

    let carves =
        match super::trim::resolve_conflicts(registry, &added_scopes, &req.holder, None, context) {
            super::trim::ConflictCheck::Conflict(found) => {
                return Ok((
                    registry.clone(),
                    super::super::ClaimOutcome::Conflict(found),
                    alloc::vec::Vec::new(),
                ));
            }
            super::trim::ConflictCheck::Ready(carves) => carves,
        };

    if let Some(sibling) = registry.live(context.now_ms).find(|claim| {
        claim.identity != existing.identity
            && claim.holder == req.holder
            && added_scopes.iter().any(|scope| claim.overlaps_scope(scope))
    }) {
        return Err(crate::support::refusal(
            "fleet_claim_overclaim",
            "scopes",
            &alloc::format!(
                "widened scope overlaps holder's sibling claim {} (fence {})",
                sibling.scope.text(),
                sibling.fence
            ),
        ));
    }

    let delta = MergeDelta {
        added_scopes,
        added_pinned,
        whole_reason: norm.whole_reason,
    };
    let mut updated = merge_into_existing(registry, existing, delta, context.now_ms)?;
    let _ = apply_liveness_heartbeat(&mut updated, req, context.now_ms);
    let mut next = registry.clone();
    let new_fence = next.next_fence;
    next.next_fence = new_fence.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_fence",
            "next_fence",
            "fleet claim fences are exhausted",
        )
    })?;
    updated.fence = new_fence;
    let effects = super::trim::apply_carves(&mut next, carves, &req.holder)?;
    next.claims
        .insert(updated.identity.clone(), updated.clone());
    Ok((next, super::super::ClaimOutcome::Widened(updated), effects))
}

struct MergeDelta {
    added_scopes: alloc::vec::Vec<crate::scope::FleetScope>,
    added_pinned: alloc::vec::Vec<alloc::string::String>,
    whole_reason: Option<alloc::string::String>,
}

fn merge_into_existing(
    registry: &super::super::FleetClaimRegistry,
    existing: &super::super::FleetClaim,
    delta: MergeDelta,
    now_ms: u64,
) -> crate::types::CoreResult<super::super::FleetClaim> {
    let mut updated = existing.clone();
    if let Some(whole) = delta
        .added_scopes
        .iter()
        .find(|scope| scope.is_whole())
        .cloned()
    {
        super::super::checks::admit_holder_bounds(
            registry,
            &existing.holder,
            &whole,
            Some(&existing.identity),
            now_ms,
        )?;
        let cap = now_ms.saturating_add(super::super::max_lease_for(&whole));
        updated.expires_ms = updated.expires_ms.min(cap);
        if whole.is_whole_repo() {
            updated.renew_count = updated
                .renew_count
                .min(super::super::MAX_WHOLE_REPO_RENEWALS);
        }
        updated.scope = whole;
        updated.extra_scopes.clear();
        updated.carved_units.clear();
        if delta.whole_reason.is_some() {
            updated.whole_reason = delta.whole_reason;
        }
    } else {
        append_narrow_scopes(&mut updated, delta.added_scopes)?;
    }
    append_pinned(&mut updated, delta.added_pinned)?;
    Ok(updated)
}

fn append_narrow_scopes(
    updated: &mut super::super::FleetClaim,
    added_scopes: alloc::vec::Vec<crate::scope::FleetScope>,
) -> crate::types::CoreResult<()> {
    for scope in added_scopes {
        if let crate::scope::ScopePath::Path(path) = &scope.path {
            updated
                .carved_units
                .retain(|unit| !super::super::checks::path_contains(unit, path));
        }
        if !updated.covers_scope(&scope) {
            updated.extra_scopes.push(scope);
        }
    }
    if 1usize.saturating_add(updated.extra_scopes.len()) > super::super::MAX_SCOPES_PER_CLAIM {
        return Err(crate::support::refusal(
            "fleet_claim_scopes",
            "scopes",
            "widened claim exceeds maximum scopes per claim",
        ));
    }
    Ok(())
}

fn append_pinned(
    updated: &mut super::super::FleetClaim,
    added_pinned: alloc::vec::Vec<alloc::string::String>,
) -> crate::types::CoreResult<()> {
    for unit in added_pinned {
        if !updated.pinned.contains(&unit) {
            updated.pinned.push(unit);
        }
    }
    if updated.pinned.len() > super::super::MAX_SCOPES_PER_CLAIM {
        return Err(crate::support::refusal(
            "fleet_claim_pinned_limit",
            "pinned",
            "pinned units exceed maximum scope bound",
        ));
    }
    Ok(())
}

fn apply_liveness_heartbeat(
    claim: &mut super::super::FleetClaim,
    req: &super::AcquireSetRequest,
    now_ms: u64,
) -> bool {
    let mut changed = false;
    if let Some(pid) = req.holder_pid
        && claim.holder_pid != Some(pid)
    {
        claim.holder_pid = Some(pid);
        changed = true;
    }
    if let Some(ref block_id) = req.rex_block_id
        && claim.rex_block_id.as_deref() != Some(block_id.as_str())
    {
        claim.rex_block_id = Some(block_id.clone());
        changed = true;
    }
    if claim.orphaned_since_ms.is_some() {
        claim.orphaned_since_ms = None;
        changed = true;
    }
    if (changed || claim.has_liveness_identity()) && claim.last_heartbeat_ms != Some(now_ms) {
        claim.last_heartbeat_ms = Some(now_ms);
        changed = true;
    }
    changed
}
