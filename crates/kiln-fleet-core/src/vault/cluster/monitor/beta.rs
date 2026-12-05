use alloc::string::ToString;

fn inspect_working_member(
    run: &super::super::model::SwarmRun,
    member: &super::super::model::SwarmMember,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
) -> Option<super::WatchdogAction> {
    let stale_for_ms = now_ms.saturating_sub(member.observed_ms);
    let is_claim_invalid = member.claim_identity.as_ref().is_some_and(|claim_id| {
        fleet_claims.claims.get(claim_id).is_none_or(|claim| {
            !claim.is_live(now_ms)
                || member.claim_fence.is_some_and(|fence| claim.fence != fence)
                || claim.holder.host != member.host
                || member
                    .scope
                    .as_ref()
                    .is_some_and(|scope| !claim.covers_scope(scope))
        })
    });
    if stale_for_ms < run.config.stale_after_ms && !is_claim_invalid {
        return None;
    }
    let reason = if is_claim_invalid {
        alloc::format!(
            "working member {} holds a missing, expired, or mismatched fleet claim",
            member.name
        )
    } else {
        alloc::format!(
            "working member {} exceeded stale_after_ms ({stale_for_ms}ms >= {}ms)",
            member.name,
            run.config.stale_after_ms
        )
    };
    Some(super::WatchdogAction::StaleObservationEscalation {
        member: member.name.clone(),
        last_observed_ms: member.observed_ms,
        stale_for_ms,
        reason,
    })
}

pub(super) fn default_capacity_failover_reason(
    kind: super::super::model::CapacityFailureKind,
    consecutive_errors: u32,
) -> alloc::string::String {
    match kind {
        super::super::model::CapacityFailureKind::QuotaExhausted => {
            alloc::format!("{} (immediate failover)", kind.as_str())
        }
        super::super::model::CapacityFailureKind::Http503Unavailable
        | super::super::model::CapacityFailureKind::RateLimited => {
            alloc::format!(
                "{} after {consecutive_errors} consecutive capacity errors",
                kind.as_str()
            )
        }
    }
}

fn inspect_capacity_failover(
    run: &super::super::model::SwarmRun,
    member: &super::super::model::SwarmMember,
) -> Option<super::WatchdogAction> {
    if !member.capacity_failover_due() {
        return None;
    }
    let failure_kind = member
        .last_capacity_failure
        .unwrap_or(super::super::model::CapacityFailureKind::Http503Unavailable);
    let board_cursor = member.last_read_seq.min(run.board.head_seq());
    let reason = default_capacity_failover_reason(failure_kind, member.consecutive_capacity_errors);
    Some(super::WatchdogAction::CapacityFailoverCandidate {
        member: member.name.clone(),
        failure_kind,
        consecutive_errors: member.consecutive_capacity_errors,
        checkpoint_commit: None,
        board_cursor,
        reason,
    })
}

fn inspect_waiting_member(
    run: &super::super::model::SwarmRun,
    member: &super::super::model::SwarmMember,
    since_seq: u64,
) -> Option<super::WatchdogAction> {
    let unread = run.board.unread_mentions_for(member, since_seq);
    if unread.is_empty() {
        return None;
    }
    Some(super::WatchdogAction::WakeMember {
        member: member.name.clone(),
        unread_seqs: unread,
        reason: alloc::format!(
            "waiting member {} has unread @mentions after seq {since_seq}",
            member.name
        ),
    })
}

// r[impl kiln.fleet.swarm.watchdog]
// r[impl kiln.fleet.swarm.watchdog.scenario.wake_deadlock_stale]
/// Pure deterministic watchdog evaluation over `run`, `fleet_claims`, and
/// `now_ms`. Emits zero side effects.
#[must_use]
pub fn evaluate_watchdog(
    run: &super::super::model::SwarmRun,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    now_ms: u64,
) -> alloc::vec::Vec<super::WatchdogAction> {
    if run.phase != super::super::model::SwarmRunPhase::Active {
        return alloc::vec::Vec::new();
    }
    let member_count = run.members.len();
    let mut actions = alloc::vec::Vec::with_capacity(member_count.saturating_add(1));
    let mut waiting_members = alloc::vec::Vec::with_capacity(member_count);
    let mut active_count: usize = 0;
    let mut has_any_wake = false;

    for member in run.members.values() {
        if !member.state.is_active() {
            continue;
        }
        active_count = active_count.saturating_add(1);
        match &member.state {
            super::super::model::SwarmMemberState::Waiting { since_seq } => {
                if let Some(action) = inspect_capacity_failover(run, member) {
                    actions.push(action);
                } else {
                    waiting_members.push(member.name.clone());
                    if let Some(action) = inspect_waiting_member(run, member, *since_seq) {
                        has_any_wake = true;
                        actions.push(action);
                    }
                }
            }
            super::super::model::SwarmMemberState::Working => {
                if let Some(action) = inspect_capacity_failover(run, member) {
                    actions.push(action);
                } else if let Some(action) =
                    inspect_working_member(run, member, fleet_claims, now_ms)
                {
                    actions.push(action);
                }
            }
            super::super::model::SwarmMemberState::PausedQuota {
                checkpoint_commit,
                board_cursor,
                reason,
                ..
            } => {
                if let Some(failure_kind) = member.last_capacity_failure {
                    actions.push(super::WatchdogAction::CapacityFailoverCandidate {
                        member: member.name.clone(),
                        failure_kind,
                        consecutive_errors: member.consecutive_capacity_errors,
                        checkpoint_commit: checkpoint_commit.clone(),
                        board_cursor: *board_cursor,
                        reason: reason.clone(),
                    });
                } else {
                    actions.push(super::WatchdogAction::QuotaFailoverCandidate {
                        member: member.name.clone(),
                        checkpoint_commit: checkpoint_commit.clone(),
                        board_cursor: *board_cursor,
                        paused_reason: reason.clone(),
                    });
                }
            }
            super::super::model::SwarmMemberState::Retired
            | super::super::model::SwarmMemberState::Terminal => {}
        }
    }

    if active_count > 0 && waiting_members.len() == active_count && !has_any_wake {
        actions.push(super::WatchdogAction::DeadlockEscalation {
            waiting_members,
            reason: "all active swarm members are waiting with no unread @mentions".to_string(),
        });
    }

    actions
}

