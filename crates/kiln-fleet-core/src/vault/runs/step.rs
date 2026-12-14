use alloc::string::ToString;

// r[impl kiln.fleet.dispatch]
/// Plan one dispatch tick. Pure and deterministic over the recorded state.
#[must_use]
pub fn plan_tick(
    input: &super::TickInput<'_>,
    policy: &super::FleetPolicy,
) -> alloc::vec::Vec<super::FleetEffect> {
    let now_ms = input.now_ms;
    let ledger = input.ledger;
    let unplaced: alloc::vec::Vec<&super::AttemptView> = input
        .attempts
        .iter()
        .filter(|view| view.is_placeable(now_ms) && ledger.for_attempt(&view.attempt).is_none())
        .collect();
    let mut effects = alloc::vec::Vec::with_capacity(
        1usize
            .saturating_add(unplaced.len())
            .saturating_add(ledger.sessions.len().saturating_mul(2)),
    );

    let starting = ledger
        .sessions
        .values()
        .filter(|session| {
            !session.stop_requested
                && matches!(
                    session.state,
                    super::SessionState::Placing | super::SessionState::Starting
                )
        })
        .count();
    let committed = starting.saturating_add(unplaced.len());
    if input.ready_work > 0 && usize::try_from(input.free_slots).is_ok_and(|free| free > committed)
    {
        effects.push(super::FleetEffect::ClaimNext);
    }
    for view in unplaced {
        if ledger.placing.get(&view.attempt) != Some(&view.fence) {
            effects.push(super::FleetEffect::Place {
                attempt: view.attempt.clone(),
                fence: view.fence,
            });
        }
    }

    for session in ledger.sessions.values() {
        let active = input
            .attempts
            .iter()
            .find(|view| view.attempt == session.attempt && view.fence == session.fence)
            .filter(|view| view.is_active(now_ms));
        effects.extend(plan_session(session, active, input, policy));
    }
    effects
}

fn plan_session(
    session: &super::FleetSession,
    active: Option<&super::AttemptView>,
    input: &super::TickInput<'_>,
    policy: &super::FleetPolicy,
) -> alloc::vec::Vec<super::FleetEffect> {
    let now_ms = input.now_ms;
    let stop = super::FleetEffect::Stop {
        session: session.identity.clone(),
    };
    let mut effects = alloc::vec::Vec::with_capacity(2);
    match (&session.state, active) {
        (super::SessionState::Failed { cause }, _) => {
            if let Some(view) = active
                && !session.cancel_requested
            {
                effects.push(super::FleetEffect::Cancel {
                    attempt: view.attempt.clone(),
                    fence: view.fence,
                    cause: cause.clone(),
                });
            }
            if !session.stop_requested {
                effects.push(stop);
            }
        }
        (super::SessionState::Cancelled { .. }, _) | (_, None) => {
            if !session.stop_requested {
                effects.push(stop);
            }
        }
        (super::SessionState::Captured, Some(view)) => {
            if is_renewal_due(session, view, now_ms, policy) {
                effects.push(super::FleetEffect::Renew {
                    attempt: view.attempt.clone(),
                    fence: view.fence,
                });
            }
        }
        (state, Some(view)) => {
            if session.is_observation_stale(now_ms, policy) {
                return plan_stale_session(session, view, input, policy);
            }
            if state.renews() && is_renewal_due(session, view, now_ms, policy) {
                effects.push(super::FleetEffect::Renew {
                    attempt: view.attempt.clone(),
                    fence: view.fence,
                });
            }
            if let Some(effect) = plan_agent(session, input, policy) {
                effects.push(effect);
            }
        }
    }
    effects
}

