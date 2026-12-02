//! Finalizer failure persistence, backoff, escalation, and completion tests.

fn attach_and_request_finish(
    store: &mut kiln_implementer::Implementer,
    attempt_id: &str,
    key: kiln_fleet_core::finalizers::FinalizerKey,
    target: kiln_fleet_core::finalizers::TargetOutcome,
    start_ms: u64,
) -> super::TestResult {
    store.fleet_step_finalizer(
        attempt_id,
        kiln_fleet_core::finalizers::FinalizerCommand::Attach { key },
        start_ms,
    )?;
    store.fleet_step_finalizer(
        attempt_id,
        kiln_fleet_core::finalizers::FinalizerCommand::RequestFinish {
            target,
            now_ms: start_ms + 1,
        },
        start_ms + 1,
    )?;
    Ok(())
}

fn verify_first_failure_and_backoff(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    driver: &super::ScriptedDriver,
    clock: u64,
) -> super::TestResult {
    let state1 = store.fleet_finalizers()?;
    let fplan1 = kiln_fleet_core::reconciler::plan_finalizer_reconcile(
        &state1,
        executor.finalizer_attempt_counts(),
        executor.finalizer_policy(),
        clock,
    );
    let rv = store.fleet_head_rv()?;
    let rep1 = super::execute_finalizer_plan(executor, store, rv, &fplan1, clock);
    assert!(matches!(
        rep1.finalizer_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Failed {
            consecutive_failures: 1,
            ..
        })
    ));

    let state_wait = store.fleet_finalizers()?;
    let fplan_wait = kiln_fleet_core::reconciler::plan_finalizer_reconcile(
        &state_wait,
        executor.finalizer_attempt_counts(),
        executor.finalizer_policy(),
        clock + 1_000,
    );
    assert!(matches!(
        fplan_wait.actions.first(),
        Some(kiln_fleet_core::reconciler::FinalizerReconcileAction::WaitBackoff { .. })
    ));
    let rv = store.fleet_head_rv()?;
    let rep_wait = super::execute_finalizer_plan(executor, store, rv, &fplan_wait, clock + 1_000);
    assert!(matches!(
        rep_wait.finalizer_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Deferred { .. })
    ));
    assert_eq!(
        driver
            .cleanup_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    Ok(())
}

fn verify_escalation_to_stuck(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    attempt_fail: &str,
    clock: &mut u64,
) -> super::TestResult {
    for expected_count in 2..=super::super::MAX_CONSECUTIVE_FAILURES {
        *clock += 600_000;
        let st = store.fleet_finalizers()?;
        let fp = kiln_fleet_core::reconciler::plan_finalizer_reconcile(
            &st,
            executor.finalizer_attempt_counts(),
            executor.finalizer_policy(),
            *clock,
        );
        let rv = store.fleet_head_rv()?;
        let rep = super::execute_finalizer_plan(executor, store, rv, &fp, *clock);
        let outcome = rep.finalizer_results.first().map(|r| &r.outcome);
        if expected_count < super::super::MAX_CONSECUTIVE_FAILURES {
            assert!(matches!(
                outcome,
                Some(super::super::ActionExecutionOutcome::Failed {
                    consecutive_failures,
                    ..
                }) if *consecutive_failures == expected_count
            ));
        } else {
            assert!(matches!(
                outcome,
                Some(super::super::ActionExecutionOutcome::Escalated { .. })
            ));
        }
    }
    let persisted = store.fleet_finalizers()?;
    assert!(matches!(
        persisted.get(attempt_fail).map(|s| &s.phase),
        Some(
            kiln_fleet_core::finalizers::AttemptLifecyclePhase::FinalizerStuck {
                stuck_key: kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
                ..
            }
        )
    ));
    Ok(())
}

fn verify_success_completes_to_terminal(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    driver: &super::ScriptedDriver,
    clock: u64,
) -> super::TestResult {
    driver
        .fail_cleanup
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let attempt_ok = "att-ok-1";
    attach_and_request_finish(
        store,
        attempt_ok,
        kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased,
        kiln_fleet_core::finalizers::TargetOutcome::Succeeded,
        clock + 1,
    )?;
    let st_ok = store.fleet_finalizers()?;
    let fp_ok = kiln_fleet_core::reconciler::plan_finalizer_reconcile(
        &st_ok,
        executor.finalizer_attempt_counts(),
        executor.finalizer_policy(),
        clock + 10,
    );
    let rv = store.fleet_head_rv()?;
    let rep_ok = super::execute_finalizer_plan(executor, store, rv, &fp_ok, clock + 10);
    assert!(matches!(
        rep_ok.finalizer_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    let persisted_ok = store.fleet_finalizers()?;
    assert!(matches!(
        persisted_ok.get(attempt_ok).map(|s| &s.phase),
        Some(
            kiln_fleet_core::finalizers::AttemptLifecyclePhase::Terminal {
                force_cleared: false,
                ..
            }
        )
    ));
    Ok(())
}

#[test]
fn finalizer_failures_persist_and_escalate_to_stuck_and_success_completes() -> super::TestResult {
    let (_dir, mut store) = super::open_test_store()?;
    let driver = std::sync::Arc::new(super::ScriptedDriver::new(false, true));
    let mut executor = super::super::ReconcileExecutor::new(
        super::COORDINATOR,
        std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
    );
    let attempt_fail = "att-fail-1";
    attach_and_request_finish(
        &mut store,
        attempt_fail,
        kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
        kiln_fleet_core::finalizers::TargetOutcome::Failed,
        super::NOW_MS,
    )?;
    let mut clock = super::NOW_MS + 10;
    verify_first_failure_and_backoff(&mut executor, &mut store, &driver, clock)?;
    verify_escalation_to_stuck(&mut executor, &mut store, attempt_fail, &mut clock)?;
    verify_success_completes_to_terminal(&mut executor, &mut store, &driver, clock)?;
    Ok(())
}
