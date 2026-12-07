use alloc::string::ToString;

/// Deterministic session identity over the attempt and fence.
pub fn session_identity(
    attempt: &crate::types::ContentId,
    fence: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    crate::support::push_field(&mut bytes, super::FLEET_SESSION_SCHEMA, "session.identity")?;
    crate::support::push_field(&mut bytes, attempt.as_str(), "session.identity")?;
    bytes.extend_from_slice(&fence.to_be_bytes());
    crate::support::content_identity(&bytes)
}

/// Bind a new `Placing` session. Binding the identical session again changes nothing.
pub fn bind(
    ledger: &super::SessionLedger,
    session: super::FleetSession,
) -> crate::types::CoreResult<super::SessionLedger> {
    let fresh = super::FleetSession::placing(
        super::Placement {
            attempt: session.attempt.clone(),
            fence: session.fence,
            work: session.work.clone(),
            work_revision: session.work_revision,
            machine: session.machine.clone(),
            kind: session.kind.clone(),
        },
        session.created_ms,
    )?;
    let mut expected = fresh;
    expected.observed_ms = session.observed_ms;
    if session != expected {
        return Err(crate::support::refusal(
            "fleet_session_bind",
            "session",
            "only a fresh placing session with its derived identity can be bound",
        ));
    }
    if let Some(existing) = ledger.sessions.get(&session.identity) {
        if *existing == session {
            return Ok(ledger.clone());
        }
        return Err(crate::support::refusal(
            "fleet_session_bind",
            "session.identity",
            "a different session is already bound under this identity",
        ));
    }
    let live = ledger
        .sessions
        .values()
        .filter(|other| !other.state.is_ended());
    if live.clone().any(|other| other.attempt == session.attempt) {
        return Err(crate::support::refusal(
            "fleet_session_bind",
            "session.attempt",
            "the attempt already has a live session",
        ));
    }
    if live.count() >= super::MAX_LIVE_FLEET_SESSIONS {
        return Err(crate::support::refusal(
            "fleet_session_limit",
            "sessions",
            "live fleet sessions reached their bound",
        ));
    }
    let mut next = ledger.clone();
    next.placing.remove(&session.attempt);
    next.sessions.insert(session.identity.clone(), session);
    Ok(next)
}

/// Forget an issued `Place` that could not bind a session.
#[must_use]
pub fn clear_placing(
    ledger: &super::SessionLedger,
    attempt: &crate::types::ContentId,
) -> super::SessionLedger {
    let mut next = ledger.clone();
    next.placing.remove(attempt);
    next
}

enum ObservationStep {
    Unchanged,
    Transition(super::SessionState),
}