fn plan_stale_session(
    session: &super::FleetSession,
    view: &super::AttemptView,
    input: &super::TickInput<'_>,
    policy: &super::FleetPolicy,
) -> alloc::vec::Vec<super::FleetEffect> {
    let now_ms = input.now_ms;
    let mut effects = alloc::vec::Vec::with_capacity(2);
    if let Some((_decision, action)) = super::commit::pending_stale_answer(session, input.decisions)
    {
        match action {
            crate::decision::StaleDecisionAction::Cancel => {
                if !session.cancel_requested {
                    effects.push(super::FleetEffect::Cancel {
                        attempt: view.attempt.clone(),
                        fence: view.fence,
                        cause: "operator cancelled unobserved session".to_string(),
                    });
                }
                if !session.stop_requested {
                    effects.push(super::FleetEffect::Stop {
                        session: session.identity.clone(),
                    });
                }
            }
            crate::decision::StaleDecisionAction::LetLeaseLapse => {}
            crate::decision::StaleDecisionAction::KeepWaiting => {
                if session.state.renews() && is_renewal_due(session, view, now_ms, policy) {
                    effects.push(super::FleetEffect::Renew {
                        attempt: view.attempt.clone(),
                        fence: view.fence,
                    });
                }
            }
        }
        return effects;
    }
    if session.stale_renewals_remaining > 0 {
        if session.state.renews() && is_renewal_due(session, view, now_ms, policy) {
            effects.push(super::FleetEffect::Renew {
                attempt: view.attempt.clone(),
                fence: view.fence,
            });
        }
        return effects;
    }
    if session.stale_wait_until_renewal && !is_renewal_due(session, view, now_ms, policy) {
        return effects;
    }
    if !session.stale_decision_raised
        && input
            .decisions
            .open_for_session(&session.identity)
            .is_none()
    {
        effects.push(super::FleetEffect::RaiseDecision {
            session: session.identity.clone(),
            question: super::commit::session_question(
                session,
                super::commit::SessionQuestion::StaleObservation {
                    age_ms: session.observation_age_ms(now_ms),
                },
            ),
        });
    }
    effects
}

fn is_renewal_due(
    session: &super::FleetSession,
    view: &super::AttemptView,
    now_ms: u64,
    policy: &super::FleetPolicy,
) -> bool {
    view.lease_expires_ms.saturating_sub(now_ms) <= policy.renew_before_ms
        && session.renew_requested_for != Some(view.lease_expires_ms)
}

fn plan_agent(
    session: &super::FleetSession,
    input: &super::TickInput<'_>,
    policy: &super::FleetPolicy,
) -> Option<super::FleetEffect> {
    let now_ms = input.now_ms;
    if let super::SessionState::HandoffReceived { commit } = &session.state {
        return (!session.capture_pending).then(|| super::FleetEffect::Capture {
            session: session.identity.clone(),
            commit: commit.clone(),
        });
    }
    if !session.state.promptable() || session.prompt_pending {
        return None;
    }
    if let Some(decision) = super::commit::pending_answer(session, input.decisions) {
        return crate::decision::answer_prompt(decision).map(|text| super::FleetEffect::Prompt {
            session: session.identity.clone(),
            text,
        });
    }
    let can_raise = !session.decision_raised
        && input
            .decisions
            .open_for_session(&session.identity)
            .is_none();
    match session.state {
        super::SessionState::Blocked { since_ms }
            if can_raise && now_ms.saturating_sub(since_ms) >= policy.blocked_decision_after_ms =>
        {
            Some(super::FleetEffect::RaiseDecision {
                session: session.identity.clone(),
                question: super::commit::session_question(
                    session,
                    super::commit::SessionQuestion::Blocked {
                        blocked_ms: now_ms.saturating_sub(since_ms),
                    },
                ),
            })
        }
        super::SessionState::Ready { since_ms }
            if session.worked && now_ms.saturating_sub(since_ms) >= policy.nudge_after_ms =>
        {
            plan_ready_nudge_or_decision(session, policy, can_raise)
        }
        super::SessionState::Blocked { .. }
        | super::SessionState::Ready { .. }
        | super::SessionState::Placing
        | super::SessionState::Starting
        | super::SessionState::Prompted
        | super::SessionState::Working
        | super::SessionState::HandoffReceived { .. }
        | super::SessionState::Captured
        | super::SessionState::Failed { .. }
        | super::SessionState::Cancelled { .. } => None,
    }
}

fn plan_ready_nudge_or_decision(
    session: &super::FleetSession,
    policy: &super::FleetPolicy,
    can_raise: bool,
) -> Option<super::FleetEffect> {
    if session.nudges < policy.max_nudges {
        let handoff = crate::prompt::HandoffInstructions::default();
        Some(super::FleetEffect::Prompt {
            session: session.identity.clone(),
            text: crate::prompt::render_nudge(&crate::prompt::NudgePromptInput {
                attempt: &session.attempt,
                fence: session.fence,
                branch: session
                    .workspace
                    .as_ref()
                    .map(|workspace| workspace.branch.as_str()),
                nudge: session.nudges.saturating_add(1),
                max_nudges: policy.max_nudges,
                handoff: &handoff,
            }),
        })
    } else if can_raise {
        Some(super::FleetEffect::RaiseDecision {
            session: session.identity.clone(),
            question: super::commit::session_question(
                session,
                super::commit::SessionQuestion::Idle,
            ),
        })
    } else {
        None
    }
}
