use alloc::string::ToString;

/// Request to spawn one bounded member inside an active swarm run.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpawnMemberRequest {
    pub name: alloc::string::String,
    pub role: super::super::model::SwarmRole,
    pub host: alloc::string::String,
    pub harness: alloc::string::String,
    pub model: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub scope: Option<crate::scope::FleetScope>,
    pub brief: alloc::string::String,
    #[serde(default = "crate::support::none")]
    pub attempt: Option<crate::types::ContentId>,
    #[serde(default = "crate::support::none")]
    pub claim_identity: Option<crate::types::ContentId>,
    #[serde(default = "crate::support::none")]
    pub claim_fence: Option<u64>,
}

pub(super) fn resolve_requester(
    run: &super::super::model::SwarmRun,
    requester: Option<&str>,
) -> crate::types::CoreResult<(alloc::string::String, super::super::model::SwarmRole)> {
    match requester {
        Some(name) => {
            let member = run.members.get(name).ok_or_else(|| {
                crate::support::refusal(
                    "fleet_swarm_member_unknown",
                    "requester",
                    "spawning requester is not a member of this swarm run",
                )
            })?;
            if !member.state.is_active()
                || member.role != super::super::model::SwarmRole::Coordinator
            {
                return Err(crate::support::refusal(
                    "fleet_swarm_coordinator_only",
                    "requester",
                    "only an active coordinator or operator may spawn swarm members",
                ));
            }
            Ok((
                member.name.clone(),
                super::super::model::SwarmRole::Coordinator,
            ))
        }
        None => Ok((
            "operator".to_string(),
            super::super::model::SwarmRole::Coordinator,
        )),
    }
}

pub(super) fn validate_request_fields(
    run: &super::super::model::SwarmRun,
    request: &SpawnMemberRequest,
) -> crate::types::CoreResult<()> {
    if !super::super::model::gamma::valid_member_name(&request.name) {
        return Err(crate::support::refusal(
            "fleet_swarm_member",
            "name",
            "member name must match [a-z0-9][a-z0-9-]* within 64 bytes",
        ));
    }
    if run.members.contains_key(&request.name) {
        return Err(crate::support::refusal(
            "fleet_swarm_member_exists",
            "name",
            "a member with this name already exists in the swarm run",
        ));
    }
    for (value, field) in [
        (&request.host, "host"),
        (&request.harness, "harness"),
        (&request.model, "model"),
    ] {
        if !super::super::model::gamma::valid_harness_field(value) {
            return Err(crate::support::refusal(
                "fleet_swarm_member",
                field,
                "member host, harness, and model must be bounded ASCII tokens",
            ));
        }
    }
    if !super::super::model::gamma::valid_body_text(
        &request.brief,
        super::super::model::MAX_POST_BODY_BYTES,
    ) {
        return Err(crate::support::refusal(
            "fleet_swarm_body",
            "brief",
            "member brief is empty, oversized, or contains NUL",
        ));
    }
    if let Some(attempt) = &request.attempt {
        attempt.validate()?;
    }
    if let Some(claim_id) = &request.claim_identity {
        claim_id.validate()?;
    }
    Ok(())
}

pub(super) fn validate_role_scope(
    run: &super::super::model::SwarmRun,
    request: &SpawnMemberRequest,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
) -> crate::types::CoreResult<()> {
    match request.role {
        super::super::model::SwarmRole::Verifier => {
            if request.scope.is_some()
                || request.claim_identity.is_some()
                || request.claim_fence.is_some()
            {
                return Err(crate::support::refusal(
                    "fleet_swarm_verifier_scope",
                    "scope",
                    "verifier members are strictly read-only and may never hold write scopes or claims",
                ));
            }
            Ok(())
        }
        super::super::model::SwarmRole::Coordinator => {
            if request.scope.is_some()
                || request.claim_identity.is_some()
                || request.claim_fence.is_some()
            {
                return Err(crate::support::refusal(
                    "fleet_swarm_scope_widening",
                    "scope",
                    "coordinator members may not hold author write scopes or claims",
                ));
            }
            Ok(())
        }
        super::super::model::SwarmRole::Author => {
            validate_author_scope(run, request, fleet_claims, now_ms)
        }
    }
}

fn validate_author_scope(
    run: &super::super::model::SwarmRun,
    request: &SpawnMemberRequest,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
) -> crate::types::CoreResult<()> {
    let scope = request.scope.as_ref().ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_scope",
            "scope",
            "author members require an explicit canonical write scope",
        )
    })?;
    scope.validate()?;
    if !run.config.envelope.contains(scope) {
        return Err(crate::support::refusal(
            "fleet_swarm_scope_widening",
            "scope",
            "requested author scope widens or falls outside the parent swarm envelope",
        ));
    }
    for existing in run.members.values() {
        if existing.state.is_active()
            && existing.role == super::super::model::SwarmRole::Author
            && existing
                .scope
                .as_ref()
                .is_some_and(|held| crate::scope::overlaps(held, scope))
        {
            return Err(crate::support::refusal(
                "fleet_swarm_scope_conflict",
                "scope",
                "requested author scope overlaps an active author in this swarm run",
            ));
        }
    }
    validate_claim_binding(request, scope, fleet_claims, now_ms)?;
    check_live_claim_overlap(request, scope, fleet_claims, now_ms)
}

fn validate_claim_binding(
    request: &SpawnMemberRequest,
    scope: &crate::scope::FleetScope,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
) -> crate::types::CoreResult<()> {
    match (&request.claim_identity, request.claim_fence) {
        (Some(claim_id), Some(fence)) => {
            let Some(claim) = fleet_claims.claims.get(claim_id) else {
                return Err(crate::support::refusal(
                    "fleet_swarm_claim_conflict",
                    "claim_identity",
                    "referenced fleet claim does not exist",
                ));
            };
            if !claim.is_live(now_ms)
                || claim.fence != fence
                || claim.holder.host != request.host
                || !crate::scope::contains_scope(&claim.scope, scope)
            {
                return Err(crate::support::refusal(
                    "fleet_swarm_claim_conflict",
                    "claim_identity",
                    "referenced fleet claim is not a live, matching fence/host/scope grant",
                ));
            }
            Ok(())
        }
        (None, None) => Ok(()),
        _ => Err(crate::support::refusal(
            "fleet_swarm_claim_conflict",
            "claim_identity",
            "claim_identity and claim_fence must be supplied together",
        )),
    }
}

fn check_live_claim_overlap(
    request: &SpawnMemberRequest,
    scope: &crate::scope::FleetScope,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
) -> crate::types::CoreResult<()> {
    for claim in fleet_claims.live(now_ms) {
        let has_same_claim = request
            .claim_identity
            .as_ref()
            .is_some_and(|id| id == &claim.identity && request.claim_fence == Some(claim.fence));
        if !has_same_claim && crate::scope::overlaps(&claim.scope, scope) {
            return Err(crate::support::refusal(
                "fleet_swarm_claim_conflict",
                "scope",
                "requested author scope overlaps a live fleet claim",
            ));
        }
    }
    Ok(())
}
