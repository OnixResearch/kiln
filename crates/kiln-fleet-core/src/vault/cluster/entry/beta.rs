fn build_spawned_member(
    request: super::SpawnMemberRequest,
    head_before: u64,
    now_ms: u64,
) -> (super::super::model::SwarmMember, alloc::string::String) {
    let brief = request.brief;
    let attempt_lineage = request.attempt.into_iter().collect();
    let member = super::super::model::SwarmMember {
        name: request.name,
        role: request.role,
        state: super::super::model::SwarmMemberState::Working,
        host: request.host,
        harness: request.harness,
        model: request.model,
        scope: request.scope,
        claim_identity: request.claim_identity,
        claim_fence: request.claim_fence,
        attempt_lineage,
        budget_draw: 0,
        last_read_seq: head_before,
        last_post_seq: None,
        spawned_ms: now_ms,
        observed_ms: now_ms,
        failover_count: 0,
        consecutive_capacity_errors: 0,
        last_capacity_failure: None,
    };
    (member, brief)
}

// r[impl kiln.fleet.swarm.delegation]
// r[impl kiln.fleet.swarm.delegation.scenario.scope_widening]
// r[impl kiln.fleet.swarm.delegation.scenario.verifier_read_only]
// r[impl kiln.fleet.swarm.delegation.scenario.overlap_and_bounds]
/// Deterministically admit one worker spawn request into `run`.
///
/// `requester` is `None` for direct operator/control-plane spawns or
/// `Some(name)` when an existing member delegates work; in that case only an
/// active `Coordinator` may delegate.
///
/// # Errors
/// Refuses non-active runs, non-coordinator requesters, duplicate or malformed
/// member fields, concurrency overflow, exhausted budget, any write scope or
/// claim on a `Verifier` (or `Coordinator`), scope widening outside the parent
/// `SwarmEnvelope`, and overlapping author write scopes against either active
/// swarm authors or live `FleetClaimRegistry` claims.
pub fn admit_spawn(
    run: &super::super::model::SwarmRun,
    requester: Option<&str>,
    request: super::SpawnMemberRequest,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
) -> crate::types::CoreResult<(
    super::super::model::SwarmRun,
    super::super::model::SwarmMember,
    super::super::feed::BoardPost,
)> {
    if run.phase != super::super::model::SwarmRunPhase::Active {
        return Err(crate::support::refusal(
            "fleet_swarm_phase",
            "phase",
            "members may only be spawned into an active swarm run",
        ));
    }

    let (brief_sender, brief_sender_role) = super::alpha::resolve_requester(run, requester)?;
    super::alpha::validate_request_fields(run, &request)?;
    if run.active_member_count() >= u64::from(run.config.max_concurrency) {
        return Err(crate::support::refusal(
            "fleet_swarm_concurrency",
            "max_concurrency",
            "swarm run reached its active concurrency limit",
        ));
    }
    if !run.budget.has_remaining() {
        return Err(crate::support::refusal(
            "fleet_swarm_budget",
            "budget",
            "swarm run has no remaining budget",
        ));
    }
    super::alpha::validate_role_scope(run, &request, fleet_claims, now_ms)?;

    let (member, brief) = build_spawned_member(request, run.board.head_seq(), now_ms);
    let mut next = run.clone();
    next.members.insert(member.name.clone(), member.clone());
    let post = next
        .board
        .append(super::super::feed::alpha::BoardAppendEntry {
            sender: brief_sender,
            sender_role: brief_sender_role,
            kind: super::super::feed::BoardPostKind::Brief,
            mentions: alloc::vec![super::super::feed::MentionTarget::Member(
                member.name.clone()
            )],
            body: brief,
            in_reply_to: None,
            candidate_commit: None,
            posted_ms: now_ms,
        })?;
    if let Some(sender_member) = requester.and_then(|name| next.members.get_mut(name)) {
        sender_member.last_post_seq = Some(post.seq);
        sender_member.observed_ms = sender_member.observed_ms.max(now_ms);
    }
    next.updated_ms = next.updated_ms.max(now_ms);
    Ok((next, member, post))
}
