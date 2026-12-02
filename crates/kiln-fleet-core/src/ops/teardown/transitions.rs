/// Pure reducer advancing one attempt's finalizer lifecycle state machine.
pub fn step_finalizers(
    state: &super::FinalizerState,
    cmd: super::FinalizerCommand,
) -> Result<
    (
        super::FinalizerState,
        alloc::vec::Vec<super::FinalizerEffect>,
    ),
    super::FinalizerError,
> {
    match cmd {
        super::FinalizerCommand::Attach { key } => step_attach(state, key),
        super::FinalizerCommand::RequestFinish { target, now_ms } => {
            step_request_finish(state, target, now_ms)
        }
        super::FinalizerCommand::Complete { key, now_ms } => step_complete(state, key, now_ms),
        super::FinalizerCommand::FailAttempt { key, error, now_ms } => {
            step_fail_attempt(state, key, error, now_ms)
        }
        super::FinalizerCommand::OperatorForceClear {
            key,
            operator,
            reason,
            now_ms,
        } => step_force_clear(state, key, operator, reason, now_ms),
    }
}

fn step_attach(
    state: &super::FinalizerState,
    key: super::FinalizerKey,
) -> Result<
    (
        super::FinalizerState,
        alloc::vec::Vec<super::FinalizerEffect>,
    ),
    super::FinalizerError,
> {
    if state.phase != super::AttemptLifecyclePhase::Running {
        return Err(super::FinalizerError::InvalidPhaseForAttach);
    }
    let mut next = state.clone();
    next.pending.insert(key);
    Ok((next, alloc::vec::Vec::new()))
}

fn step_request_finish(
    state: &super::FinalizerState,
    target: super::TargetOutcome,
    now_ms: u64,
) -> Result<
    (
        super::FinalizerState,
        alloc::vec::Vec<super::FinalizerEffect>,
    ),
    super::FinalizerError,
> {
    match &state.phase {
        super::AttemptLifecyclePhase::Running => {
            let mut next = state.clone();
            if next.pending.is_empty() {
                next.phase = super::AttemptLifecyclePhase::Terminal {
                    outcome: target,
                    completed_ms: now_ms,
                    force_cleared: next.force_clear_audit.is_some(),
                };
                return Ok((next, alloc::vec::Vec::new()));
            }
            next.phase = super::AttemptLifecyclePhase::Terminating {
                target,
                started_ms: now_ms,
            };
            let effects = next
                .pending
                .iter()
                .map(|&key| super::FinalizerEffect::RunFinalizer {
                    key,
                    attempt: next
                        .attempts
                        .get(&key)
                        .copied()
                        .unwrap_or(0)
                        .saturating_add(1),
                    not_before_ms: now_ms,
                })
                .collect();
            Ok((next, effects))
        }
        super::AttemptLifecyclePhase::Terminating { .. }
        | super::AttemptLifecyclePhase::FinalizerStuck { .. }
        | super::AttemptLifecyclePhase::Terminal { .. } => {
            Ok((state.clone(), alloc::vec::Vec::new()))
        }
    }
}

fn step_complete(
    state: &super::FinalizerState,
    key: super::FinalizerKey,
    now_ms: u64,
) -> Result<
    (
        super::FinalizerState,
        alloc::vec::Vec<super::FinalizerEffect>,
    ),
    super::FinalizerError,
> {
    match &state.phase {
        super::AttemptLifecyclePhase::Running => {
            Err(super::FinalizerError::InvalidPhaseForComplete)
        }
        super::AttemptLifecyclePhase::Terminal { .. } => {
            Ok((state.clone(), alloc::vec::Vec::new()))
        }
        super::AttemptLifecyclePhase::Terminating { target, .. } => {
            if !state.pending.contains(&key) {
                return Ok((state.clone(), alloc::vec::Vec::new()));
            }
            let mut next = state.clone();
            next.pending.remove(&key);
            if next.pending.is_empty() {
                next.phase = super::AttemptLifecyclePhase::Terminal {
                    outcome: *target,
                    completed_ms: now_ms,
                    force_cleared: next.force_clear_audit.is_some(),
                };
            }
            Ok((next, alloc::vec::Vec::new()))
        }
        super::AttemptLifecyclePhase::FinalizerStuck {
            target, stuck_key, ..
        } => {
            if !state.pending.contains(&key) {
                return Ok((state.clone(), alloc::vec::Vec::new()));
            }
            let mut next = state.clone();
            next.pending.remove(&key);
            if next.pending.is_empty() {
                next.phase = super::AttemptLifecyclePhase::Terminal {
                    outcome: *target,
                    completed_ms: now_ms,
                    force_cleared: next.force_clear_audit.is_some(),
                };
            } else if *stuck_key == key {
                next.phase = super::AttemptLifecyclePhase::Terminating {
                    target: *target,
                    started_ms: now_ms,
                };
            }
            Ok((next, alloc::vec::Vec::new()))
        }
    }
}