fn apply_observation(
    next_session: &mut super::FleetSession,
    state: &super::SessionState,
    observation: super::Observation,
    now_ms: u64,
) -> crate::types::CoreResult<ObservationStep> {
    let next_state = match observation {
        super::Observation::Started {
            agent_name,
            workspace,
        } => {
            if *state != super::SessionState::Placing {
                return Err(transition("the agent has already started"));
            }
            if !crate::support::bounded_token(&agent_name, super::MAX_SESSION_TEXT_BYTES) {
                return Err(crate::support::refusal(
                    "fleet_session",
                    "agent_name",
                    "agent name is empty, oversized or malformed",
                ));
            }
            workspace.validate()?;
            next_session.agent_name = Some(agent_name);
            next_session.workspace = Some(workspace);
            super::SessionState::Starting
        }
        super::Observation::StartFailed { reason } => match state {
            super::SessionState::Placing | super::SessionState::Starting => {
                super::SessionState::Failed {
                    cause: cause("start failed", &reason)?,
                }
            }
            super::SessionState::Prompted
            | super::SessionState::Working
            | super::SessionState::Blocked { .. }
            | super::SessionState::Ready { .. }
            | super::SessionState::HandoffReceived { .. }
            | super::SessionState::Captured
            | super::SessionState::Failed { .. }
            | super::SessionState::Cancelled { .. } => {
                return Err(transition("only a starting session can fail to start"));
            }
        },
        super::Observation::Prompted => {
            if !matches!(state, super::SessionState::Starting) && !state.promptable() {
                return Err(transition("the session cannot receive a prompt"));
            }
            next_session.prompt_pending = false;
            super::SessionState::Prompted
        }
        super::Observation::Status { status } => status_state(next_session, status, now_ms),
        super::Observation::Gone => match state {
            super::SessionState::Placing
            | super::SessionState::Starting
            | super::SessionState::Prompted
            | super::SessionState::Working
            | super::SessionState::Blocked { .. }
            | super::SessionState::Ready { .. } => super::SessionState::Failed {
                cause: "agent gone before handoff".to_string(),
            },
            super::SessionState::HandoffReceived { .. }
            | super::SessionState::Captured
            | super::SessionState::Failed { .. }
            | super::SessionState::Cancelled { .. } => state.clone(),
        },
        other @ (super::Observation::Handoff { .. }
        | super::Observation::Captured
        | super::Observation::CaptureFailed { .. }
        | super::Observation::Cancelled { .. }) => {
            return apply_terminal_observation(next_session, state, other);
        }
    };
    Ok(ObservationStep::Transition(next_state))
}

fn apply_terminal_observation(
    next_session: &mut super::FleetSession,
    state: &super::SessionState,
    observation: super::Observation,
) -> crate::types::CoreResult<ObservationStep> {
    let next_state = match observation {
        super::Observation::Handoff { commit: handed_off } => {
            if !is_commit_hex(&handed_off) {
                return Err(crate::support::refusal(
                    "fleet_session_handoff",
                    "commit",
                    "handoff commit must be a lowercase hexadecimal object id",
                ));
            }
            match state {
                super::SessionState::HandoffReceived { commit: existing }
                    if *existing == handed_off =>
                {
                    return Ok(ObservationStep::Unchanged);
                }
                super::SessionState::Prompted
                | super::SessionState::Working
                | super::SessionState::Blocked { .. }
                | super::SessionState::Ready { .. } => {
                    super::SessionState::HandoffReceived { commit: handed_off }
                }
                super::SessionState::Placing
                | super::SessionState::Starting
                | super::SessionState::HandoffReceived { .. }
                | super::SessionState::Captured
                | super::SessionState::Failed { .. }
                | super::SessionState::Cancelled { .. } => {
                    return Err(transition("the session cannot hand off"));
                }
            }
        }
        super::Observation::Captured => match state {
            super::SessionState::HandoffReceived { .. } => {
                next_session.capture_pending = false;
                super::SessionState::Captured
            }
            super::SessionState::Captured => return Ok(ObservationStep::Unchanged),
            super::SessionState::Placing
            | super::SessionState::Starting
            | super::SessionState::Prompted
            | super::SessionState::Working
            | super::SessionState::Blocked { .. }
            | super::SessionState::Ready { .. }
            | super::SessionState::Failed { .. }
            | super::SessionState::Cancelled { .. } => {
                return Err(transition("only a received handoff can be captured"));
            }
        },
        super::Observation::CaptureFailed { reason } => match state {
            super::SessionState::HandoffReceived { .. } => {
                next_session.capture_pending = false;
                super::SessionState::Failed {
                    cause: cause("capture failed", &reason)?,
                }
            }
            super::SessionState::Placing
            | super::SessionState::Starting
            | super::SessionState::Prompted
            | super::SessionState::Working
            | super::SessionState::Blocked { .. }
            | super::SessionState::Ready { .. }
            | super::SessionState::Captured
            | super::SessionState::Failed { .. }
            | super::SessionState::Cancelled { .. } => {
                return Err(transition("only a received handoff can fail capture"));
            }
        },
        super::Observation::Cancelled { cause: reason } => match state {
            super::SessionState::Cancelled { .. } => return Ok(ObservationStep::Unchanged),
            super::SessionState::Captured | super::SessionState::Failed { .. } => {
                return Err(transition("the session has already ended"));
            }
            super::SessionState::Placing
            | super::SessionState::Starting
            | super::SessionState::Prompted
            | super::SessionState::Working
            | super::SessionState::Blocked { .. }
            | super::SessionState::Ready { .. }
            | super::SessionState::HandoffReceived { .. } => super::SessionState::Cancelled {
                cause: cause("cancelled", &reason)?,
            },
        },
        super::Observation::Started { .. }
        | super::Observation::StartFailed { .. }
        | super::Observation::Prompted
        | super::Observation::Status { .. }
        | super::Observation::Gone => state.clone(),
    };
    Ok(ObservationStep::Transition(next_state))
}

