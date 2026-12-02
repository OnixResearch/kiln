/// Record effects a shell has performed using [`super::FleetPolicy::default`].
pub fn record_issued(
    input: &super::TickInput<'_>,
    effects: &[super::FleetEffect],
) -> crate::types::CoreResult<super::SessionLedger> {
    record_issued_with_policy(input, effects, &super::FleetPolicy::default())
}

/// Record performed effects under `policy`.
pub fn record_issued_with_policy(
    input: &super::TickInput<'_>,
    effects: &[super::FleetEffect],
    policy: &super::FleetPolicy,
) -> crate::types::CoreResult<super::SessionLedger> {
    let mut ledger = input.ledger.clone();
    apply_stale_answers(&mut ledger, input, effects, policy);
    for effect in effects {
        apply_effect(&mut ledger, input, effect)?;
    }
    let attempts = input.attempts;
    ledger.placing.retain(|attempt, fence| {
        attempts.iter().any(|view| {
            &view.attempt == attempt && view.fence == *fence && view.is_placeable(input.now_ms)
        })
    });
    Ok(ledger)
}

fn apply_stale_answers(
    ledger: &mut super::SessionLedger,
    input: &super::TickInput<'_>,
    effects: &[super::FleetEffect],
    policy: &super::FleetPolicy,
) {
    for current in ledger.sessions.values_mut() {
        if !current.is_observation_stale(input.now_ms, policy) {
            continue;
        }
        let Some((decision, action)) = pending_stale_answer(current, input.decisions) else {
            continue;
        };
        let decision_id = decision.identity.clone();
        match action {
            crate::decision::StaleDecisionAction::KeepWaiting => {
                current.stale_handled_decision = Some(decision_id);
                current.stale_renewals_remaining = policy.stale_keep_waiting_leases;
                current.stale_decision_raised = false;
                current.stale_wait_until_renewal = false;
            }
            crate::decision::StaleDecisionAction::LetLeaseLapse => {
                current.stale_handled_decision = Some(decision_id);
                current.stale_renewals_remaining = 0;
                current.stale_decision_raised = true;
                current.stale_wait_until_renewal = false;
            }
            crate::decision::StaleDecisionAction::Cancel => {
                let is_cancelled = effects.iter().any(|effect| {
                    matches!(
                        effect,
                        super::FleetEffect::Cancel { attempt, fence, .. }
                            if *attempt == current.attempt && *fence == current.fence
                    )
                });
                if is_cancelled || current.cancel_requested {
                    current.stale_handled_decision = Some(decision_id);
                    current.stale_renewals_remaining = 0;
                    current.stale_decision_raised = true;
                    current.stale_wait_until_renewal = false;
                }
            }
        }
    }
}

fn apply_renew_effect(
    ledger: &mut super::SessionLedger,
    input: &super::TickInput<'_>,
    attempt: &crate::types::ContentId,
    fence: u64,
) -> crate::types::CoreResult<()> {
    let lease = input
        .attempts
        .iter()
        .find(|view| &view.attempt == attempt && view.fence == fence)
        .map(|view| view.lease_expires_ms)
        .ok_or_else(|| {
            crate::support::refusal(
                "fleet_session_effect",
                "attempt",
                "renewal names an attempt the tick does not hold",
            )
        })?;
    for current in ledger
        .sessions
        .values_mut()
        .filter(|current| &current.attempt == attempt && current.fence == fence)
    {
        current.renew_requested_for = Some(lease);
        if current.stale_renewals_remaining > 0 {
            current.stale_renewals_remaining = current.stale_renewals_remaining.saturating_sub(1);
            if current.stale_renewals_remaining == 0 {
                current.stale_wait_until_renewal = true;
            }
        }
    }
    Ok(())
}

