struct TransitionPlan {
    outcome: super::VerdictOutcome,
    post_kind: super::super::feed::BoardPostKind,
    mentions: alloc::vec::Vec<super::super::feed::MentionTarget>,
    body: alloc::string::String,
    round_recorded: u32,
}

fn apply_request_changes(
    next: &mut super::super::model::SwarmRun,
    input: &super::SubmitVerdictInput,
    findings: &[alloc::string::String],
) -> TransitionPlan {
    let next_round = next.repair_round.saturating_add(1);
    next.repair_round = next_round;
    let joined = findings.join(" | ");
    let author = &input.author;
    let commit = &input.commit;
    if next_round <= next.config.max_repair_rounds {
        if let Some(target_author) = next.members.get_mut(author)
            && matches!(
                target_author.state,
                super::super::model::SwarmMemberState::Waiting { .. }
            )
        {
            target_author.state = super::super::model::SwarmMemberState::Working;
            target_author.observed_ms = target_author.observed_ms.max(input.now_ms);
        }
        TransitionPlan {
            outcome: super::VerdictOutcome::WakeAuthor {
                author: author.clone(),
                repair_round: next_round,
            },
            post_kind: super::super::feed::BoardPostKind::Verdict,
            mentions: alloc::vec![super::super::feed::MentionTarget::Member(author.clone())],
            body: alloc::format!(
                "REQUEST_CHANGES (round {next_round}/{}) for {author} @ {commit}: {joined}",
                next.config.max_repair_rounds
            ),
            round_recorded: next_round,
        }
    } else {
        let reason = alloc::format!(
            "repair rounds exhausted ({next_round} > {}) for {author} @ {commit}",
            next.config.max_repair_rounds
        );
        next.phase = super::super::model::SwarmRunPhase::Escalated;
        next.escalation_reason = Some(reason.clone());
        TransitionPlan {
            outcome: super::VerdictOutcome::Escalated {
                reason: reason.clone(),
                repair_round: next_round,
            },
            post_kind: super::super::feed::BoardPostKind::Decision,
            mentions: alloc::vec![super::super::feed::MentionTarget::Role(
                super::super::model::SwarmRole::Coordinator,
            )],
            body: alloc::format!("ESCALATED: {reason}; findings: {joined}"),
            round_recorded: next_round,
        }
    }
}

fn apply_decision(
    next: &mut super::super::model::SwarmRun,
    input: &super::SubmitVerdictInput,
) -> TransitionPlan {
    let author = &input.author;
    let commit = &input.commit;
    match &input.decision {
        super::VerdictDecision::Approve => {
            next.phase = super::super::model::SwarmRunPhase::ReadyForPublication;
            next.approved_commit = Some(commit.clone());
            TransitionPlan {
                outcome: super::VerdictOutcome::ReadyForPublication {
                    commit: commit.clone(),
                },
                post_kind: super::super::feed::BoardPostKind::Verdict,
                mentions: alloc::vec![super::super::feed::MentionTarget::Role(
                    super::super::model::SwarmRole::Coordinator,
                )],
                body: alloc::format!("APPROVE {author} @ {commit}"),
                round_recorded: next.repair_round,
            }
        }
        super::VerdictDecision::RequestChanges { findings } => {
            apply_request_changes(next, input, findings)
        }
        super::VerdictDecision::Blocked { reason } => {
            next.phase = super::super::model::SwarmRunPhase::Escalated;
            next.escalation_reason = Some(reason.clone());
            TransitionPlan {
                outcome: super::VerdictOutcome::Escalated {
                    reason: reason.clone(),
                    repair_round: next.repair_round,
                },
                post_kind: super::super::feed::BoardPostKind::Decision,
                mentions: alloc::vec![super::super::feed::MentionTarget::Role(
                    super::super::model::SwarmRole::Coordinator,
                )],
                body: alloc::format!("BLOCKED for {author} @ {commit}: {reason}"),
                round_recorded: next.repair_round,
            }
        }
    }
}

// r[impl kiln.fleet.swarm.verdict]
// r[impl kiln.fleet.swarm.verdict.scenario.repair_and_escalation]
/// Submit a structured verifier verdict bound to `commit` and `author`.
///
/// Enforces:
/// - `verifier` MUST be an active `SwarmRole::Verifier` distinct from `author`,
/// - `author` MUST be a `SwarmRole::Author` in the run,
/// - `commit` MUST be a full lowercase hex commit SHA (40 or 64 chars),
/// - `Approve` transitions the run to `ReadyForPublication` bound to `commit`,
/// - `RequestChanges` increments `repair_round`, wakes `author` if within
///   `max_repair_rounds`, or escalates the run when `max_repair_rounds` is
///   exceeded,
/// - `Blocked` escalates the run for operator decision.
///
/// # Errors
/// Refuses non-active runs, unknown or non-verifier submitters, unknown or
/// non-author targets, self-verification, malformed commits, empty/oversized
/// findings or block reasons, and board bounds.
pub fn submit_verdict(
    run: &super::super::model::SwarmRun,
    input: super::SubmitVerdictInput,
) -> crate::types::CoreResult<(
    super::super::model::SwarmRun,
    super::VerifierVerdict,
    super::VerdictOutcome,
    super::super::feed::BoardPost,
)> {
    super::alpha::validate_verdict_actors(run, &input)?;
    let mut next = run.clone();
    let plan = apply_decision(&mut next, &input);
    let body = super::super::model::gamma::truncate_for_board(
        plan.body,
        super::super::model::MAX_POST_BODY_BYTES,
    );
    let post = next
        .board
        .append(super::super::feed::alpha::BoardAppendEntry {
            sender: input.verifier.clone(),
            sender_role: super::super::model::SwarmRole::Verifier,
            kind: plan.post_kind,
            mentions: plan.mentions,
            body,
            in_reply_to: None,
            candidate_commit: Some(input.commit.clone()),
            posted_ms: input.now_ms,
        })?;
    let verdict = super::VerifierVerdict {
        seq: post.seq,
        verifier: input.verifier.clone(),
        author: input.author,
        commit: input.commit,
        repair_round: plan.round_recorded,
        decision: input.decision,
        recorded_ms: input.now_ms,
    };
    next.verdicts.push(verdict.clone());
    if let Some(member) = next.members.get_mut(&input.verifier) {
        member.last_post_seq = Some(post.seq);
        member.observed_ms = member.observed_ms.max(input.now_ms);
    }
    next.updated_ms = next.updated_ms.max(input.now_ms);
    Ok((next, verdict, plan.outcome, post))
}