fn step_fail_attempt(
    state: &super::FinalizerState,
    key: super::FinalizerKey,
    error: alloc::string::String,
    now_ms: u64,
) -> Result<
    (
        super::FinalizerState,
        alloc::vec::Vec<super::FinalizerEffect>,
    ),
    super::FinalizerError,
> {
    if !crate::support::bounded_line(&error, super::MAX_FINALIZER_ERROR_BYTES) {
        return Err(super::FinalizerError::InvalidErrorMessage);
    }
    let super::AttemptLifecyclePhase::Terminating { target, .. } = state.phase else {
        return Err(super::FinalizerError::InvalidPhaseForFailAttempt);
    };
    if !state.pending.contains(&key) {
        return Err(super::FinalizerError::FinalizerNotPending { key });
    }

    let mut next = state.clone();
    let prev_attempts = next.attempts.get(&key).copied().unwrap_or(0);
    let next_attempts = prev_attempts
        .saturating_add(1)
        .min(super::MAX_FINALIZER_ATTEMPTS);
    next.attempts.insert(key, next_attempts);

    if next_attempts < super::MAX_FINALIZER_ATTEMPTS {
        let delay = super::retry_delay_ms(next_attempts);
        let effect = super::FinalizerEffect::RunFinalizer {
            key,
            attempt: next_attempts.saturating_add(1),
            not_before_ms: now_ms.saturating_add(delay),
        };
        Ok((next, alloc::vec![effect]))
    } else {
        next.phase = super::AttemptLifecyclePhase::FinalizerStuck {
            target,
            stuck_key: key,
            last_error: error.clone(),
        };
        let effect = super::FinalizerEffect::EmitStuckAlert {
            key,
            last_error: error,
        };
        Ok((next, alloc::vec![effect]))
    }
}

fn step_force_clear(
    state: &super::FinalizerState,
    key: super::FinalizerKey,
    operator: alloc::string::String,
    reason: alloc::string::String,
    now_ms: u64,
) -> Result<
    (
        super::FinalizerState,
        alloc::vec::Vec<super::FinalizerEffect>,
    ),
    super::FinalizerError,
> {
    if !crate::support::bounded_line(&operator, super::MAX_FORCE_CLEAR_OPERATOR_BYTES) {
        return Err(super::FinalizerError::InvalidForceClearOperator);
    }
    if !crate::support::bounded_line(&reason, super::MAX_FORCE_CLEAR_REASON_BYTES) {
        return Err(super::FinalizerError::InvalidForceClearReason);
    }

    let (target, is_cleared_stuck_key) = match &state.phase {
        super::AttemptLifecyclePhase::Terminating { target, .. } => (*target, false),
        super::AttemptLifecyclePhase::FinalizerStuck {
            target, stuck_key, ..
        } => (*target, *stuck_key == key),
        super::AttemptLifecyclePhase::Running | super::AttemptLifecyclePhase::Terminal { .. } => {
            return Err(super::FinalizerError::InvalidPhaseForForceClear);
        }
    };

    if !state.pending.contains(&key) {
        return Err(super::FinalizerError::FinalizerNotPending { key });
    }

    let mut next = state.clone();
    next.pending.remove(&key);
    next.force_clear_audit = Some(super::ForceClearAudit {
        key,
        operator: operator.clone(),
        reason: reason.clone(),
        cleared_ms: now_ms,
    });

    if next.pending.is_empty() {
        next.phase = super::AttemptLifecyclePhase::Terminal {
            outcome: target,
            completed_ms: now_ms,
            force_cleared: true,
        };
    } else if is_cleared_stuck_key {
        next.phase = super::AttemptLifecyclePhase::Terminating {
            target,
            started_ms: now_ms,
        };
    }

    let effect = super::FinalizerEffect::RecordForceClear {
        key,
        operator,
        reason,
    };
    Ok((next, alloc::vec![effect]))
}
