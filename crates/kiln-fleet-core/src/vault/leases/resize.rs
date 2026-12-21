pub(super) struct WidenRequest<'a> {
    pub(super) identity: &'a crate::types::ContentId,
    pub(super) fence: u64,
    pub(super) new_scope: crate::scope::FleetScope,
    pub(super) lease_ms: u64,
    pub(super) force_whole: bool,
    pub(super) whole_reason: Option<&'a str>,
}

struct ReplacementInput<'a> {
    old: &'a super::FleetClaim,
    new_scope: crate::scope::FleetScope,
    extra_scopes: alloc::vec::Vec<crate::scope::FleetScope>,
    expires_ms: u64,
    whole_reason: Option<alloc::string::String>,
    verb_label: &'static str,
}

fn replace_claim(
    registry: &super::FleetClaimRegistry,
    input: ReplacementInput<'_>,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<(
    super::FleetClaimRegistry,
    super::FleetClaim,
    alloc::vec::Vec<super::ClaimEffect>,
)> {
    let now_ms = context.now_ms;
    let new_fence = registry.next_fence;
    let next_fence = new_fence.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_fence",
            "next_fence",
            "fleet claim fences are exhausted",
        )
    })?;
    let new_identity =
        super::ops::claim_identity(&input.new_scope, &input.old.holder, now_ms, new_fence)?;
    if registry.claims.contains_key(&new_identity) {
        return Err(crate::support::refusal(
            "fleet_claim_identity",
            "claim.identity",
            "claim identity already exists",
        ));
    }

    let mut retired = input.old.clone();
    retired.state = super::ClaimState::Released {
        at_ms: now_ms,
        note: alloc::format!(
            "{} to {} (fence {new_fence})",
            input.verb_label,
            input.new_scope.text()
        ),
    };
    retired.release_mirror = super::MirrorStatus::Pending;

    let whole_reason = if input.new_scope.is_whole_repo() {
        input.whole_reason
    } else {
        None
    };
    let renew_count = if input.new_scope.is_whole_repo() {
        input.old.renew_count.min(super::MAX_WHOLE_REPO_RENEWALS)
    } else {
        input.old.renew_count
    };
    let replacement = super::FleetClaim {
        identity: new_identity.clone(),
        scope: input.new_scope,
        extra_scopes: input.extra_scopes,
        holder: input.old.holder.clone(),
        purpose: input.old.purpose.clone(),
        fence: new_fence,
        initial_fence: Some(new_fence),
        granted_ms: now_ms,
        expires_ms: input.expires_ms,
        state: super::ClaimState::Open,
        attempt: None,
        claim_mirror: super::MirrorStatus::Pending,
        release_mirror: super::MirrorStatus::Pending,
        touched: input.old.touched.clone(),
        pinned: input.old.pinned.clone(),
        carved_units: alloc::vec::Vec::new(),
        renew_count,
        whole_reason,
        holder_pid: input.old.holder_pid,
        rex_block_id: input.old.rex_block_id.clone(),
        last_heartbeat_ms: Some(now_ms),
        orphaned_since_ms: None,
    };

    let mut effects = alloc::vec::Vec::with_capacity(2);
    if let Some(rel) = super::checks::release_effect(&retired, context.coordinator)? {
        effects.push(rel);
    }
    effects.push(super::checks::claim_effect(
        &replacement,
        context.coordinator,
    )?);

    let mut next = registry.clone();
    next.next_fence = next_fence;
    next.claims.insert(input.old.identity.clone(), retired);
    next.claims
        .insert(new_identity.clone(), replacement.clone());
    // Migrate still-overlapping waiters to the replacement claim and drop waiters
    // whose requested scope no longer conflicts (never leave orphaned waiters on
    // retired claim identities).
    let mut updated_waiters = alloc::vec::Vec::with_capacity(next.waiters.len());
    for mut waiter in core::mem::take(&mut next.waiters) {
        if waiter.claim_identity != input.old.identity {
            updated_waiters.push(waiter);
        } else if replacement.overlaps_scope(&waiter.requested_scope) {
            waiter.claim_identity = new_identity.clone();
            updated_waiters.push(waiter);
        }
    }
    next.waiters = updated_waiters;
    Ok((next, replacement, effects))
}

