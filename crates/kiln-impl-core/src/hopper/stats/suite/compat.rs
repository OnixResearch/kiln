//! Model turn count, worker usage fallback, and backwards-compatibility tests.

fn sample_worker_observation() -> super::super::WorkerObservation {
    super::super::WorkerObservation {
        terminal: super::super::WorkerTerminalState::Deadline,
        worker_profile: Some(super::cases::content('d')),
        harness: Some("harness".into()),
        model: Some("model".into()),
        usage: super::super::AttemptUsage {
            tokens: super::super::TokenObservation::Observed { tokens: 15 },
            auxiliary_calls: super::super::AuxiliaryCallObservation::Observed { calls: 2 },
            model_turns: super::super::ModelTurnObservation::Incomplete {
                turns: 7,
                reason: super::super::AbsenceReason::ProviderUnavailable,
            },
        },
    }
}

#[test]
// r[verify kiln.implementation.outcome_metrics.scenario.usage]
fn model_turn_counts_preserve_zero_lower_bounds_and_absence() {
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&super::cases::work(), 10, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    for turns in [
        super::super::ModelTurnObservation::Observed { turns: 0 },
        super::super::ModelTurnObservation::Observed { turns: 12 },
        super::super::ModelTurnObservation::Incomplete {
            turns: 4,
            reason: super::super::AbsenceReason::ProviderUnavailable,
        },
        super::super::ModelTurnObservation::default(),
    ] {
        let usage = super::super::AttemptUsage {
            model_turns: turns.clone(),
            ..super::super::AttemptUsage::default()
        };
        let metrics = ledger
            .observe_metrics(&attempt.identity, attempt.fence, 20, usage, alloc::vec![])
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(metrics.usage.model_turns, turns);
        let bytes = serde_json::to_vec(&metrics).unwrap_or_else(|_| unreachable!());
        let decoded: super::super::AttemptMetrics =
            serde_json::from_slice(&bytes).unwrap_or_else(|_| unreachable!());
        assert_eq!(decoded, metrics);
    }
    assert!(ledger.metrics(&attempt.identity).is_none());
}

#[test]
fn absent_usage_merges_per_field_without_replacing_explicit_counts() {
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&super::cases::work(), 10, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let worker = sample_worker_observation();
    ledger
        .record_worker_observation(&attempt.identity, attempt.fence, &worker)
        .unwrap_or_else(|_| unreachable!());
    let fallback = ledger
        .observe_metrics(
            &attempt.identity,
            attempt.fence,
            20,
            super::super::AttemptUsage::default(),
            alloc::vec![],
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(fallback.usage, worker.usage);
    assert_eq!(
        fallback.worker_terminal,
        Some(super::super::WorkerTerminalState::Deadline)
    );
    assert!(
        fallback.open,
        "worker terminal metadata does not end the attempt"
    );
    let explicit = super::super::AttemptUsage {
        tokens: super::super::TokenObservation::Observed { tokens: 0 },
        auxiliary_calls: super::super::AuxiliaryCallObservation::Absent {
            reason: super::super::AbsenceReason::NotInstrumented,
        },
        model_turns: super::super::ModelTurnObservation::Observed { turns: 0 },
    };
    let metrics = ledger
        .observe_metrics(
            &attempt.identity,
            attempt.fence,
            20,
            explicit,
            alloc::vec![],
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        metrics.usage.tokens,
        super::super::TokenObservation::Observed { tokens: 0 }
    );
    assert_eq!(metrics.usage.auxiliary_calls, worker.usage.auxiliary_calls);
    assert_eq!(
        metrics.usage.model_turns,
        super::super::ModelTurnObservation::Observed { turns: 0 }
    );
    let incomplete = super::super::AttemptUsage {
        model_turns: super::super::ModelTurnObservation::Incomplete {
            turns: 1,
            reason: super::super::AbsenceReason::NotReported,
        },
        ..super::super::AttemptUsage::default()
    };
    let metrics = ledger
        .observe_metrics(
            &attempt.identity,
            attempt.fence,
            20,
            incomplete.clone(),
            alloc::vec![],
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(metrics.usage.model_turns, incomplete.model_turns);
}

#[test]
fn old_metrics_and_usage_rows_default_new_observations_to_absent() {
    let mut ledger = crate::AttemptLedger::default();
    let attempt = ledger
        .claim(&super::cases::work(), 10, crate::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let metrics = ledger
        .observe_metrics(
            &attempt.identity,
            attempt.fence,
            20,
            super::super::AttemptUsage::default(),
            alloc::vec![],
        )
        .unwrap_or_else(|_| unreachable!());
    let mut old = serde_json::to_value(&metrics).unwrap_or_else(|_| unreachable!());
    old.as_object_mut()
        .unwrap_or_else(|| unreachable!())
        .remove("worker_terminal");
    old.as_object_mut()
        .unwrap_or_else(|| unreachable!())
        .remove("verification_outcome");
    old.get_mut("usage")
        .unwrap_or_else(|| unreachable!())
        .as_object_mut()
        .unwrap_or_else(|| unreachable!())
        .remove("model_turns");
    let restored: super::super::AttemptMetrics =
        serde_json::from_value(old).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        restored.usage.model_turns,
        super::super::ModelTurnObservation::default()
    );
    assert_eq!(restored.worker_terminal, None);
    assert_eq!(restored.verification_outcome, None);
}
