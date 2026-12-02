use alloc::string::ToString;

type FinalizerMap =
    alloc::collections::BTreeMap<alloc::string::String, crate::finalizers::FinalizerState>;
type AttemptCountMap = alloc::collections::BTreeMap<
    (alloc::string::String, crate::finalizers::FinalizerKey),
    (u32, u64),
>;

fn sample_finalizer_inputs() -> (FinalizerMap, AttemptCountMap) {
    let finalizers = alloc::collections::BTreeMap::from([
        (
            "att-1".to_string(),
            crate::finalizers::FinalizerState {
                phase: crate::finalizers::AttemptLifecyclePhase::Terminating {
                    target: crate::finalizers::TargetOutcome::Succeeded,
                    started_ms: super::NOW_MS.saturating_sub(100_000),
                },
                pending: alloc::collections::BTreeSet::from([
                    crate::finalizers::FinalizerKey::WorktreePruned,
                    crate::finalizers::FinalizerKey::ClaimReleased,
                    crate::finalizers::FinalizerKey::HerdrPaneClosed,
                ]),
                attempts: alloc::collections::BTreeMap::new(),
                force_clear_audit: None,
            },
        ),
        (
            "att-2".to_string(),
            crate::finalizers::FinalizerState {
                phase: crate::finalizers::AttemptLifecyclePhase::FinalizerStuck {
                    target: crate::finalizers::TargetOutcome::Failed,
                    stuck_key: crate::finalizers::FinalizerKey::GuestStopped,
                    last_error: "vm stop timed out".to_string(),
                },
                pending: alloc::collections::BTreeSet::from([
                    crate::finalizers::FinalizerKey::GuestStopped,
                ]),
                attempts: alloc::collections::BTreeMap::from([(
                    crate::finalizers::FinalizerKey::GuestStopped,
                    super::super::DEFAULT_MAX_CLEANUP_ATTEMPTS,
                )]),
                force_clear_audit: None,
            },
        ),
        (
            "att-3".to_string(),
            crate::finalizers::FinalizerState {
                phase: crate::finalizers::AttemptLifecyclePhase::Terminal {
                    outcome: crate::finalizers::TargetOutcome::Succeeded,
                    completed_ms: super::NOW_MS.saturating_sub(5_000),
                    force_cleared: false,
                },
                pending: alloc::collections::BTreeSet::new(),
                attempts: alloc::collections::BTreeMap::new(),
                force_clear_audit: None,
            },
        ),
    ]);
    let attempt_counts = sample_attempt_counts();
    (finalizers, attempt_counts)
}

fn sample_attempt_counts() -> AttemptCountMap {
    alloc::collections::BTreeMap::from([
        (
            (
                "att-1".to_string(),
                crate::finalizers::FinalizerKey::WorktreePruned,
            ),
            (0, super::NOW_MS),
        ),
        (
            (
                "att-1".to_string(),
                crate::finalizers::FinalizerKey::ClaimReleased,
            ),
            (2, super::NOW_MS.saturating_sub(6_000)),
        ),
        (
            (
                "att-1".to_string(),
                crate::finalizers::FinalizerKey::HerdrPaneClosed,
            ),
            (
                super::super::DEFAULT_MAX_CLEANUP_ATTEMPTS,
                super::NOW_MS.saturating_sub(60_000),
            ),
        ),
    ])
}

// r[verify kiln.fleet.reconcile.finalizer_backoff]
// r[verify kiln.fleet.reconcile.stuck_escalation]
#[test]
fn finalizer_reconciler_schedules_backoff_escalates_and_never_auto_clears_stuck() {
    let policy = super::super::FinalizerBackoffPolicy::default();
    assert_eq!(
        policy.base_backoff_ms,
        super::super::DEFAULT_CLEANUP_BASE_BACKOFF_MS
    );
    assert_eq!(
        policy.max_attempts,
        super::super::DEFAULT_MAX_CLEANUP_ATTEMPTS
    );

    let (finalizers, attempt_counts) = sample_finalizer_inputs();
    let plan = super::super::plan_finalizer_reconcile(
        &finalizers,
        &attempt_counts,
        &policy,
        super::NOW_MS,
    );
    assert_eq!(plan.terminating_attempts, 1);
    assert_eq!(plan.stuck_attempts, 1);
    assert_eq!(
        plan.actions,
        alloc::vec![
            super::super::FinalizerReconcileAction::ExecuteCleanup {
                attempt_id: "att-1".to_string(),
                key: crate::finalizers::FinalizerKey::WorktreePruned,
                attempt_number: 1,
            },
            super::super::FinalizerReconcileAction::WaitBackoff {
                attempt_id: "att-1".to_string(),
                key: crate::finalizers::FinalizerKey::ClaimReleased,
                retry_at_ms: super::NOW_MS.saturating_add(4_000),
            },
            super::super::FinalizerReconcileAction::EscalateStuck {
                attempt_id: "att-1".to_string(),
                key: crate::finalizers::FinalizerKey::HerdrPaneClosed,
                reason: alloc::format!(
                    "exhausted {}/{} cleanup attempts for kiln.herdr/pane-closed",
                    super::super::DEFAULT_MAX_CLEANUP_ATTEMPTS,
                    super::super::DEFAULT_MAX_CLEANUP_ATTEMPTS
                ),
            },
        ]
    );

    let plan_later = super::super::plan_finalizer_reconcile(
        &finalizers,
        &attempt_counts,
        &policy,
        super::NOW_MS + 4_000,
    );
    assert!(
        plan_later
            .actions
            .contains(&super::super::FinalizerReconcileAction::ExecuteCleanup {
                attempt_id: "att-1".to_string(),
                key: crate::finalizers::FinalizerKey::ClaimReleased,
                attempt_number: 3,
            })
    );
}

