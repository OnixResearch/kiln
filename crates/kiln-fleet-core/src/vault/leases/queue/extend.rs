//! Whole-repository renewal cap and automatic narrowing to `touched ∪ pinned`.

use alloc::string::ToString;

pub(in super::super) fn renew_whole(
    registry: &super::super::FleetClaimRegistry,
    claim: &super::super::FleetClaim,
    lease_ms: u64,
    now_ms: u64,
) -> crate::types::CoreResult<super::super::Decided> {
    if claim.renew_count >= super::super::MAX_WHOLE_REPO_RENEWALS {
        return Err(crate::support::refusal(
            "fleet_claim_whole_renew_limit",
            "renew_count",
            "whole-repository claim reached its renewal limit; narrow to active units",
        ));
    }
    let touched_units = crate::units::distinct_units(None, &claim.touched);
    if touched_units.len() < super::super::MIN_TOUCHED_UNITS_FOR_WHOLE_RENEW {
        return auto_narrow_whole(registry, claim, &touched_units, lease_ms, now_ms);
    }
    super::super::checks::admit_lease_for(&claim.scope, lease_ms)?;
    let expires_ms = now_ms.checked_add(lease_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            "claim lease overflows the clock",
        )
    })?;
    let mut renewed = claim.clone();
    renewed.expires_ms = expires_ms;
    renewed.renew_count = renewed.renew_count.saturating_add(1);
    renewed.last_heartbeat_ms = Some(now_ms);
    renewed.orphaned_since_ms = None;
    let mut next = registry.clone();
    next.claims.insert(claim.identity.clone(), renewed.clone());
    Ok((
        next,
        super::super::ClaimOutcome::Renewed(renewed),
        alloc::vec::Vec::new(),
    ))
}

fn auto_narrow_whole(
    registry: &super::super::FleetClaimRegistry,
    claim: &super::super::FleetClaim,
    touched_units: &[alloc::string::String],
    lease_ms: u64,
    now_ms: u64,
) -> crate::types::CoreResult<super::super::Decided> {
    let units = collect_narrow_units(touched_units, &claim.pinned);
    if units.is_empty() {
        return Err(crate::support::refusal(
            "fleet_claim_whole_untouched",
            "touched",
            "whole-repository claim cannot renew without touched or pinned units",
        ));
    }
    let repo = claim.scope.target_text();
    let mut scopes =
        alloc::vec::Vec::with_capacity(units.len().min(super::super::MAX_SCOPES_PER_CLAIM));
    for unit in units.into_iter().take(super::super::MAX_SCOPES_PER_CLAIM) {
        if super::super::checks::is_path_protected_by(&claim.carved_units, &unit) {
            continue;
        }
        let parsed = crate::scope::parse_scope(repo, &unit)?;
        let conflicts_other = registry.live(now_ms).any(|other| {
            other.identity != claim.identity
                && other.holder != claim.holder
                && other.overlaps_scope(&parsed)
        });
        if !conflicts_other {
            scopes.push(parsed);
        }
    }
    let mut scopes_iter = scopes.into_iter();
    let primary = scopes_iter.next().ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_whole_untouched",
            "touched",
            "whole-repository claim has no valid units to narrow into",
        )
    })?;
    super::super::checks::admit_lease_for(&primary, lease_ms)?;
    let expires_ms = now_ms.checked_add(lease_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            "claim lease overflows the clock",
        )
    })?;
    let new_fence = registry.next_fence;
    let next_fence = new_fence.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_fence",
            "next_fence",
            "fleet claim fences are exhausted",
        )
    })?;
    let mut narrowed = claim.clone();
    narrowed.scope = primary;
    narrowed.extra_scopes = scopes_iter.collect();
    narrowed.carved_units.clear();
    narrowed.whole_reason = None;
    narrowed.fence = new_fence;
    narrowed.expires_ms = expires_ms;
    narrowed.renew_count = narrowed.renew_count.saturating_add(1);
    narrowed.last_heartbeat_ms = Some(now_ms);
    narrowed.orphaned_since_ms = None;

    let mut next = registry.clone();
    next.next_fence = next_fence;
    next.claims.insert(claim.identity.clone(), narrowed.clone());
    next.waiters.retain(|waiter| {
        waiter.claim_identity != claim.identity || narrowed.overlaps_scope(&waiter.requested_scope)
    });
    Ok((
        next,
        super::super::ClaimOutcome::Narrowed(narrowed),
        alloc::vec::Vec::new(),
    ))
}

fn collect_narrow_units(
    touched_units: &[alloc::string::String],
    pinned: &[alloc::string::String],
) -> alloc::collections::BTreeSet<alloc::string::String> {
    let mut units = alloc::collections::BTreeSet::new();
    for unit in touched_units {
        if unit != crate::scope::WHOLE_REPOSITORY_PATH {
            units.insert(unit.clone());
        }
    }
    for entry in pinned {
        let norm = crate::units::normalize_repo_path(entry);
        if !norm.is_empty() && norm != crate::scope::WHOLE_REPOSITORY_PATH {
            units.insert(norm.to_string());
        }
    }
    units
}
