//! Conflict resolution and immediate auto-carving of untouched whole-repository claims.

pub(super) type CarvePlan =
    alloc::collections::BTreeMap<crate::types::ContentId, alloc::vec::Vec<alloc::string::String>>;

pub(super) enum ConflictCheck {
    Ready(CarvePlan),
    Conflict(super::super::ClaimConflict),
}

pub(super) fn resolve_conflicts(
    registry: &super::super::FleetClaimRegistry,
    scopes: &[crate::scope::FleetScope],
    holder: &super::super::FleetAgent,
    attempt: Option<&crate::types::ContentId>,
    context: &super::super::ClaimContext<'_>,
) -> ConflictCheck {
    let mut carves: CarvePlan = alloc::collections::BTreeMap::new();
    for scope in scopes {
        if let Some(found) = check_external_conflicts(scope, attempt, context) {
            return ConflictCheck::Conflict(found);
        }
        for other in registry
            .live(context.now_ms)
            .filter(|claim| claim.holder != *holder && claim.overlaps_scope(scope))
        {
            if let Some(unit) = carvable_unit(other, scope, context.now_ms) {
                let list = carves.entry(other.identity.clone()).or_default();
                if !list.contains(&unit) {
                    list.push(unit);
                }
            } else {
                return ConflictCheck::Conflict(super::super::ClaimConflict::Claim {
                    identity: other.identity.clone(),
                    holder: other.holder.label(),
                    scope: other.scope.text(),
                });
            }
        }
    }
    ConflictCheck::Ready(carves)
}

fn carvable_unit(
    other: &super::super::FleetClaim,
    requested: &crate::scope::FleetScope,
    now_ms: u64,
) -> Option<alloc::string::String> {
    if !other.scope.is_whole_repo() {
        return None;
    }
    if now_ms.saturating_sub(other.granted_ms) < super::super::CARVE_GRACE_MS {
        return None;
    }
    let crate::scope::ScopePath::Path(unit) = &requested.path else {
        return None;
    };
    if super::super::checks::is_path_protected_by(&other.touched, unit)
        || super::super::checks::is_path_protected_by(&other.pinned, unit)
    {
        return None;
    }
    Some(unit.clone())
}

fn check_external_conflicts(
    scope: &crate::scope::FleetScope,
    attempt: Option<&crate::types::ContentId>,
    context: &super::super::ClaimContext<'_>,
) -> Option<super::super::ClaimConflict> {
    if let Some(active) = context.attempts.iter().find(|active| {
        attempt != Some(&active.attempt) && crate::scope::overlaps(&active.scope, scope)
    }) {
        return Some(super::super::ClaimConflict::Attempt {
            attempt: active.attempt.clone(),
            scope: active.scope.text(),
        });
    }
    context
        .foreign
        .iter()
        .find(|foreign| {
            context.now_ms.saturating_sub(foreign.date_unix_ms)
                <= super::super::FOREIGN_CLAIM_STALE_MS
                && crate::scope::overlaps(&foreign.scope, scope)
        })
        .map(|foreign| super::super::ClaimConflict::Foreign {
            message_id: foreign.message_id.clone(),
            author: foreign.author.clone(),
            scope: foreign.scope.text(),
        })
}

pub(super) fn apply_carves(
    next: &mut super::super::FleetClaimRegistry,
    carves: CarvePlan,
    requester: &super::super::FleetAgent,
) -> crate::types::CoreResult<alloc::vec::Vec<super::super::ClaimEffect>> {
    let mut effects = alloc::vec::Vec::with_capacity(carves.len());
    for (claim_identity, units) in carves {
        let should_bump = next
            .claims
            .get(&claim_identity)
            .is_some_and(|target| units.iter().any(|unit| !target.carved_units.contains(unit)));
        let bumped_fence = if should_bump {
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
        if let Some(target) = next.claims.get_mut(&claim_identity) {
            for unit in &units {
                if !target.carved_units.contains(unit) {
                    target.carved_units.push(unit.clone());
                }
            }
            if let Some(new_fence) = bumped_fence {
                target.fence = new_fence;
            }
            effects.push(super::super::ClaimEffect::CarveNotice {
                claim_identity,
                holder: target.holder.clone(),
                carved_units: units,
                requester: requester.clone(),
            });
        }
    }
    Ok(effects)
}
