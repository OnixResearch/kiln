use alloc::string::ToString;

#[test]
fn classify_rollout_publication_distinguishes_all_outcomes() {
    let reserved = super::super::plan_reserve_before_deploy(&super::reserve_input(
        10,
        super::super::RolloutReservationState::Missing,
    ))
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let intent = &reserved.publication_intent;

    assert_eq!(
        super::super::classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::Applied {
                predecessor: intent.expected_revision(),
                successor: intent.successor_revision(),
                successor_content_identity: intent.successor_content_identity(),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::Published
    );
    assert_eq!(
        super::super::classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::NotApplied {
                current_revision: intent.expected_revision(),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::NotPublished
    );
    assert_eq!(
        super::super::classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::NotApplied {
                current_revision: transactional_reconciliation_core::Revision::observed(99),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::Stale
    );
    assert_eq!(
        super::super::classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::OutcomeUnknown
        ),
        transactional_reconciliation_core::PublicationClassification::Uncertain
    );
    assert_eq!(
        super::super::classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::Applied {
                predecessor: transactional_reconciliation_core::Revision::observed(99),
                successor: intent.successor_revision(),
                successor_content_identity: intent.successor_content_identity(),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::Invalid
    );
}

fn base_recovery_input(
    planned: &super::super::RolloutReservePlan,
) -> super::super::RolloutRecoveryInput {
    super::super::RolloutRecoveryInput {
        machine: "aspen1".to_string(),
        plan: planned.plan.clone(),
        current_revision: 10,
        desired_state_identity: planned.desired_state_identity,
        policy_identity: planned.policy_identity,
        reservation: planned.reservation,
        binding: planned.binding,
        commit_observation: transactional_reconciliation_core::CommitObservation::OutcomeUnknown,
        read_back_observation: None,
        terminal_observation: None,
        retry_attempt_key: None,
        duplicate_risk_ack:
            transactional_reconciliation_core::DuplicateRiskAcknowledgement::Missing,
        unknown_outcome_ack:
            transactional_reconciliation_core::UnknownOutcomeAcknowledgement::Missing,
    }
}

// r[verify kiln.eco.core.reconciliation.recover]
#[test]
fn uncertain_commit_quarantines_and_read_back_recovers() {
    let planned = super::super::plan_reserve_before_deploy(&super::reserve_input(
        10,
        super::super::RolloutReservationState::ConfirmedCurrent,
    ))
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let mut input = base_recovery_input(&planned);

    let quarantined = super::super::classify_rollout_cas_and_recovery(&input)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    match quarantined {
        super::super::RolloutRecoveryAction::ReconcileOnly {
            persistence,
            reopen_intent,
        } => {
            assert_eq!(
                persistence.quarantine(),
                transactional_reconciliation_core::QuarantineStatus::Quarantined(
                    transactional_reconciliation_core::QuarantineReason::CommitOutcomeUnknown
                )
            );
            assert!(reopen_intent.is_some());
        }
        other => unreachable!("expected ReconcileOnly, got {other:?}"),
    }

    input.read_back_observation = Some(
        transactional_reconciliation_core::ReadBackObservation::Prior {
            revision: planned.binding.expected_predecessor(),
            content_identity: planned.binding.predecessor_content_identity(),
        },
    );
    let republish = super::super::classify_rollout_cas_and_recovery(&input)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(matches!(
        republish,
        super::super::RolloutRecoveryAction::RepublishRequired { .. }
    ));

    input.read_back_observation =
        Some(transactional_reconciliation_core::ReadBackObservation::Reservation(planned.binding));
    input.terminal_observation = Some(super::super::RolloutEffectAck::Unknown);
    let uncertain_effect = super::super::classify_rollout_cas_and_recovery(&input)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(matches!(
        uncertain_effect,
        super::super::RolloutRecoveryAction::ReconcileOnly {
            reopen_intent: None,
            ..
        }
    ));
}

#[test]
fn uncertain_deploy_retry_abandon_and_settle_require_explicit_acks() {
    let planned = super::super::plan_reserve_before_deploy(&super::reserve_input(
        10,
        super::super::RolloutReservationState::ConfirmedCurrent,
    ))
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let mut input = base_recovery_input(&planned);
    input.read_back_observation =
        Some(transactional_reconciliation_core::ReadBackObservation::Reservation(planned.binding));
    input.terminal_observation = Some(super::super::RolloutEffectAck::Unknown);
    input.retry_attempt_key = Some("attempt-2".to_string());

    assert_eq!(
        super::super::classify_rollout_cas_and_recovery(&input).err(),
        Some(super::super::RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::AcknowledgementRequired
        ))
    );

    input.duplicate_risk_ack =
        transactional_reconciliation_core::DuplicateRiskAcknowledgement::Accepted;
    input.retry_attempt_key = Some("attempt-1".to_string());
    assert_eq!(
        super::super::classify_rollout_cas_and_recovery(&input).err(),
        Some(super::super::RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::AttemptIdentityReused
        ))
    );

    input.retry_attempt_key = Some("attempt-2".to_string());
    let retried = super::super::classify_rollout_cas_and_recovery(&input)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    match retried {
        super::super::RolloutRecoveryAction::RetryReserved {
            next_reservation, ..
        } => {
            assert_ne!(
                next_reservation.attempt_identity(),
                planned.reservation.attempt_identity()
            );
        }
        other => unreachable!("expected RetryReserved, got {other:?}"),
    }

    input.retry_attempt_key = None;
    input.unknown_outcome_ack =
        transactional_reconciliation_core::UnknownOutcomeAcknowledgement::Accepted;
    let abandoned = super::super::classify_rollout_cas_and_recovery(&input)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(matches!(
        abandoned,
        super::super::RolloutRecoveryAction::AbandonedUnknown {
            decision: transactional_reconciliation_core::AbandonDecision::AbandonedUnknown,
            ..
        }
    ));

    input.commit_observation =
        transactional_reconciliation_core::CommitObservation::Applied(planned.binding);
    input.read_back_observation = None;
    input.unknown_outcome_ack =
        transactional_reconciliation_core::UnknownOutcomeAcknowledgement::Missing;
    input.terminal_observation = Some(super::super::RolloutEffectAck::Succeeded {
        receipt: "/nix/store/11111111111111111111111111111111-nixos-system-aspen1".to_string(),
    });
    let settled = super::super::classify_rollout_cas_and_recovery(&input)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(matches!(
        settled,
        super::super::RolloutRecoveryAction::Settled {
            terminal: transactional_reconciliation_core::EffectTerminal::Succeeded(_),
            ..
        }
    ));
}