fn apply_watchdog_action(
    next: &mut super::super::model::SwarmRun,
    action: &super::WatchdogAction,
    now_ms: u64,
) -> (alloc::string::String, super::super::feed::MentionTarget) {
    match action {
        super::WatchdogAction::WakeMember {
            member,
            unread_seqs,
            ..
        } => {
            if let Some(target) = next.members.get_mut(member) {
                target.state = super::super::model::SwarmMemberState::Working;
                target.observed_ms = target.observed_ms.max(now_ms);
            }
            (
                alloc::format!("wake {member} (unread {unread_seqs:?})"),
                super::super::feed::MentionTarget::Member(member.clone()),
            )
        }
        super::WatchdogAction::DeadlockEscalation {
            waiting_members,
            reason,
        } => (
            alloc::format!("deadlock {waiting_members:?}: {reason}"),
            super::super::feed::MentionTarget::Role(super::super::model::SwarmRole::Coordinator),
        ),
        super::WatchdogAction::StaleObservationEscalation { member, reason, .. } => (
            alloc::format!("stale {member}: {reason}"),
            super::super::feed::MentionTarget::Role(super::super::model::SwarmRole::Coordinator),
        ),
        super::WatchdogAction::QuotaFailoverCandidate {
            member,
            board_cursor,
            ..
        } => (
            alloc::format!("quota_failover {member} (cursor {board_cursor})"),
            super::super::feed::MentionTarget::Role(super::super::model::SwarmRole::Coordinator),
        ),
        super::WatchdogAction::CapacityFailoverCandidate {
            member,
            failure_kind,
            consecutive_errors,
            checkpoint_commit,
            board_cursor,
            reason,
        } => {
            if let Some(target) = next.members.get_mut(member)
                && target.state.is_active()
                && !matches!(
                    target.state,
                    super::super::model::SwarmMemberState::PausedQuota { .. }
                )
            {
                target.state = super::super::model::SwarmMemberState::PausedQuota {
                    checkpoint_commit: checkpoint_commit.clone(),
                    board_cursor: *board_cursor,
                    reason: reason.clone(),
                    paused_ms: now_ms,
                };
                target.last_read_seq = *board_cursor;
                target.last_capacity_failure = Some(*failure_kind);
                target.observed_ms = target.observed_ms.max(now_ms);
            }
            (
                alloc::format!(
                    "capacity_failover {member} (kind={} errors={consecutive_errors} cursor={board_cursor})",
                    failure_kind.as_str()
                ),
                super::super::feed::MentionTarget::Role(
                    super::super::model::SwarmRole::Coordinator,
                ),
            )
        }
    }
}

// r[impl kiln.fleet.swarm.watchdog]
/// Evaluate the watchdog and, when `should_apply` is true, wake waiting members
/// with unread mentions and record one auditable `Watchdog` board entry
/// summarizing all emitted actions. Never mutates claims, scopes, or roles.
///
/// # Errors
/// Returns a diagnostic if appending the watchdog board entry exceeds bounds.
pub fn record_watchdog_pass(
    run: &super::super::model::SwarmRun,
    fleet_claims: &crate::claims::FleetClaimRegistry,
    should_apply: bool,
    now_ms: u64,
) -> crate::types::CoreResult<(
    super::super::model::SwarmRun,
    alloc::vec::Vec<super::WatchdogAction>,
    Option<super::super::feed::BoardPost>,
)> {
    let actions = evaluate_watchdog(run, fleet_claims, now_ms);
    if !should_apply || actions.is_empty() {
        return Ok((run.clone(), actions, None));
    }

    let mut next = run.clone();
    let mut mentions = alloc::vec::Vec::with_capacity(actions.len());
    let mut summaries = alloc::vec::Vec::with_capacity(actions.len());
    for action in &actions {
        let (summary_line, mention) = apply_watchdog_action(&mut next, action, now_ms);
        summaries.push(summary_line);
        if !mentions.contains(&mention) {
            mentions.push(mention);
        }
    }

    let summary = super::super::model::gamma::truncate_for_board(
        alloc::format!("watchdog: {}", summaries.join("; ")),
        super::super::model::MAX_POST_BODY_BYTES,
    );
    let post = next
        .board
        .append(super::super::feed::alpha::BoardAppendEntry {
            sender: "kiln-watchdog".to_string(),
            sender_role: super::super::model::SwarmRole::Coordinator,
            kind: super::super::feed::BoardPostKind::Watchdog,
            mentions,
            body: summary,
            in_reply_to: None,
            candidate_commit: None,
            posted_ms: now_ms,
        })?;
    next.updated_ms = next.updated_ms.max(now_ms);
    Ok((next, actions, Some(post)))
}
