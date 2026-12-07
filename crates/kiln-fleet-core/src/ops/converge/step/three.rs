pub(super) fn build_terminal_observation(
    domain: &[u8],
    parts: &[&[u8]],
    reservation: transactional_reconciliation_core::AttemptReservation,
    ack: Option<&super::one::RolloutEffectAck>,
) -> Result<
    Option<transactional_reconciliation_core::TerminalObservation>,
    super::one::RolloutReconcileError,
> {
    let (receipt, is_success) = match ack {
        Some(super::one::RolloutEffectAck::Succeeded { receipt }) => (receipt, true),
        Some(super::one::RolloutEffectAck::Failed { receipt }) => (receipt, false),
        Some(super::one::RolloutEffectAck::Unknown) | None => return Ok(None),
    };
    if !crate::support::bounded_line(receipt, super::one::MAX_ROLLOUT_TEXT_BYTES) {
        return Err(super::one::RolloutReconcileError::InvalidInput("receipt"));
    }
    let mut all_parts = alloc::vec::Vec::with_capacity(parts.len().saturating_add(1));
    all_parts.extend_from_slice(parts);
    all_parts.push(receipt.as_bytes());
    let receipt_id = super::one::derive_rollout_identity(domain, &all_parts)?;
    let terminal = if is_success {
        transactional_reconciliation_core::EffectTerminal::Succeeded(receipt_id)
    } else {
        transactional_reconciliation_core::EffectTerminal::Failed(receipt_id)
    };
    Ok(Some(
        transactional_reconciliation_core::TerminalObservation::new(
            reservation.plan_identity(),
            reservation.operation_identity(),
            reservation.attempt_identity(),
            terminal,
        ),
    ))
}

// r[impl kiln.eco.core.reconciliation]
// r[impl kiln.eco.core.reconciliation.recover]
/// Classify CAS persistence commit/read-back observations and uncertain deploy acknowledgements.
pub fn classify_rollout_cas_and_recovery(
    input: &super::one::RolloutRecoveryInput,
) -> Result<super::one::RolloutRecoveryAction, super::one::RolloutReconcileError> {
    if !crate::support::bounded_line(&input.machine, super::one::MAX_ROLLOUT_TEXT_BYTES) {
        return Err(super::one::RolloutReconcileError::InvalidInput("machine"));
    }

    let mut persistence =
        transactional_reconciliation_core::classify_commit(input.binding, input.commit_observation);
    if persistence.quarantine() != transactional_reconciliation_core::QuarantineStatus::Clear
        && let Some(read_back) = input.read_back_observation
    {
        persistence =
            transactional_reconciliation_core::reconcile_read_back(persistence, read_back)?;
    }

    if persistence.quarantine() != transactional_reconciliation_core::QuarantineStatus::Clear {
        return Ok(super::one::RolloutRecoveryAction::ReconcileOnly {
            persistence,
            reopen_intent: persistence.reopen_intent(),
        });
    }
    if persistence.state() == transactional_reconciliation_core::PersistenceState::NotPublished {
        return Ok(super::one::RolloutRecoveryAction::RepublishRequired { persistence });
    }

    let published =
        transactional_reconciliation_core::admit_published(persistence, input.reservation)?;
    let terminal_observation = build_terminal_observation(
        super::one::ROLLOUT_RECEIPT_DOMAIN,
        &[input.machine.as_bytes()],
        input.reservation,
        input.terminal_observation.as_ref(),
    )?;

    match transactional_reconciliation_core::recover_attempt(
        input.reservation,
        terminal_observation,
    ) {
        transactional_reconciliation_core::RecoveryDecision::Terminal(terminal) => {
            Ok(super::one::RolloutRecoveryAction::Settled {
                published,
                terminal,
            })
        }
        transactional_reconciliation_core::RecoveryDecision::PendingUnobserved => {
            resolve_pending_recovery(input, persistence, published)
        }
    }
}

fn resolve_pending_recovery(
    input: &super::one::RolloutRecoveryInput,
    persistence: transactional_reconciliation_core::PersistenceDecision,
    published: transactional_reconciliation_core::PublishedReservation,
) -> Result<super::one::RolloutRecoveryAction, super::one::RolloutReconcileError> {
    if input.unknown_outcome_ack
        == transactional_reconciliation_core::UnknownOutcomeAcknowledgement::Accepted
    {
        let decision = transactional_reconciliation_core::abandon_attempt(
            transactional_reconciliation_core::AttemptState::PendingUnobserved(input.reservation),
            input.unknown_outcome_ack,
        )?;
        return Ok(super::one::RolloutRecoveryAction::AbandonedUnknown {
            published,
            decision,
        });
    }
    if let Some(next_key) = input.retry_attempt_key.as_deref() {
        if !crate::support::bounded_line(next_key, super::one::MAX_ROLLOUT_TEXT_BYTES) {
            return Err(super::one::RolloutReconcileError::InvalidInput(
                "retry_attempt_key",
            ));
        }
        let next_attempt_id = super::one::derive_rollout_identity(
            super::one::ROLLOUT_ATTEMPT_DOMAIN,
            &[input.machine.as_bytes(), next_key.as_bytes()],
        )?;
        let current_facts = transactional_reconciliation_core::CurrentFacts::new(
            transactional_reconciliation_core::Revision::observed(input.current_revision),
            input.desired_state_identity,
            input.policy_identity,
            alloc::vec::Vec::new(),
        );
        let next_reservation = transactional_reconciliation_core::plan_retry(
            &input.plan,
            &current_facts,
            transactional_reconciliation_core::AttemptState::PendingUnobserved(input.reservation),
            next_attempt_id,
            input.duplicate_risk_ack,
        )?;
        return Ok(super::one::RolloutRecoveryAction::RetryReserved {
            published,
            next_reservation,
        });
    }
    Ok(super::one::RolloutRecoveryAction::ReconcileOnly {
        persistence,
        reopen_intent: None,
    })
}