#[test]
fn finalizer_backoff_caps_at_max_backoff_ms() {
    let policy = super::super::FinalizerBackoffPolicy {
        base_backoff_ms: 5_000,
        max_backoff_ms: 30_000,
        max_attempts: 10,
    };
    assert_eq!(super::super::finalizer_backoff_ms(&policy, 0), 0);
    assert_eq!(super::super::finalizer_backoff_ms(&policy, 1), 5_000);
    assert_eq!(super::super::finalizer_backoff_ms(&policy, 2), 10_000);
    assert_eq!(super::super::finalizer_backoff_ms(&policy, 3), 20_000);
    assert_eq!(super::super::finalizer_backoff_ms(&policy, 4), 30_000);
    assert_eq!(super::super::finalizer_backoff_ms(&policy, 9), 30_000);
}

#[test]
fn reserve_before_deploy_plans_reservation_then_admits_exact_durable_dispatch() {
    let missing = super::super::plan_reserve_before_deploy(&super::reserve_input(
        10,
        super::super::RolloutReservationState::Missing,
    ))
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(
        missing.dispatch_gate,
        super::super::RolloutDispatchGate::ReserveBeforeEffect
    );
    assert_eq!(
        missing.publication_intent.expected_revision(),
        transactional_reconciliation_core::Revision::observed(10)
    );
    assert_eq!(
        missing.publication_intent.successor_revision(),
        transactional_reconciliation_core::Revision::observed(11)
    );

    let admitted = super::super::plan_reserve_before_deploy(&super::reserve_input(
        10,
        super::super::RolloutReservationState::ConfirmedCurrent,
    ))
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    match admitted.dispatch_gate {
        super::super::RolloutDispatchGate::Admitted(intent) => {
            assert_eq!(intent.plan_identity(), admitted.plan.identity());
            assert_eq!(
                intent.attempt_identity(),
                admitted.reservation.attempt_identity()
            );
            assert_eq!(
                intent.idempotency_identity(),
                admitted.reservation.idempotency_identity()
            );
        }
        super::super::RolloutDispatchGate::ReserveBeforeEffect => {
            unreachable!("expected admitted dispatch")
        }
    }
}

#[test]
fn reserve_before_deploy_rejects_stale_foreign_and_invalid_input() {
    let stale_err = super::super::plan_reserve_before_deploy(&super::reserve_input(
        11,
        super::super::RolloutReservationState::ConfirmedCurrent,
    ))
    .err()
    .unwrap_or_else(|| unreachable!("expected stale plan error"));
    assert_eq!(
        stale_err,
        super::super::RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::StalePlan
        )
    );

    let foreign_err = super::super::plan_reserve_before_deploy(&super::reserve_input(
        10,
        super::super::RolloutReservationState::ForeignAttempt {
            foreign_attempt_key: "attempt-other".to_string(),
        },
    ))
    .err()
    .unwrap_or_else(|| unreachable!("expected reservation mismatch"));
    assert_eq!(
        foreign_err,
        super::super::RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::ReservationMismatch
        )
    );

    let mut bad = super::reserve_input(10, super::super::RolloutReservationState::Missing);
    bad.machine = alloc::string::String::new();
    assert_eq!(
        super::super::plan_reserve_before_deploy(&bad).err(),
        Some(super::super::RolloutReconcileError::InvalidInput("machine"))
    );
}
