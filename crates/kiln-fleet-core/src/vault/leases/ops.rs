pub(super) fn renew(
    registry: &super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
    lease_ms: u64,
    now_ms: u64,
) -> crate::types::CoreResult<super::Decided> {
    let claim = super::checks::current_claim(registry, identity, fence)?;
    super::checks::admit_lease_for(&claim.scope, lease_ms)?;
    if claim.expires_ms <= now_ms {
        return Err(super::checks::stale("claim lease has already expired"));
    }
    let mut renewed = claim.clone();
    renewed.expires_ms = now_ms.checked_add(lease_ms).ok_or_else(|| {
        crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            "claim lease overflows the clock",
        )
    })?;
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
