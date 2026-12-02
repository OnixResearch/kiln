// r[verify kiln.implementation.attempt_states]
#[test]
fn budget_and_lineage_survive_failures_and_restart() {
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let first = ledger
        .claim(&work, 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .fail(
            &first.identity,
            first.fence,
            1,
            super::super::FailureClass::Implementation,
            "tests failed",
        )
        .unwrap_or_else(|_| unreachable!());
    let second = ledger
        .claim(&work, 2, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(second.ordinal, 2);
    ledger
        .fail(
            &second.identity,
            second.fence,
            2,
            super::super::FailureClass::Infrastructure,
            "provider unavailable",
        )
        .unwrap_or_else(|_| unreachable!());
    // Serialize and restore: the consumed budget and lineage survive.
    let encoded = serde_json::to_vec(&ledger).unwrap_or_else(|_| unreachable!());
    let mut restored: super::super::AttemptLedger =
        serde_json::from_slice(&encoded).unwrap_or_else(|_| unreachable!());
    assert_eq!(restored.attempts().count(), 2);
    assert_eq!(
        restored
            .claim(&work, 3, super::super::DEFAULT_LEASE_MS)
            .map(|_| ()),
        Err(super::super::ops::refusal(
            "implementation_budget_exhausted",
            "attempt.budget",
            "the work lineage exhausted its reviewed attempt budget",
        ))
    );
}

// r[verify kiln.implementation.supersession.scenario.frozen]
#[test]
fn supersession_freezes_the_contract_and_honors_the_rule() {
    let mut ledger = super::super::AttemptLedger::default();
    let mut work = super::work();
    let attempt = ledger
        .claim(&work, 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let key = work.canonical_key().unwrap_or_else(|_| unreachable!());
    ledger
        .supersede(&key, 2, super::super::SupersessionRule::AbortActive, 1)
        .unwrap_or_else(|_| unreachable!());
    let stored = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(stored.phase, super::super::AttemptPhase::Superseded);
    assert_eq!(stored.superseded_by, Some(2));
    assert_eq!(stored.work_revision, 1);
    assert!(
        ledger
            .produce_candidate(
                &attempt.identity,
                attempt.fence,
                1,
                &super::reference("run", "x")
            )
            .is_err()
    );

    work.revision = 2;
    let next = ledger
        .claim(&work, 2, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .supersede(&key, 3, super::super::SupersessionRule::FinishActive, 3)
        .unwrap_or_else(|_| unreachable!());
    let stored = ledger.get(&next.identity).unwrap_or_else(|| unreachable!());
    assert_eq!(stored.phase, super::super::AttemptPhase::Claimed);
    assert_eq!(stored.superseded_by, Some(3));
    ledger
        .reserve_dispatch(
            &next.identity,
            next.fence,
            3,
            &super::plan(),
            &super::provider(),
        )
        .unwrap_or_else(|_| unreachable!());
    ledger
        .start_execution(
            &next.identity,
            next.fence,
            3,
            &super::reference("run", "next"),
        )
        .unwrap_or_else(|_| unreachable!());
}

// r[verify kiln.implementation.attempt_states.scenario.cancel]
#[test]
fn cancellation_revokes_the_fence_and_keeps_history() {
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let attempt = ledger
        .claim(&work, 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .cancel(&attempt.identity, attempt.fence, 1, "operator cancelled")
        .unwrap_or_else(|_| unreachable!());
    let stored = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(stored.phase, super::super::AttemptPhase::Cancelled);
    assert_eq!(stored.cause.as_deref(), Some("operator cancelled"));
    assert!(
        ledger
            .produce_candidate(
                &attempt.identity,
                attempt.fence,
                1,
                &super::reference("run", "late")
            )
            .is_err()
    );
    // A cancellation still consumes the attempt budget.
    assert_eq!(
        ledger
            .claim(&work, 2, super::super::DEFAULT_LEASE_MS)
            .map(|attempt| attempt.ordinal),
        Ok(2)
    );
}

// r[verify kiln.implementation.supersession.scenario.frozen] r[verify kiln.implementation.base.scenario.freeze]
#[test]
fn claim_freezes_the_resolved_base_against_later_edits() {
    let mut ledger = super::super::AttemptLedger::default();
    let mut work = super::work();
    let first_base = "a".repeat(40);
    let second_base = "b".repeat(40);
    let base = crate::types::ExternalRef::new("git", "revision", &first_base)
        .unwrap_or_else(|_| unreachable!());
    work.base = Some(base.clone());
    let attempt = ledger
        .claim(&work, 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(attempt.base, Some(base.clone()));
    let key = work.canonical_key().unwrap_or_else(|_| unreachable!());
    work.revision = 2;
    work.base = Some(
        crate::types::ExternalRef::new("git", "revision", &second_base)
            .unwrap_or_else(|_| unreachable!()),
    );
    ledger
        .supersede(&key, 2, super::super::SupersessionRule::AbortActive, 1)
        .unwrap_or_else(|_| unreachable!());
    let stored = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(stored.base, Some(base));
    assert_eq!(stored.work_revision, 1);
}

#[test]
fn attempt_history_is_distinct_from_ci_rerun_history() {
    // Attempt identities are derived from the canonical work key, ordinal
    // and fence; no CI run or rerun identity enters this module.
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let attempt = ledger
        .claim(&work, 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(attempt.ordinal, 1);
    assert_eq!(
        attempt.identity,
        super::super::ops::attempt_identity(
            &work.canonical_key().unwrap_or_else(|_| unreachable!()),
            1,
            attempt.fence
        )
        .unwrap_or_else(|_| unreachable!())
    );
}
