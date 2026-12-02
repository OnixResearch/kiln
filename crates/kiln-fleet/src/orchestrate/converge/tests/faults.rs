//! Fail-closed conflict and bounded host escalation tests.

#[test]
fn fails_closed_on_cas_conflict_and_fdb_violation() -> super::TestResult {
    let (_dir, mut store) = super::open_test_store()?;
    let driver = std::sync::Arc::new(super::ScriptedDriver::new(false, false));
    let mut executor = super::super::ReconcileExecutor::new(
        super::COORDINATOR,
        std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
    );

    let (_, head_rv) = store.fleet_set_machine_spec(
        &kiln_fleet_core::drift::SpecUpdateRequest {
            machine: super::HOST_A.to_owned(),
            target_rev: "rev-2".to_owned(),
            target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
            expected_generation: None,
        },
        None,
        super::COORDINATOR,
        true,
        super::NOW_MS,
    )?;
    let stale_rv = head_rv.saturating_sub(1);

    let deploy_plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                spec_generation: 1,
            },
        ],
        ..super::empty_drift_plan()
    };
    let cas_report = super::execute_drift_plan(
        &mut executor,
        &mut store,
        stale_rv,
        &deploy_plan,
        super::NOW_MS + 10,
    );
    assert!(cas_report.aborted_on_conflict);
    assert_eq!(
        driver
            .deploy_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert!(matches!(
        cas_report.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::ConflictFailClosed { .. })
    ));

    verify_fdb_rejection(&mut executor, &mut store, &driver)
}

fn verify_fdb_rejection(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    driver: &super::ScriptedDriver,
) -> super::TestResult {
    let (_, fdb_rv) = store.fleet_set_disruption_budgets(
        vec![kiln_fleet_core::scheduling::FleetDisruptionBudget {
            name: "gpu-pool".to_owned(),
            hosts: vec![super::HOST_A.to_owned()],
            max_unavailable: 0,
        }],
        None,
        super::COORDINATOR,
        true,
        super::NOW_MS + 20,
    )?;
    let pause_plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::PauseHost {
                machine: super::HOST_A.to_owned(),
                reason: "rolling-deploy: rev-2".to_owned(),
            },
            kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-2".to_owned(),
                spec_generation: 1,
            },
        ],
        ..super::empty_drift_plan()
    };
    let fdb_report =
        super::execute_drift_plan(executor, store, fdb_rv, &pause_plan, super::NOW_MS + 30);
    assert!(fdb_report.aborted_on_conflict);
    assert_eq!(fdb_report.drift_results.len(), 1);
    assert_eq!(
        driver
            .deploy_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    assert!(matches!(
        fdb_report.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::ConflictFailClosed { .. })
    ));
    Ok(())
}

#[test]
fn host_deploy_failures_escalate_at_max_consecutive_failures() -> super::TestResult {
    let (_dir, mut store) = super::open_test_store()?;
    let driver = std::sync::Arc::new(super::ScriptedDriver::new(true, false));
    let mut executor = super::super::ReconcileExecutor::new(
        super::COORDINATOR,
        std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
    );
    let plan = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-bad".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-bad".to_owned(),
                spec_generation: 1,
            },
        ],
        ..super::empty_drift_plan()
    };

    for attempt in 1..=super::super::MAX_CONSECUTIVE_FAILURES {
        let rv = store.fleet_head_rv()?;
        let report = super::execute_drift_plan(
            &mut executor,
            &mut store,
            rv,
            &plan,
            super::NOW_MS + u64::from(attempt),
        );
        assert_eq!(executor.host_failure_count(super::HOST_A), attempt);
        let outcome = report.drift_results.first().map(|r| &r.outcome);
        if attempt < super::super::MAX_CONSECUTIVE_FAILURES {
            assert!(matches!(
                outcome,
                Some(super::super::ActionExecutionOutcome::Failed {
                    consecutive_failures,
                    ..
                }) if *consecutive_failures == attempt
            ));
        } else {
            assert!(matches!(
                outcome,
                Some(super::super::ActionExecutionOutcome::Escalated { .. })
            ));
        }
    }
    assert_eq!(
        driver
            .deploy_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        super::super::MAX_CONSECUTIVE_FAILURES
    );

    let rv = store.fleet_head_rv()?;
    let suppressed =
        super::execute_drift_plan(&mut executor, &mut store, rv, &plan, super::NOW_MS + 100);
    assert_eq!(
        driver
            .deploy_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        super::super::MAX_CONSECUTIVE_FAILURES
    );
    assert!(matches!(
        suppressed.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Escalated { .. })
    ));
    Ok(())
}
