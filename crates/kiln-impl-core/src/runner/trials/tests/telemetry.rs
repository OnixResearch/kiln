fn worker_observation() -> crate::WorkerObservation {
    crate::WorkerObservation {
        terminal: crate::WorkerTerminalState::Completed,
        worker_profile: Some(super::content('d')),
        harness: Some("harness".into()),
        model: Some("model".into()),
        usage: crate::AttemptUsage::default(),
    }
}

#[test]
fn historical_worker_observations_are_immutable_and_never_restore_authority() {
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let first = ledger
        .claim(&work, 0, 100)
        .unwrap_or_else(|_| unreachable!());
    ledger.expire(100).unwrap_or_else(|_| unreachable!());
    let next = ledger
        .claim(&work, 100, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let old_before = ledger
        .get(&first.identity)
        .cloned()
        .unwrap_or_else(|| unreachable!());
    let next_before = ledger.get(&next.identity).cloned();
    let worker = worker_observation();
    for (identity, fence) in [
        (&first.identity, next.fence),
        (&next.identity, first.fence),
        (&super::content('7'), first.fence),
    ] {
        assert!(
            ledger
                .record_worker_observation(identity, fence, &worker)
                .is_err()
        );
    }
    assert_eq!(ledger.get(&first.identity), Some(&old_before));
    ledger
        .record_worker_observation(&first.identity, first.fence, &worker)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .record_worker_observation(&first.identity, first.fence, &worker)
        .unwrap_or_else(|_| unreachable!());
    let mut conflicting = worker.clone();
    conflicting.terminal = crate::WorkerTerminalState::Failed;
    assert!(
        ledger
            .record_worker_observation(&first.identity, first.fence, &conflicting)
            .is_err()
    );
    let retained = ledger
        .get(&first.identity)
        .unwrap_or_else(|| unreachable!());
    let mut expected = old_before;
    expected.worker_observation = Some(worker);
    assert_eq!(retained, &expected);
    assert_eq!(ledger.get(&next.identity).cloned(), next_before);
    assert!(!ledger.is_current(&first.identity, first.fence, 101));
    assert!(ledger.is_current(&next.identity, next.fence, 101));
    assert!(
        ledger
            .produce_candidate(
                &first.identity,
                first.fence,
                101,
                &super::reference("commit", "late")
            )
            .is_err()
    );
}

#[test]
fn malformed_worker_metadata_is_refused_without_retention() {
    let mut ledger = super::super::AttemptLedger::default();
    let attempt = ledger
        .claim(&super::work(), 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    for name in [
        alloc::string::String::new(),
        " ".into(),
        "model\nname".into(),
        "a".repeat(crate::metrics::MAX_WORKER_METADATA_BYTES + 1),
    ] {
        for is_model in [false, true] {
            let mut worker = worker_observation();
            if is_model {
                worker.model = Some(name.clone());
            } else {
                worker.harness = Some(name.clone());
            }
            assert!(
                ledger
                    .record_worker_observation(&attempt.identity, attempt.fence, &worker)
                    .is_err()
            );
            assert_eq!(ledger.get(&attempt.identity), Some(&attempt));
        }
    }
    let mut worker = worker_observation();
    worker.harness = Some("a".repeat(crate::metrics::MAX_WORKER_METADATA_BYTES));
    ledger
        .record_worker_observation(&attempt.identity, attempt.fence, &worker)
        .unwrap_or_else(|_| unreachable!());
}

fn assert_uncertain_outcome_guards(
    ledger: &mut super::super::AttemptLedger,
    attempt: &super::super::ImplementationAttempt,
    uncertain: crate::VerificationOutcome,
) {
    assert!(
        ledger
            .record_verification_outcome(&super::content('7'), attempt.fence, uncertain)
            .is_err()
    );
    assert!(
        ledger
            .record_verification_outcome(&attempt.identity, attempt.fence + 1, uncertain)
            .is_err()
    );
    assert!(
        ledger
            .record_verification_outcome(
                &attempt.identity,
                attempt.fence,
                crate::VerificationOutcome::Verified
            )
            .is_err()
    );
    assert_eq!(ledger.get(&attempt.identity), Some(attempt));
    ledger
        .record_verification_outcome(&attempt.identity, attempt.fence, uncertain)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .record_verification_outcome(&attempt.identity, attempt.fence, uncertain)
        .unwrap_or_else(|_| unreachable!());
}

fn assert_refinement_from_uncertain(uncertain: crate::VerificationOutcome) {
    let mut ledger = super::super::AttemptLedger::default();
    let attempt = ledger
        .claim(&super::work(), 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_uncertain_outcome_guards(&mut ledger, &attempt, uncertain);
    if uncertain == crate::VerificationOutcome::Incomplete {
        ledger
            .record_verification_outcome(
                &attempt.identity,
                attempt.fence,
                crate::VerificationOutcome::Unknown,
            )
            .unwrap_or_else(|_| unreachable!());
        assert!(
            ledger
                .record_verification_outcome(
                    &attempt.identity,
                    attempt.fence,
                    crate::VerificationOutcome::Incomplete
                )
                .is_err()
        );
    }
    ledger
        .record_verification_outcome(
            &attempt.identity,
            attempt.fence,
            crate::VerificationOutcome::Rejected,
        )
        .unwrap_or_else(|_| unreachable!());
    assert!(
        ledger
            .record_verification_outcome(&attempt.identity, attempt.fence, uncertain)
            .is_err()
    );
    assert!(
        ledger
            .record_verification_outcome(
                &attempt.identity,
                attempt.fence,
                crate::VerificationOutcome::Verified
            )
            .is_err()
    );
    let mut expected = attempt.clone();
    expected.verification_outcome = Some(crate::VerificationOutcome::Rejected);
    assert_eq!(ledger.get(&attempt.identity), Some(&expected));
    assert!(ledger.is_current(&attempt.identity, attempt.fence, 1));
    assert!(
        ledger
            .authorize_publication(&attempt.identity, attempt.fence)
            .is_err()
    );
}

#[test]
fn verifier_observations_refine_uncertainty_without_admitting_a_pass() {
    for uncertain in [
        crate::VerificationOutcome::Unknown,
        crate::VerificationOutcome::Incomplete,
    ] {
        assert_refinement_from_uncertain(uncertain);
    }
}

#[test]
fn old_attempt_rows_default_optional_observations_without_admission_changes() {
    let mut ledger = super::super::AttemptLedger::default();
    let attempt = ledger
        .claim(&super::work(), 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let mut row = serde_json::to_value(&attempt).unwrap_or_else(|_| unreachable!());
    row.as_object_mut()
        .unwrap_or_else(|| unreachable!())
        .remove("worker_observation");
    row.as_object_mut()
        .unwrap_or_else(|| unreachable!())
        .remove("verification_outcome");
    let old: super::super::ImplementationAttempt =
        serde_json::from_value(row).unwrap_or_else(|_| unreachable!());
    assert_eq!(old, attempt);
}