fn validate_widen_target(
    old: &super::FleetClaim,
    req: &WidenRequest<'_>,
    now_ms: u64,
) -> crate::types::CoreResult<Option<alloc::string::String>> {
    if old.expires_ms <= now_ms {
        return Err(super::checks::stale("claim lease has already expired"));
    }
    if old.attempt.is_some() {
        return Err(crate::support::refusal(
            "fleet_claim_attempt_bound",
            "identity",
            "attempt-bound claims cannot be widened past their frozen permitted paths",
        ));
    }
    if !crate::scope::contains_scope(&req.new_scope, &old.scope) || req.new_scope == old.scope {
        return Err(crate::support::refusal(
            "fleet_claim_widen",
            "new_scope",
            "widen requires a new scope that strictly contains the existing scope",
        ));
    }
    let whole_reason = if req.new_scope.is_whole_repo() {
        if !req.force_whole {
            return Err(crate::support::refusal(
                "fleet_claim_whole_refused",
                "new_scope",
                "widening to whole-repository `.` requires force_whole=true and a non-empty whole_reason",
            ));
        }
        let reason = req
            .whole_reason
            .filter(|value| crate::support::bounded_line(value, super::MAX_WHOLE_REASON_BYTES))
            .ok_or_else(|| {
                crate::support::refusal(
                    "fleet_claim_whole_reason",
                    "whole_reason",
                    "widening to whole-repository `.` requires a non-empty bounded whole_reason",
                )
            })?;
        Some(alloc::string::ToString::to_string(reason))
    } else {
        None
    };
    super::checks::admit_lease_for(&req.new_scope, req.lease_ms)?;
    Ok(whole_reason)
}

pub(super) fn widen(
    registry: &super::FleetClaimRegistry,
    req: WidenRequest<'_>,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    let now_ms = context.now_ms;
    req.new_scope.validate()?;
    let old = super::checks::current_claim(registry, req.identity, req.fence)?;
    let whole_reason = validate_widen_target(old, &req, now_ms)?;

    let probe = super::engine::Acquisition {
        scope: req.new_scope.clone(),
        holder: old.holder.clone(),
        purpose: old.purpose.clone(),
        lease_ms: req.lease_ms,
        attempt: None,
    };
    if let Some(found) = super::checks::find_conflict(registry, &probe, context) {
        return Ok((
            registry.clone(),
            super::ClaimOutcome::Conflict(found),
            alloc::vec::Vec::new(),
        ));
    }
    if let Some(sibling) = registry.live(now_ms).find(|claim| {
        claim.identity != *req.identity
            && claim.holder == old.holder
            && claim.overlaps_scope(&req.new_scope)
    }) {
        return Err(crate::support::refusal(
            "fleet_claim_overclaim",
            "new_scope",
            &alloc::format!(
                "widened scope overlaps holder's sibling claim {} (fence {}); release sibling first",
                sibling.scope.text(),
                sibling.fence
            ),
        ));
    }
    super::checks::admit_holder_bounds(
        registry,
        &old.holder,
        &req.new_scope,
        Some(req.identity),
        now_ms,
    )?;
    let expires_ms = now_ms.checked_add(req.lease_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            "claim lease overflows the clock",
        )
    })?;
    let preserved_extra: alloc::vec::Vec<crate::scope::FleetScope> = old
        .extra_scopes
        .iter()
        .filter(|extra| !crate::scope::contains_scope(&req.new_scope, extra))
        .cloned()
        .collect();
    let (next, replacement, effects) = replace_claim(
        registry,
        ReplacementInput {
            old,
            new_scope: req.new_scope,
            extra_scopes: preserved_extra,
            expires_ms,
            whole_reason,
            verb_label: "widened",
        },
        context,
    )?;
    Ok((next, super::ClaimOutcome::Widened(replacement), effects))
}