fn apply_effect(
    ledger: &mut super::SessionLedger,
    input: &super::TickInput<'_>,
    effect: &super::FleetEffect,
) -> crate::types::CoreResult<()> {
    match effect {
        super::FleetEffect::ClaimNext => {}
        super::FleetEffect::Place { attempt, fence } => {
            ledger.placing.insert(attempt.clone(), *fence);
        }
        super::FleetEffect::Prompt { session, .. } => {
            let delivered = {
                let current = session_mut(ledger, session)?;
                pending_answer(current, input.decisions).map(|d| d.identity.clone())
            };
            let current = session_mut(ledger, session)?;
            current.prompt_pending = true;
            match delivered {
                Some(decision) => current.delivered_decision = Some(decision),
                None => current.nudges = current.nudges.saturating_add(1),
            }
        }
        super::FleetEffect::Renew { attempt, fence } => {
            apply_renew_effect(ledger, input, attempt, *fence)?;
        }
        super::FleetEffect::Capture { session, .. } => {
            session_mut(ledger, session)?.capture_pending = true;
        }
        super::FleetEffect::RaiseDecision { session, question } => {
            let current = session_mut(ledger, session)?;
            if crate::decision::is_stale_observation_question(question) {
                current.stale_decision_raised = true;
                current.stale_wait_until_renewal = false;
            } else {
                current.decision_raised = true;
            }
        }
        super::FleetEffect::Cancel { attempt, fence, .. } => {
            for current in ledger
                .sessions
                .values_mut()
                .filter(|current| &current.attempt == attempt && current.fence == *fence)
            {
                current.cancel_requested = true;
            }
        }
        super::FleetEffect::Stop { session } => {
            session_mut(ledger, session)?.stop_requested = true;
        }
    }
    Ok(())
}

fn session_mut<'a>(
    ledger: &'a mut super::SessionLedger,
    session: &crate::types::ContentId,
) -> crate::types::CoreResult<&'a mut super::FleetSession> {
    ledger.sessions.get_mut(session).ok_or_else(|| {
        crate::support::refusal(
            "fleet_session_effect",
            "session",
            "effect names an unknown session",
        )
    })
}

pub(super) fn pending_answer<'a>(
    session: &super::FleetSession,
    decisions: &'a crate::decision::DecisionLedger,
) -> Option<&'a crate::decision::Decision> {
    decisions
        .decisions
        .values()
        .filter(|decision| {
            decision.session == session.identity
                && decision.answer.is_some()
                && !crate::decision::is_stale_observation_decision(decision)
        })
        .max_by(|left, right| {
            left.raised_ms
                .cmp(&right.raised_ms)
                .then_with(|| left.identity.cmp(&right.identity))
        })
        .filter(|decision| session.delivered_decision.as_ref() != Some(&decision.identity))
}

pub(super) fn pending_stale_answer<'a>(
    session: &super::FleetSession,
    decisions: &'a crate::decision::DecisionLedger,
) -> Option<(
    &'a crate::decision::Decision,
    crate::decision::StaleDecisionAction,
)> {
    let decision = decisions
        .decisions
        .values()
        .filter(|decision| {
            decision.session == session.identity
                && decision.answer.is_some()
                && crate::decision::is_stale_observation_decision(decision)
        })
        .max_by(|left, right| {
            left.raised_ms
                .cmp(&right.raised_ms)
                .then_with(|| left.identity.cmp(&right.identity))
        })?;
    if session.stale_handled_decision.as_ref() == Some(&decision.identity) {
        return None;
    }
    let answer = decision.answer.as_ref()?;
    crate::decision::parse_stale_decision_action(&answer.text).map(|action| (decision, action))
}

pub(super) fn stale_observation_question(
    session: &super::FleetSession,
    age_ms: u64,
) -> alloc::string::String {
    bounded_question(alloc::format!(
        "{} on {} (attempt {}, fence {}) has been unobserved for {} minutes. Answer with: keep waiting, cancel, or let the lease lapse.",
        session.kind,
        session.machine,
        crate::support::short(&session.attempt, super::QUESTION_ATTEMPT_CHARS),
        session.fence,
        age_ms / super::MS_PER_MINUTE,
    ))
}

pub(super) fn blocked_question(
    session: &super::FleetSession,
    blocked_ms: u64,
) -> alloc::string::String {
    bounded_question(alloc::format!(
        "{} on {} is blocked on attempt {} (fence {}) for {} minutes. Read its pane and answer its question, or cancel the attempt.",
        session.kind,
        session.machine,
        crate::support::short(&session.attempt, super::QUESTION_ATTEMPT_CHARS),
        session.fence,
        blocked_ms / super::MS_PER_MINUTE,
    ))
}

pub(super) fn idle_question(session: &super::FleetSession) -> alloc::string::String {
    bounded_question(alloc::format!(
        "{} on {} is idle without a handoff on attempt {} (fence {}) after {} nudges. Answer with guidance, or cancel the attempt.",
        session.kind,
        session.machine,
        crate::support::short(&session.attempt, super::QUESTION_ATTEMPT_CHARS),
        session.fence,
        session.nudges,
    ))
}

fn bounded_question(mut question: alloc::string::String) -> alloc::string::String {
    if question.len() > crate::decision::MAX_QUESTION_BYTES {
        let mut end = crate::decision::MAX_QUESTION_BYTES;
        while !question.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        question.truncate(end);
    }
    question
}
