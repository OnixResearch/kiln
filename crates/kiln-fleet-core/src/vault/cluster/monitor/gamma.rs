use alloc::string::ToString;

struct PausedQuotaSnapshot {
    checkpoint_commit: Option<alloc::string::String>,
    board_cursor: u64,
    paused_reason: alloc::string::String,
}

fn validate_failover_request(
    run: &super::super::model::SwarmRun,
    request: &super::QuotaFailoverRequest,
) -> crate::types::CoreResult<PausedQuotaSnapshot> {
    if run.phase != super::super::model::SwarmRunPhase::Active {
        return Err(crate::support::refusal(
            "fleet_swarm_phase",
            "phase",
            "quota failover may only apply to an active swarm run",
        ));
    }
    let current = run.members.get(&request.member).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "member",
            "no such member in this swarm run",
        )
    })?;
    let snapshot = match &current.state {
        super::super::model::SwarmMemberState::PausedQuota {
            checkpoint_commit,
            board_cursor,
            reason,
            ..
        } => PausedQuotaSnapshot {
            checkpoint_commit: checkpoint_commit.clone(),
            board_cursor: *board_cursor,
            paused_reason: reason.clone(),
        },
        _ => {
            return Err(crate::support::refusal(
                "fleet_swarm_failover_state",
                "state",
                "quota failover requires the member to be in paused_quota state",
            ));
        }
    };
    validate_replacement_fields(current, request)?;
    Ok(snapshot)
}

fn validate_replacement_fields(
    current: &super::super::model::SwarmMember,
    request: &super::QuotaFailoverRequest,
) -> crate::types::CoreResult<()> {
    if !super::super::model::gamma::valid_harness_field(&request.replacement_model) {
        return Err(crate::support::refusal(
            "fleet_swarm_failover",
            "replacement_model",
            "replacement_model must be a bounded ASCII token",
        ));
    }
    if let Some(harness) = &request.replacement_harness
        && !super::super::model::gamma::valid_harness_field(harness)
    {
        return Err(crate::support::refusal(
            "fleet_swarm_failover",
            "replacement_harness",
            "replacement_harness must be a bounded ASCII token",
        ));
    }
    if let Some(host) = &request.replacement_host {
        if !super::super::model::gamma::valid_harness_field(host) {
            return Err(crate::support::refusal(
                "fleet_swarm_failover",
                "replacement_host",
                "replacement_host must be a bounded ASCII token",
            ));
        }
        if host != &current.host && current.claim_identity.is_some() {
            return Err(crate::support::refusal(
                "fleet_swarm_failover_claim_host",
                "replacement_host",
                "cannot move a member with a bound fleet claim to another host during failover",
            ));
        }
    }
    if let Some(reason) = &request.reason
        && !crate::support::bounded_line(reason, super::super::model::MAX_PAUSE_REASON_BYTES)
    {
        return Err(crate::support::refusal(
            "fleet_swarm_failover",
            "reason",
            "failover reason is empty, oversized, or contains control characters",
        ));
    }
    Ok(())
}

// r[impl kiln.fleet.swarm.watchdog]
// r[impl kiln.fleet.swarm.watchdog.scenario.quota_failover]
/// Transition a `PausedQuota` member onto a replacement model (and optional
/// replacement harness/host), preserving `board_cursor`, `checkpoint_commit`,
/// scope/claim binding, and `attempt_lineage`, and posting an auditable
/// `Failover` board entry.
///
/// # Errors
/// Refuses non-active runs, unknown members, members not currently in
/// `PausedQuota`, invalid replacement tokens or reasons, or board bounds.
pub fn apply_quota_failover(
    run: &super::super::model::SwarmRun,
    request: super::QuotaFailoverRequest,
    now_ms: u64,
) -> crate::types::CoreResult<(
    super::super::model::SwarmRun,
    super::super::model::SwarmMember,
    super::super::feed::BoardPost,
)> {
    let snapshot = validate_failover_request(run, &request)?;
    let mut next = run.clone();
    let (previous_model, previous_harness, updated) = {
        let member = next.members.get_mut(&request.member).ok_or_else(|| {
            crate::support::refusal(
                "fleet_swarm_member_unknown",
                "member",
                "no such member in this swarm run",
            )
        })?;
        let previous_model = member.model.clone();
        let previous_harness = member.harness.clone();
        member.model = request.replacement_model.clone();
        if let Some(harness) = request.replacement_harness.clone() {
            member.harness = harness;
        }
        if let Some(host) = request.replacement_host.clone() {
            member.host = host;
        }
        // Preserve board_cursor, scope/claim, and attempt_lineage verbatim.
        member.last_read_seq = snapshot.board_cursor;
        member.state = super::super::model::SwarmMemberState::Working;
        member.observed_ms = member.observed_ms.max(now_ms);
        member.failover_count = member.failover_count.saturating_add(1);
        (previous_model, previous_harness, member.clone())
    };

    let note = request.reason.unwrap_or(snapshot.paused_reason);
    let checkpoint_label = snapshot.checkpoint_commit.as_deref().unwrap_or("none");
    let body = alloc::format!(
        "FAILOVER {} ({previous_harness}/{previous_model} -> {}/{}) cursor={} checkpoint={checkpoint_label} reason={note}",
        updated.name,
        updated.harness,
        updated.model,
        snapshot.board_cursor
    );
    let post = next
        .board
        .append(super::super::feed::alpha::BoardAppendEntry {
            sender: "kiln-failover".to_string(),
            sender_role: super::super::model::SwarmRole::Coordinator,
            kind: super::super::feed::BoardPostKind::Failover,
            mentions: alloc::vec![super::super::feed::MentionTarget::Member(
                updated.name.clone()
            )],
            body,
            in_reply_to: None,
            candidate_commit: snapshot.checkpoint_commit,
            posted_ms: now_ms,
        })?;
    next.updated_ms = next.updated_ms.max(now_ms);
    Ok((next, updated, post))
}
