fn resolve_cleanup_commit(
    input: &super::four::FinalizerCleanupInput,
    prepared: &super::four::PreparedCleanup,
    commit_obs: transactional_reconciliation_core::CommitObservation,
) -> Result<super::four::FinalizerCleanupDecision, super::one::RolloutReconcileError> {
    let mut persistence =
        transactional_reconciliation_core::classify_commit(prepared.binding, commit_obs);
    if persistence.quarantine() != transactional_reconciliation_core::QuarantineStatus::Clear
        && let Some(read_back) = input.read_back_observation
    {
        persistence =
            transactional_reconciliation_core::reconcile_read_back(persistence, read_back)?;
    }
    if persistence.quarantine() != transactional_reconciliation_core::QuarantineStatus::Clear {
        return Ok(super::four::FinalizerCleanupDecision::ReconcileOnly {
            persistence,
            reopen_intent: persistence.reopen_intent(),
        });
    }
    if persistence.state() == transactional_reconciliation_core::PersistenceState::NotPublished {
        return Ok(super::four::FinalizerCleanupDecision::RepublishRequired { persistence });
    }
    let published =
        transactional_reconciliation_core::admit_published(persistence, prepared.reservation)?;
    let terminal_obs = super::three::build_terminal_observation(
        super::four::FINALIZER_RECEIPT_DOMAIN,
        &[input.attempt_id.as_bytes(), input.key.as_str().as_bytes()],
        prepared.reservation,
        input.terminal_observation.as_ref(),
    )?;
    match transactional_reconciliation_core::recover_attempt(prepared.reservation, terminal_obs) {
        transactional_reconciliation_core::RecoveryDecision::Terminal(terminal) => {
            Ok(super::four::FinalizerCleanupDecision::Settled {
                published,
                terminal,
            })
        }
        transactional_reconciliation_core::RecoveryDecision::PendingUnobserved => {
            Ok(super::four::FinalizerCleanupDecision::ReconcileOnly {
                persistence,
                reopen_intent: None,
            })
        }
    }
}

fn dispatch_foreign_cleanup(
    input: &super::four::FinalizerCleanupInput,
    prepared: super::four::PreparedCleanup,
    foreign_attempt_key: &str,
    attempt_number: u32,
) -> Result<super::four::FinalizerCleanupDecision, super::one::RolloutReconcileError> {
    if !crate::support::bounded_line(foreign_attempt_key, super::one::MAX_ROLLOUT_TEXT_BYTES) {
        return Err(super::one::RolloutReconcileError::InvalidInput(
            "foreign_attempt_key",
        ));
    }
    let foreign_id = super::one::derive_rollout_identity(
        super::four::FINALIZER_ATTEMPT_DOMAIN,
        &[
            input.attempt_id.as_bytes(),
            input.key.as_str().as_bytes(),
            foreign_attempt_key.as_bytes(),
        ],
    )?;
    let foreign_res = transactional_reconciliation_core::reserve_attempt(
        &prepared.plan,
        prepared.operation_id,
        foreign_id,
    )?;
    let dispatch = transactional_reconciliation_core::admit_dispatch(
        &prepared.plan,
        &prepared.current_facts,
        prepared.reservation,
        transactional_reconciliation_core::ReservationObservation::Foreign(foreign_res),
    )?;
    Ok(super::four::FinalizerCleanupDecision::ExecuteCleanup {
        plan: prepared.plan,
        reservation: prepared.reservation,
        binding: prepared.binding,
        dispatch,
        attempt_number,
    })
}