pub(super) fn narrow(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
    new_scope: crate::scope::FleetScope,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    let now_ms = context.now_ms;
    new_scope.validate()?;
    let old = super::checks::current_claim(registry, identity, fence)?;
    if old.expires_ms <= now_ms {
        return Err(super::checks::stale("claim lease has already expired"));
    }
    if old.attempt.is_some() {
        return Err(crate::support::refusal(
            "fleet_claim_attempt_bound",
            "identity",
            "attempt-bound claims cannot be narrowed away from their frozen permitted paths",
        ));
    }
    if !old.covers_scope(&new_scope) || new_scope == old.scope {
        return Err(crate::support::refusal(
            "fleet_claim_narrow",
            "new_scope",
            "narrow requires a new scope strictly contained within the active uncovered scope",
        ));
    }
    let max_expires = now_ms.saturating_add(super::max_lease_for(&new_scope));
    let expires_ms = old.expires_ms.min(max_expires);
    let (next, replacement, effects) = replace_claim(
        registry,
        ReplacementInput {
            old,
            new_scope,
            extra_scopes: alloc::vec::Vec::new(),
            expires_ms,
            whole_reason: None,
            verb_label: "narrowed",
        },
        context,
    )?;
    Ok((next, super::ClaimOutcome::Narrowed(replacement), effects))
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn widen_to_whole_repo_requires_force_whole_and_non_empty_reason_and_bumps_fence() {
        let holder = super::super::FleetAgent {
            tool: "omp".to_string(),
            host: "aspen3".to_string(),
            session: "s-widen".to_string(),
        };
        let now_ms = 1_800_000_000_000u64;
        let ctx = super::super::ClaimContext {
            now_ms,
            coordinator: "britton-desktop",
            attempts: &[],
            foreign: &[],
        };
        let narrow = crate::scope::parse_scope_text("OnixResearch/kiln crates/kiln-fleet")
            .unwrap_or_else(|_| unreachable!());
        let whole = crate::scope::parse_scope_text("OnixResearch/kiln .")
            .unwrap_or_else(|_| unreachable!());
        let (reg, outcome, _) = super::super::decide(
            &super::super::FleetClaimRegistry::default(),
            super::super::ClaimCommand::Acquire {
                scope: narrow,
                holder,
                purpose: "narrow work".to_string(),
                lease_ms: super::super::DEFAULT_CLAIM_LEASE_MS,
                attempt: None,
            },
            &ctx,
        )
        .unwrap_or_else(|_| unreachable!());
        let super::super::ClaimOutcome::Granted(claim) = outcome else {
            unreachable!("expected Granted");
        };

        // 1. force_whole == false MUST be refused.
        let err_no_force = widen(
            &reg,
            WidenRequest {
                identity: &claim.identity,
                fence: claim.fence,
                new_scope: whole.clone(),
                lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
                force_whole: false,
                whole_reason: Some("workspace rename"),
            },
            &ctx,
        )
        .err()
        .unwrap_or_else(|| unreachable!("expected refusal"));
        assert_eq!(err_no_force.code, "fleet_claim_whole_refused");

        // 2. force_whole == true with missing or blank reason MUST be refused.
        for bad_reason in [None, Some(""), Some("   ")] {
            let err_bad_reason = widen(
                &reg,
                WidenRequest {
                    identity: &claim.identity,
                    fence: claim.fence,
                    new_scope: whole.clone(),
                    lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
                    force_whole: true,
                    whole_reason: bad_reason,
                },
                &ctx,
            )
            .err()
            .unwrap_or_else(|| unreachable!("expected refusal"));
            assert_eq!(err_bad_reason.code, "fleet_claim_whole_reason");
        }

        // 3. force_whole == true with valid reason succeeds, records reason, and bumps fence.
        let (next, out, _) = widen(
            &reg,
            WidenRequest {
                identity: &claim.identity,
                fence: claim.fence,
                new_scope: whole,
                lease_ms: super::super::MAX_WHOLE_REPO_LEASE_MS,
                force_whole: true,
                whole_reason: Some("workspace rename"),
            },
            &ctx,
        )
        .unwrap_or_else(|_| unreachable!("expected widen to succeed"));
        let super::super::ClaimOutcome::Widened(widened) = out else {
            unreachable!("expected Widened");
        };
        assert!(widened.fence > claim.fence);
        assert_eq!(widened.whole_reason.as_deref(), Some("workspace rename"));
        assert!(next.next_fence > widened.fence);
    }
}
