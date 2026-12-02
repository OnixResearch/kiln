// r[verify kiln.implementation.claim.scenario.race]
#[test]
fn racing_claims_yield_exactly_one_current_attempt() {
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let first = ledger
        .claim(&work, 1_000, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        ledger
            .claim(&work, 1_000, super::super::DEFAULT_LEASE_MS)
            .map(|_| ()),
        Err(super::super::ops::refusal(
            "implementation_already_claimed",
            "attempt.claim",
            "work already has a current implementation claim",
        ))
    );
    let key = work.canonical_key().unwrap_or_else(|_| unreachable!());
    assert_eq!(
        ledger.current(&key).map(|attempt| attempt.identity.clone()),
        Some(first.identity)
    );
    assert_eq!(ledger.attempts().count(), 1);
}

// r[verify kiln.implementation.fencing.scenario.stale] r[verify kiln.implementation.lease.scenario.expire]
#[test]
fn expired_lease_revokes_the_stale_fence_and_allows_replacement() {
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let first = ledger
        .claim(&work, 1_000, 100)
        .unwrap_or_else(|_| unreachable!());
    let expired = ledger.expire(1_100).unwrap_or_else(|_| unreachable!());
    assert_eq!(expired, alloc::vec![first.identity.clone()]);
    let replacement = ledger
        .claim(&work, 1_100, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert!(replacement.fence > first.fence);
    assert!(
        ledger
            .produce_candidate(
                &first.identity,
                first.fence,
                1_200,
                &super::reference("run", "old")
            )
            .is_err()
    );
    assert!(!ledger.is_current(&first.identity, first.fence, 1_200));
    assert!(ledger.is_current(&replacement.identity, replacement.fence, 1_200));
}

fn assert_reservation_conflicts_and_execution(
    ledger: &mut super::super::AttemptLedger,
    attempt: &super::super::ImplementationAttempt,
    first: super::super::DispatchReservation,
) {
    let conflict = ledger
        .reserve_dispatch(
            &attempt.identity,
            attempt.fence,
            2,
            &super::content('e'),
            &super::provider(),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(conflict.code.as_str(), "implementation_dispatch_reserved");
    let stale = ledger
        .reserve_dispatch(
            &attempt.identity,
            attempt.fence + 1,
            2,
            &super::plan(),
            &super::provider(),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(stale.code.as_str(), "implementation_fence_stale");
    ledger
        .start_execution(
            &attempt.identity,
            attempt.fence,
            2,
            &super::reference("run", "one"),
        )
        .unwrap_or_else(|_| unreachable!());
    let stored = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(stored.phase, super::super::AttemptPhase::Executing);
    assert_eq!(stored.dispatch, Some(first));
}

// r[verify kiln.implementation.dispatch_reservation] r[verify kiln.implementation.dispatch_reservation.scenario.idempotent] r[verify kiln.implementation.dispatch_reservation.scenario.conflict] r[verify kiln.implementation.dispatch_reservation.scenario.missing]
#[test]
fn dispatch_reservation_is_durable_idempotent_and_fenced() {
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let attempt = ledger
        .claim(&work, 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let missing = ledger
        .start_execution(
            &attempt.identity,
            attempt.fence,
            1,
            &super::reference("run", "early"),
        )
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        missing.code.as_str(),
        "implementation_dispatch_reservation_missing"
    );
    let first = ledger
        .reserve_dispatch(
            &attempt.identity,
            attempt.fence,
            1,
            &super::plan(),
            &super::provider(),
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(first.plan, super::plan());
    let repeated = ledger
        .reserve_dispatch(
            &attempt.identity,
            attempt.fence,
            2,
            &super::plan(),
            &super::provider(),
        )
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(repeated.reserved_at_ms, first.reserved_at_ms);
    assert_eq!(
        ledger
            .dispatch_reservation(&attempt.identity)
            .cloned()
            .unwrap_or_else(|| unreachable!()),
        first
    );
    assert_reservation_conflicts_and_execution(&mut ledger, &attempt, first);
}

// r[verify kiln.implementation.dispatch.scenario.reconcile]
#[test]
fn ambiguous_dispatch_reconciles_one_execution_without_redispatch() {
    let mut ledger = super::super::AttemptLedger::default();
    let work = super::work();
    let attempt = ledger
        .claim(&work, 0, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    let run = super::reference("run", "one");
    ledger
        .reserve_dispatch(
            &attempt.identity,
            attempt.fence,
            0,
            &super::plan(),
            &super::provider(),
        )
        .unwrap_or_else(|_| unreachable!());
    ledger
        .reconcile_dispatch(&attempt.identity, attempt.fence, 0, &run)
        .unwrap_or_else(|_| unreachable!());
    ledger
        .reconcile_dispatch(&attempt.identity, attempt.fence, 0, &run)
        .unwrap_or_else(|_| unreachable!());
    assert!(
        ledger
            .reconcile_dispatch(
                &attempt.identity,
                attempt.fence,
                0,
                &super::reference("run", "two")
            )
            .is_err()
    );
    let stored = ledger
        .get(&attempt.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(stored.workflow.as_ref(), Some(&run));
}