fn select_cleanup_dispatch(
    input: &super::four::FinalizerCleanupInput,
    prepared: super::four::PreparedCleanup,
) -> Result<super::four::FinalizerCleanupDecision, super::one::RolloutReconcileError> {
    let attempt_number = input.failed_attempts.saturating_add(1);
    match &input.reservation_state {
        super::one::RolloutReservationState::Missing => {
            match transactional_reconciliation_core::admit_dispatch(
                &prepared.plan,
                &prepared.current_facts,
                prepared.reservation,
                transactional_reconciliation_core::ReservationObservation::Missing,
            ) {
                Ok(dispatch) => Ok(super::four::FinalizerCleanupDecision::ExecuteCleanup {
                    plan: prepared.plan,
                    reservation: prepared.reservation,
                    binding: prepared.binding,
                    dispatch,
                    attempt_number,
                }),
                Err(_) => Ok(
                    super::four::FinalizerCleanupDecision::ReserveBeforeCleanup {
                        plan: prepared.plan,
                        publication_intent: prepared.publication_intent,
                        reservation: prepared.reservation,
                        binding: prepared.binding,
                        attempt_number,
                    },
                ),
            }
        }
        super::one::RolloutReservationState::ConfirmedCurrent => {
            let dispatch = transactional_reconciliation_core::admit_dispatch(
                &prepared.plan,
                &prepared.current_facts,
                prepared.reservation,
                transactional_reconciliation_core::ReservationObservation::Durable(
                    prepared.reservation,
                ),
            )?;
            Ok(super::four::FinalizerCleanupDecision::ExecuteCleanup {
                plan: prepared.plan,
                reservation: prepared.reservation,
                binding: prepared.binding,
                dispatch,
                attempt_number,
            })
        }
        super::one::RolloutReservationState::ForeignAttempt {
            foreign_attempt_key,
        } => dispatch_foreign_cleanup(input, prepared, foreign_attempt_key, attempt_number),
    }
}

// r[impl kiln.eco.core.reconciliation]
// r[impl kiln.eco.core.reconciliation.backoff]
/// Purely evaluate one finalizer cleanup obligation using bounded exponential backoff,
/// terminal stuck escalation, and transactional reserve-before-effect recovery.
pub fn plan_finalizer_cleanup_transition(
    input: &super::four::FinalizerCleanupInput,
    policy: &super::super::FinalizerBackoffPolicy,
) -> Result<super::four::FinalizerCleanupDecision, super::one::RolloutReconcileError> {
    if !crate::support::bounded_line(&input.attempt_id, super::one::MAX_ROLLOUT_TEXT_BYTES) {
        return Err(super::one::RolloutReconcileError::InvalidInput(
            "attempt_id",
        ));
    }
    if !crate::support::bounded_line(
        &input.cleanup_attempt_key,
        super::one::MAX_ROLLOUT_TEXT_BYTES,
    ) {
        return Err(super::one::RolloutReconcileError::InvalidInput(
            "cleanup_attempt_key",
        ));
    }

    if input.failed_attempts >= policy.max_attempts {
        return Ok(super::four::FinalizerCleanupDecision::EscalateStuck {
            attempt_id: input.attempt_id.clone(),
            key: input.key,
            attempts: input.failed_attempts,
            reason: alloc::format!(
                "exhausted {}/{} cleanup attempts for {}",
                input.failed_attempts,
                policy.max_attempts,
                input.key.as_str()
            ),
        });
    }

    let delay_ms = super::super::finalizer_backoff_ms(policy, input.failed_attempts);
    let retry_at_ms = input.last_attempt_ms.saturating_add(delay_ms);
    if input.now_ms < retry_at_ms
        && input.commit_observation.is_none()
        && input.terminal_observation.is_none()
    {
        return Ok(super::four::FinalizerCleanupDecision::WaitBackoff {
            attempt_id: input.attempt_id.clone(),
            key: input.key,
            delay_ms,
            retry_at_ms,
        });
    }

    let prepared = super::four::prepare_cleanup(input, policy)?;
    if let Some(commit_obs) = input.commit_observation {
        return resolve_cleanup_commit(input, &prepared, commit_obs);
    }
    select_cleanup_dispatch(input, prepared)
}
