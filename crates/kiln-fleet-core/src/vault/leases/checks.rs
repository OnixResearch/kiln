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
            total = total.saturating_add(1);
            if claim.scope.is_whole() {
                whole = whole.saturating_add(1);
            }
            if claim.scope.is_whole_machine() {
                whole_machine = whole_machine.saturating_add(1);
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
        super::ClaimState::Open | super::ClaimState::Released { .. } => {
            super::DEFAULT_RELEASE_REASON
        }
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

pub(super) fn path_contains(outer: &str, inner: &str) -> bool {
    match inner.strip_prefix(outer) {
        Some("") => true,
        Some(rest) => outer.ends_with('/') || rest.starts_with('/'),
        None => false,
    }
}

pub(super) fn path_overlaps(left: &str, right: &str) -> bool {
    path_contains(left, right) || path_contains(right, left)
}

pub(super) fn is_path_protected_by(
    entries: &[alloc::string::String],
    requested_path: &str,
) -> bool {
    let req = crate::units::normalize_repo_path(requested_path);
    entries.iter().any(|entry| {
        let norm = crate::units::normalize_repo_path(entry);
        if norm.is_empty() {
            return false;
        }
        if path_overlaps(norm, req) {
            return true;
        }
        matches!(
            crate::units::classify_path(None, norm),
            crate::units::PathClaimClass::ExclusiveUnit(unit) if path_overlaps(&unit, req)
        )
    })
}

pub(super) fn validate_relative_path(
    raw: &str,
    code: &str,
    field: &str,
) -> crate::types::CoreResult<alloc::string::String> {
    if raw.is_empty()
        || raw.len() > crate::implementation::swarm::MAX_SCOPE_BYTES
        || raw.starts_with('/')
        || raw.contains('\\')
        || !raw.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(crate::support::refusal(
            code,
            field,
            "path must be a bounded relative ASCII path without whitespace or control chars",
        ));
    }
    let norm = crate::units::normalize_repo_path(raw);
    let is_valid_segments =
        !norm.is_empty() && norm.split('/').all(|seg| !matches!(seg, "" | "." | ".."));
    if !is_valid_segments {
        return Err(crate::support::refusal(
            code,
            field,
            "path must not be empty or contain `.` or `..` segments",
        ));
    }
    Ok(norm.to_string())
}

pub(super) fn find_conflict(
    registry: &super::FleetClaimRegistry,
    request: &super::engine::Acquisition,
    context: &super::ClaimContext<'_>,
) -> Option<super::ClaimConflict> {
    let now_ms = context.now_ms;
    if let Some(claim) = registry
        .live(now_ms)
        .find(|claim| claim.holder != request.holder && claim.overlaps_scope(&request.scope))
    {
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
