use alloc::string::ToString;

pub(super) fn current_claim<'a>(
    registry: &'a super::FleetClaimRegistry,
    identity: &crate::types::ContentId,
    fence: u64,
) -> crate::types::CoreResult<&'a super::FleetClaim> {
    let claim = registry.claims.get(identity).ok_or_else(unknown_claim)?;
    if claim.state != super::ClaimState::Open {
        return Err(stale("claim is no longer open"));
    }
    if claim.fence != fence {
        return Err(stale("claim fence is not current"));
    }
    Ok(claim)
}

pub(super) fn admit_lease_for(
    scope: &crate::scope::FleetScope,
    lease_ms: u64,
) -> crate::types::CoreResult<()> {
    let maximum = super::max_lease_for(scope);
    if !(super::MIN_CLAIM_LEASE_MS..=maximum).contains(&lease_ms) {
        return Err(crate::support::refusal(
            "fleet_claim_lease",
            "lease_ms",
            &alloc::format!(
                "claim lease is outside its bounds ({}..={} minutes)",
                super::MIN_CLAIM_LEASE_MS / super::MS_PER_MINUTE,
                maximum / super::MS_PER_MINUTE
            ),
        ));
    }
    Ok(())
}

pub(super) fn admit_holder_bounds(
    registry: &super::FleetClaimRegistry,
    holder: &super::FleetAgent,
    scope: &crate::scope::FleetScope,
    replacing: Option<&crate::types::ContentId>,
    now_ms: u64,
) -> crate::types::CoreResult<()> {
    let mut total = 0usize;
    let mut whole = 0usize;
    let mut whole_machine = 0usize;
    for claim in registry.live(now_ms) {
        if claim.holder == *holder && replacing != Some(&claim.identity) {
            total += 1;
            if claim.scope.is_whole() {
                whole += 1;
            }
            if claim.scope.is_whole_machine() {
                whole_machine += 1;
            }
        }
    }
    if total >= super::MAX_OPEN_CLAIMS_PER_HOLDER {
        return Err(crate::support::refusal(
            "fleet_claim_holder_limit",
            "holder",
            "holder reached maximum simultaneous open claims",
        ));
    }
    if scope.is_whole() && whole >= super::MAX_WHOLE_CLAIMS_PER_HOLDER {
        return Err(crate::support::refusal(
            "fleet_claim_holder_limit",
            "scope",
            "holder reached maximum simultaneous whole-target claims; use narrower paths",
        ));
    }
    if scope.is_whole_machine() && whole_machine >= super::MAX_WHOLE_MACHINE_CLAIMS_PER_HOLDER {
        return Err(crate::support::refusal(
            "fleet_claim_holder_limit",
            "scope",
            "holder already holds one whole-machine deploy claim; release it before claiming another host",
        ));
    }
    Ok(())
}

pub(super) fn claim_effect(
    claim: &super::FleetClaim,
    coordinator: &str,
) -> crate::types::CoreResult<super::ClaimEffect> {
    let target = claim.scope.target_text();
    let path = claim.scope.path_text();
    let subject =
        crate::implementation::swarm::claim_subject(target, path).map_err(mirror_refusal)?;
    let lease_ms = claim.expires_ms.saturating_sub(claim.granted_ms);
    let body = crate::implementation::swarm::format_fleet_claim_body(
        &crate::implementation::swarm::FleetClaimBodyFacts {
            target,
            path,
            purpose: &claim.purpose,
            fence: claim.initial_fence(),
            lease_minutes: lease_ms.div_ceil(super::MS_PER_MINUTE),
            signature: signature(claim, coordinator),
        },
    )
    .map_err(mirror_refusal)?;
    Ok(super::ClaimEffect::PostClaim {
        identity: claim.identity.clone(),
        subject,
        body,
    })
}

pub(super) fn release_effect(
    claim: &super::FleetClaim,
    coordinator: &str,
) -> crate::types::CoreResult<Option<super::ClaimEffect>> {
    let target = claim.scope.target_text();
    let path = claim.scope.path_text();
    let subject =
        crate::implementation::swarm::release_subject(target, path).map_err(mirror_refusal)?;
    let reason = match &claim.state {
        super::ClaimState::Released { note, .. } if !note.is_empty() => note.as_str(),
        super::ClaimState::Expired { .. } => super::EXPIRED_RELEASE_REASON,
        _ => super::DEFAULT_RELEASE_REASON,
    };
    let body = crate::implementation::swarm::format_fleet_release_body(
        &crate::implementation::swarm::FleetReleaseBodyFacts {
            target,
            path,
            reason,
            fence: claim.fence,
            signature: signature(claim, coordinator),
        },
    )
    .map_err(mirror_refusal)?;
    let super::MirrorStatus::Posted {
        message_id: Some(message_id),
    } = &claim.claim_mirror
    else {
        return Ok(None);
    };
    Ok(Some(super::ClaimEffect::PostRelease {
        identity: claim.identity.clone(),
        subject,
        references: Some(message_id.clone()),
        body,
    }))
}

fn signature<'a>(
    claim: &'a super::FleetClaim,
    coordinator: &'a str,
) -> crate::implementation::swarm::FleetSignature<'a> {
    crate::implementation::swarm::FleetSignature {
        coordinator,
        tool: &claim.holder.tool,
        host: &claim.holder.host,
        session: &claim.holder.session,
    }
}

fn mirror_refusal(message: alloc::string::String) -> crate::types::Diagnostic {
    crate::types::Diagnostic {
        code: "fleet_claim_mirror".to_string(),
        field: "article".to_string(),
        message,
    }
}

pub(super) fn unknown_claim() -> crate::types::Diagnostic {
    crate::support::refusal("fleet_claim_unknown", "identity", "no such fleet claim")
}

pub(super) fn stale(message: &str) -> crate::types::Diagnostic {
    crate::support::refusal("fleet_claim_stale", "fence", message)
}
