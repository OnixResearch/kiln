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

/// Articles still owed for claims whose mirror status is `Pending`.
pub fn pending_mirror_effects(
    registry: &super::FleetClaimRegistry,
    coordinator: &str,
) -> crate::types::CoreResult<alloc::vec::Vec<super::ClaimEffect>> {
    let mut effects = alloc::vec::Vec::with_capacity(registry.claims.len().saturating_mul(2));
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

pub(super) fn renew(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
    lease_ms: u64,
    now_ms: u64,
) -> crate::types::CoreResult<super::Decided> {
    let claim = super::checks::current_claim(registry, identity, fence)?;
    if claim.expires_ms <= now_ms {
        return Err(super::checks::stale("claim lease has already expired"));
    }
    if super::queue::has_blocking_waiter(registry, claim) {
        return Err(crate::support::refusal(
            "fleet_claim_waiter_blocked",
            "waiters",
            "a waiter is queued on an untouched scope of this claim; narrow or release first",
        ));
    }
    if claim.scope.is_whole_repo() {
        return super::queue::extend::renew_whole(registry, claim, lease_ms, now_ms);
    }
    super::checks::admit_lease_for(&claim.scope, lease_ms)?;
    let mut renewed = claim.clone();
    renewed.expires_ms = now_ms.checked_add(lease_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            "claim lease overflows the clock",
        )
    })?;
    renewed.renew_count = renewed.renew_count.saturating_add(1);
    renewed.last_heartbeat_ms = Some(now_ms);
    renewed.orphaned_since_ms = None;
    let mut next = registry.clone();
    next.claims.insert(identity.clone(), renewed.clone());
    Ok((
        next,
        super::ClaimOutcome::Renewed(renewed),
        alloc::vec::Vec::new(),
    ))
}

pub(super) fn release(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
    note: alloc::string::String,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    if !note.is_empty() && !crate::support::bounded_line(&note, super::MAX_RELEASE_NOTE_BYTES) {
        return Err(crate::support::refusal(
            "fleet_claim_note",
            "note",
            "release note is oversized or contains a control character",
        ));
    }
    let claim = super::checks::current_claim(registry, identity, fence)?;
    let mut released = claim.clone();
    released.state = super::ClaimState::Released {
        at_ms: context.now_ms,
        note,
    };
    released.release_mirror = super::MirrorStatus::Pending;
    let effects = super::checks::release_effect(&released, context.coordinator)?
        .into_iter()
        .collect();
    let mut next = registry.clone();
    next.claims.insert(identity.clone(), released.clone());
    next.waiters
        .retain(|waiter| waiter.claim_identity != *identity);
    Ok((next, super::ClaimOutcome::Released(released), effects))
}

pub(super) fn sweep(
    registry: &super::FleetClaimRegistry,
    context: &super::ClaimContext<'_>,
) -> crate::types::CoreResult<super::Decided> {
    let mut next = registry.clone();
    let cap = next.claims.len();
    let mut swept = alloc::vec::Vec::with_capacity(cap);
    let mut effects = alloc::vec::Vec::with_capacity(cap);
    for claim in next.claims.values_mut() {
        if claim.state == super::ClaimState::Open && claim.expires_ms <= context.now_ms {
            claim.state = super::ClaimState::Expired {
                at_ms: context.now_ms,
            };
            claim.release_mirror = super::MirrorStatus::Pending;
            effects.extend(super::checks::release_effect(claim, context.coordinator)?);
            swept.push(claim.identity.clone());
        }
    }
    for lease in next.resource_leases.values_mut() {
        if lease.state == super::ResourceLeaseState::Open && lease.expires_ms <= context.now_ms {
            lease.state = super::ResourceLeaseState::Expired {
                at_ms: context.now_ms,
            };
        }
    }
    effects.extend(super::queue::sweep_waiters(&mut next, context.now_ms)?);
    Ok((next, super::ClaimOutcome::Swept(swept), effects))
}

fn validate_mirror_status(status: &super::MirrorStatus) -> crate::types::CoreResult<()> {
    match status {
        super::MirrorStatus::Pending => Err(crate::support::refusal(
            "fleet_claim_mirror",
            "status",
            "a mirror observation cannot return a post to pending",
        )),
        super::MirrorStatus::Posted {
            message_id: Some(message_id),
        } if !crate::support::bounded_token(
            message_id,
            crate::implementation::swarm::MAX_MESSAGE_ID_BYTES,
        ) =>
        {
            Err(crate::support::refusal(
                "fleet_claim_mirror",
                "message_id",
                "message id is empty, oversized or malformed",
            ))
        }
        super::MirrorStatus::Posted { .. }
        | super::MirrorStatus::Failed
        | super::MirrorStatus::Unknown => Ok(()),
    }
}

pub(super) fn mirror_observed(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    is_release: bool,
    status: super::MirrorStatus,
) -> crate::types::CoreResult<super::Decided> {
    let claim = registry
        .claims
        .get(identity)
        .ok_or_else(super::checks::unknown_claim)?;
    validate_mirror_status(&status)?;
    if is_release && claim.state == super::ClaimState::Open {
        return Err(crate::support::refusal(
            "fleet_claim_mirror",
            "release",
            "no release article was requested for an open claim",
        ));
    }
    let current = if is_release {
        &claim.release_mirror
    } else {
        &claim.claim_mirror
    };
    if matches!(current, super::MirrorStatus::Posted { .. }) {
        if *current == status {
            return Ok((
                registry.clone(),
                super::ClaimOutcome::Recorded,
                alloc::vec::Vec::new(),
            ));
        }
        let is_learning_id = matches!(
            (current, &status),
            (
                super::MirrorStatus::Posted { message_id: None },
                super::MirrorStatus::Posted {
                    message_id: Some(_)
                }
            )
        );
        if !is_learning_id {
            return Err(crate::support::refusal(
                "fleet_claim_mirror",
                "status",
                "a posted article cannot be rewritten",
            ));
        }
    }
    let mut updated = claim.clone();
    if is_release {
        updated.release_mirror = status;
    } else {
        updated.claim_mirror = status;
    }
    let mut next = registry.clone();
    next.claims.insert(identity.clone(), updated);
    Ok((next, super::ClaimOutcome::Recorded, alloc::vec::Vec::new()))
}
