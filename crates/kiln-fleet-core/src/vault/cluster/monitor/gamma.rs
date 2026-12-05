use alloc::string::ToString;

struct PausedQuotaSnapshot {
    checkpoint_commit: Option<alloc::string::String>,
    board_cursor: u64,
    paused_reason: alloc::string::String,
}

fn validate_failover_request(
    run: &super::super::model::SwarmRun,
    request: &super::QuotaFailoverRequest,
    allow_due_capacity_active: bool,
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
        super::super::model::SwarmMemberState::Working
        | super::super::model::SwarmMemberState::Waiting { .. }
            if allow_due_capacity_active && current.capacity_failover_due() =>
        {
            let kind = current
                .last_capacity_failure
                .unwrap_or(super::super::model::CapacityFailureKind::Http503Unavailable);
            PausedQuotaSnapshot {
                checkpoint_commit: None,
                board_cursor: current.last_read_seq.min(run.board.head_seq()),
                paused_reason: super::beta::default_capacity_failover_reason(
                    kind,
                    current.consecutive_capacity_errors,
                ),
            }
        }
        super::super::model::SwarmMemberState::Working
        | super::super::model::SwarmMemberState::Waiting { .. }
        | super::super::model::SwarmMemberState::Retired
        | super::super::model::SwarmMemberState::Terminal => {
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

/// Record one observed provider capacity or quota failure on an active swarm
/// member.
///
/// Transient errors (`Http503Unavailable`, `RateLimited`) remain retryable for
/// `1..MAX_CONSECUTIVE_CAPACITY_ERRORS` consecutive observations without
/// triggering premature failover. Once consecutive errors reach
/// [`super::super::model::MAX_CONSECUTIVE_CAPACITY_ERRORS`], or immediately on
/// [`super::super::model::CapacityFailureKind::QuotaExhausted`], the member is
/// transitioned to `PausedQuota` preserving `board_cursor`, optional
/// `checkpoint_commit`, scope/claim binding, and `attempt_lineage`.
///
/// # Errors
/// Refuses non-active runs, unknown or ended members, malformed checkpoint
/// commits, or invalid detail strings.
pub fn record_capacity_failure(
    run: &super::super::model::SwarmRun,
    input: super::CapacityFailureInput,
) -> crate::types::CoreResult<(
    super::super::model::SwarmRun,
    super::super::model::SwarmMember,
    super::CapacityFailureOutcome,
)> {
    if run.phase != super::super::model::SwarmRunPhase::Active {
        return Err(crate::support::refusal(
            "fleet_swarm_phase",
            "phase",
            "capacity failures may only be recorded for an active swarm run",
        ));
    }
    let current = run.members.get(&input.member).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "member",
            "no such member in this swarm run",
        )
    })?;
    if !current.state.is_active() {
        return Err(crate::support::refusal(
            "fleet_swarm_member_ended",
            "state",
            "retired or terminal swarm members cannot record capacity failures",
        ));
    }
    if let Some(commit) = &input.checkpoint_commit
        && !super::super::model::gamma::valid_commit_sha(commit)
    {
        return Err(crate::support::refusal(
            "fleet_swarm_commit",
            "checkpoint_commit",
            "checkpoint commit must be a 40- or 64-character lowercase hex id",
        ));
    }
    if let Some(detail) = &input.detail
        && !crate::support::bounded_line(detail, super::super::model::MAX_PAUSE_REASON_BYTES)
    {
        return Err(crate::support::refusal(
            "fleet_swarm_pause_reason",
            "detail",
            "capacity failure detail is empty, oversized, or contains control characters",
        ));
    }

    let head = run.board.head_seq();
    let (existing_checkpoint, existing_cursor) = match &current.state {
        super::super::model::SwarmMemberState::PausedQuota {
            checkpoint_commit,
            board_cursor,
            ..
        } => (checkpoint_commit.clone(), (*board_cursor).min(head)),
        super::super::model::SwarmMemberState::Working
        | super::super::model::SwarmMemberState::Waiting { .. }
        | super::super::model::SwarmMemberState::Retired
        | super::super::model::SwarmMemberState::Terminal => {
            (None, current.last_read_seq.min(head))
        }
    };

    let mut next = run.clone();
    let member = next.members.get_mut(&input.member).ok_or_else(|| {
        crate::support::refusal(
            "fleet_swarm_member_unknown",
            "member",
            "no such member in this swarm run",
        )
    })?;
    let consecutive_errors = member.consecutive_capacity_errors.saturating_add(1);
    member.consecutive_capacity_errors = consecutive_errors;
    member.last_capacity_failure = Some(input.kind);
    member.observed_ms = member.observed_ms.max(input.now_ms);

    let triggers_failover = input.kind.triggers_immediate_failover()
        || consecutive_errors >= super::super::model::MAX_CONSECUTIVE_CAPACITY_ERRORS;

    let outcome = if triggers_failover {
        let reason = input.detail.unwrap_or_else(|| {
            super::beta::default_capacity_failover_reason(input.kind, consecutive_errors)
        });
        let checkpoint_commit = input.checkpoint_commit.or(existing_checkpoint);
        member.last_read_seq = existing_cursor;
        member.state = super::super::model::SwarmMemberState::PausedQuota {
            checkpoint_commit,
            board_cursor: existing_cursor,
            reason: reason.clone(),
            paused_ms: input.now_ms,
        };
        super::CapacityFailureOutcome::FailoverRequired {
            kind: input.kind,
            consecutive_errors,
            board_cursor: existing_cursor,
            reason,
        }
    } else {
        let remaining_before_failover =
            super::super::model::MAX_CONSECUTIVE_CAPACITY_ERRORS.saturating_sub(consecutive_errors);
        super::CapacityFailureOutcome::Retryable {
            kind: input.kind,
            consecutive_errors,
            remaining_before_failover,
        }
    };

    let updated = member.clone();
    next.updated_ms = next.updated_ms.max(input.now_ms);
    Ok((next, updated, outcome))
}

