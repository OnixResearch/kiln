fn assert_late_callbacks_refused(
    ledger: &mut super::super::AttemptLedger,
    work: &crate::ImplementationWork,
    attempt: &super::super::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    cancelled: &super::super::ImplementationAttempt,
) {
    for _ in 0..2 {
        *ledger = super::restored(ledger);
        assert_eq!(
            super::code(ledger.admit_candidate_handoff(
                work,
                &attempt.identity,
                attempt.fence,
                2,
                handoff
            )),
            "implementation_fence_stale"
        );
        *ledger = super::restored(ledger);
        assert!(
            ledger
                .start_execution(
                    &attempt.identity,
                    attempt.fence,
                    2,
                    &super::reference("run", "worker")
                )
                .is_err()
        );
        assert!(
            ledger
                .fail(
                    &attempt.identity,
                    attempt.fence,
                    2,
                    super::super::FailureClass::Implementation,
                    "late exit"
                )
                .is_err()
        );
        assert!(
            ledger
                .cancel(&attempt.identity, attempt.fence, 2, "repeated cancel")
                .is_err()
        );
        assert_eq!(ledger.get(&attempt.identity), Some(cancelled));
        assert_eq!(ledger.attempts().count(), 1);
    }
}

// r[verify kiln.implementation.execution_identity.scenario.late] r[verify kiln.implementation.unknown_barrier] r[verify kiln.implementation.attempt_states.scenario.cancel]
#[test]
fn late_callbacks_after_cancellation_never_attach_or_resurrect() {
    let work = super::work();
    let mut ledger = super::super::AttemptLedger::default();
    let attempt = super::executing(
        &mut ledger,
        &work,
        0,
        super::super::DEFAULT_LEASE_MS,
        "worker",
    );
    let handoff = super::handoff_for(&work, &attempt);
    ledger
        .cancel(&attempt.identity, attempt.fence, 1, "operator cancelled")
        .unwrap_or_else(|_| unreachable!());
    let cancelled = ledger
        .get(&attempt.identity)
        .cloned()
        .unwrap_or_else(|| unreachable!());
    // The cancellation request does not prove the provider stopped.
    assert_eq!(
        (cancelled.phase, cancelled.failure),
        (
            super::super::AttemptPhase::Cancelled,
            Some(super::super::FailureClass::Unknown)
        )
    );
    assert_late_callbacks_refused(&mut ledger, &work, &attempt, &handoff, &cancelled);
    assert!(
        ledger
            .authorize_publication(&attempt.identity, attempt.fence)
            .is_err()
    );
    // No callback settles the unknown outcome; only an observed termination does.
    assert_eq!(
        super::code(ledger.claim(&work, 3, super::super::DEFAULT_LEASE_MS)),
        "implementation_reconciliation_required"
    );
    ledger
        .reconcile_unknown(
            &attempt.identity,
            attempt.fence,
            &super::reference("termination", "stopped"),
        )
        .unwrap_or_else(|_| unreachable!());
    let next = ledger
        .claim(&work, 4, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    // Refused callbacks spent no attempt budget.
    assert_eq!(next.ordinal, 2);
}

fn assert_predecessor_late_callbacks_refused(
    ledger: &mut super::super::AttemptLedger,
    work: &crate::ImplementationWork,
    old: &super::super::ImplementationAttempt,
    old_handoff: &crate::CandidateHandoff,
) {
    *ledger = super::restored(ledger);
    assert!(
        ledger
            .admit_candidate_handoff(work, &old.identity, old.fence, 101, old_handoff)
            .is_err()
    );
    assert!(
        ledger
            .start_execution(
                &old.identity,
                old.fence,
                101,
                &super::reference("run", "old-run")
            )
            .is_err()
    );
    assert!(
        ledger
            .fail(
                &old.identity,
                old.fence,
                101,
                super::super::FailureClass::Implementation,
                "late exit"
            )
            .is_err()
    );
    assert!(
        ledger
            .cancel(&old.identity, old.fence, 101, "late cancel")
            .is_err()
    );
}

fn assert_crossed_run_refused(
    ledger: &mut super::super::AttemptLedger,
    new: &super::super::ImplementationAttempt,
) {
    *ledger = super::restored(ledger);
    assert_eq!(
        super::code(ledger.start_execution(
            &new.identity,
            new.fence,
            102,
            &super::reference("run", "old-run")
        )),
        "implementation_dispatch_crossed"
    );
    *ledger = super::restored(ledger);
    assert_eq!(
        super::code(ledger.reconcile_dispatch(
            &new.identity,
            new.fence,
            102,
            &super::reference("run", "old-run")
        )),
        "implementation_dispatch_crossed"
    );
}

// r[verify kiln.implementation.execution_identity] r[verify kiln.implementation.execution_identity.scenario.crossed] r[verify kiln.implementation.fencing.scenario.stale]
#[test]
fn predecessor_callbacks_never_settle_or_feed_the_replacement() {
    let work = super::work();
    let mut ledger = super::super::AttemptLedger::default();
    let lease_ms = 100;
    let old = super::executing(&mut ledger, &work, 0, lease_ms, "old-run");
    let old_handoff = super::handoff_for(&work, &old);
    ledger.expire(lease_ms).unwrap_or_else(|_| unreachable!());
    let new = ledger
        .claim(&work, lease_ms, super::super::DEFAULT_LEASE_MS)
        .unwrap_or_else(|_| unreachable!());
    assert!(new.fence > old.fence);
    ledger
        .reserve_dispatch(
            &new.identity,
            new.fence,
            lease_ms,
            &super::plan(),
            &super::provider(),
        )
        .unwrap_or_else(|_| unreachable!());
    let old_before = ledger.get(&old.identity).cloned();
    let new_before = ledger.get(&new.identity).cloned();

    assert_predecessor_late_callbacks_refused(&mut ledger, &work, &old, &old_handoff);
    assert_crossed_run_refused(&mut ledger, &new);
    assert_eq!(ledger.get(&old.identity).cloned(), old_before);
    assert_eq!(ledger.get(&new.identity).cloned(), new_before);
    assert!(ledger.is_current(&new.identity, new.fence, 102));

    // The replacement's own execution proceeds; the predecessor's candidate cannot attach.
    ledger
        .start_execution(
            &new.identity,
            new.fence,
            103,
            &super::reference("run", "new-run"),
        )
        .unwrap_or_else(|_| unreachable!());
    assert!(
        ledger
            .admit_candidate_handoff(&work, &new.identity, new.fence, 104, &old_handoff)
            .is_err()
    );
    assert!(
        ledger
            .admit_candidate_handoff(
                &work,
                &new.identity,
                new.fence,
                104,
                &super::handoff_for(&work, &new)
            )
            .is_ok()
    );
    assert_eq!(ledger.get(&old.identity).cloned(), old_before);
}

// r[verify kiln.implementation.execution_identity.scenario.late]
#[test]
fn callbacks_for_an_unadmitted_attempt_create_nothing() {
    let work = super::work();
    let mut ledger = super::super::AttemptLedger::default();
    let real = super::executing(
        &mut ledger,
        &work,
        0,
        super::super::DEFAULT_LEASE_MS,
        "worker",
    );
    let before = serde_json::to_vec(&ledger).unwrap_or_else(|_| unreachable!());
    let absent = super::content('7');
    let mut forged = super::handoff_for(&work, &real);
    forged.attempt_identity = absent.clone();
    let codes = alloc::vec![
        super::code(ledger.start_execution(
            &absent,
            real.fence,
            1,
            &super::reference("run", "ghost")
        )),
        super::code(ledger.reconcile_dispatch(
            &absent,
            real.fence,
            1,
            &super::reference("run", "ghost")
        )),
        super::code(ledger.admit_candidate_handoff(&work, &absent, real.fence, 1, &forged)),
        super::code(ledger.fail(
            &absent,
            real.fence,
            1,
            super::super::FailureClass::Implementation,
            "exit"
        )),
        super::code(ledger.cancel(&absent, real.fence, 1, "cancel")),
        super::code(ledger.reconcile_unknown(
            &absent,
            real.fence,
            &super::reference("termination", "ghost")
        )),
    ];
    assert!(
        codes
            .iter()
            .all(|code| code == "implementation_attempt_missing"),
        "{codes:?}"
    );
    assert_eq!(
        serde_json::to_vec(&ledger).unwrap_or_else(|_| unreachable!()),
        before
    );
}