// r[impl kiln.fleet.dispatch]
/// Admit one observation of a session.
pub fn observe(
    ledger: &super::SessionLedger,
    session: &crate::types::ContentId,
    observation: super::Observation,
    now_ms: u64,
) -> crate::types::CoreResult<super::SessionLedger> {
    let current = ledger.sessions.get(session).ok_or_else(|| {
        crate::support::refusal("fleet_session_unknown", "session", "no such fleet session")
    })?;
    let mut next_session = current.clone();
    next_session.observed_ms = current.observed_ms.max(now_ms);
    if matches!(
        observation,
        super::Observation::Started { .. }
            | super::Observation::Prompted
            | super::Observation::Status { .. }
            | super::Observation::Handoff { .. }
    ) {
        next_session.stale_decision_raised = false;
        next_session.stale_renewals_remaining = 0;
        next_session.stale_wait_until_renewal = false;
    }
    let state = &current.state;
    let next_state = match apply_observation(&mut next_session, state, observation, now_ms)? {
        ObservationStep::Unchanged => return Ok(ledger.clone()),
        ObservationStep::Transition(s) => s,
    };
    if core::mem::discriminant(&next_state) != core::mem::discriminant(state) {
        next_session.decision_raised = false;
    }
    next_session.state = next_state;
    let mut next = ledger.clone();
    next.sessions.insert(session.clone(), next_session);
    Ok(next)
}

fn status_state(
    session: &mut super::FleetSession,
    status: super::AgentStatus,
    now_ms: u64,
) -> super::SessionState {
    let state = session.state.clone();
    if !state.promptable() {
        return state;
    }
    match (status, &state) {
        (super::AgentStatus::Working, _) => {
            session.worked = true;
            super::SessionState::Working
        }
        (super::AgentStatus::Blocked, super::SessionState::Blocked { .. })
        | (
            super::AgentStatus::Idle | super::AgentStatus::Done,
            super::SessionState::Ready { .. },
        )
        | (super::AgentStatus::Unknown, _) => state,
        (super::AgentStatus::Blocked, _) => super::SessionState::Blocked { since_ms: now_ms },
        (super::AgentStatus::Idle | super::AgentStatus::Done, _) => {
            super::SessionState::Ready { since_ms: now_ms }
        }
    }
}

fn cause(prefix: &str, reason: &str) -> crate::types::CoreResult<alloc::string::String> {
    let text = alloc::format!("{prefix}: {reason}");
    if reason.trim().is_empty() || !crate::support::bounded_line(&text, super::MAX_CAUSE_BYTES) {
        return Err(crate::support::refusal(
            "fleet_session_cause",
            "cause",
            "cause is empty, oversized or contains a control character",
        ));
    }
    Ok(text)
}

pub(super) fn is_commit_hex(value: &str) -> bool {
    matches!(
        value.len(),
        super::GIT_SHA1_HEX_BYTES | super::GIT_SHA256_HEX_BYTES
    ) && value
        .bytes()
        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn transition(message: &str) -> crate::types::Diagnostic {
    crate::support::refusal("fleet_session_transition", "observation", message)
}