fn apply_failover_transition(
    run: &super::super::model::SwarmRun,
    request: super::QuotaFailoverRequest,
    now_ms: u64,
    allow_due_capacity_active: bool,
) -> crate::types::CoreResult<(
    super::super::model::SwarmRun,
    super::super::model::SwarmMember,
    super::super::feed::BoardPost,
)> {
    let snapshot = validate_failover_request(run, &request, allow_due_capacity_active)?;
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
        // Preserve board_cursor, scope/claim, and attempt_lineage verbatim without regressing last_read_seq.
        member.last_read_seq = member.last_read_seq.max(snapshot.board_cursor);
        member.state = super::super::model::SwarmMemberState::Working;
        member.observed_ms = member.observed_ms.max(now_ms);
        member.failover_count = member.failover_count.saturating_add(1);
        member.consecutive_capacity_errors = 0;
        member.last_capacity_failure = None;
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
    apply_failover_transition(run, request, now_ms, false)
}

/// Transition a member paused for quota/capacity exhaustion — or an active
/// member that has reached [`super::super::model::MAX_CONSECUTIVE_CAPACITY_ERRORS`]
/// or [`super::super::model::CapacityFailureKind::QuotaExhausted`] — onto a
/// replacement model/harness/host while preserving `board_cursor`,
/// `checkpoint_commit`, scope/claim binding, and `attempt_lineage`.
///
/// # Errors
/// Refuses non-active runs, unknown members, members that have not reached a
/// failover state, invalid replacement tokens or reasons, cross-host moves of
/// claim-holding members, or board bounds.
pub fn apply_capacity_failover(
    run: &super::super::model::SwarmRun,
    request: super::QuotaFailoverRequest,
    now_ms: u64,
) -> crate::types::CoreResult<(
    super::super::model::SwarmRun,
    super::super::model::SwarmMember,
    super::super::feed::BoardPost,
)> {
    apply_failover_transition(run, request, now_ms, true)
}
