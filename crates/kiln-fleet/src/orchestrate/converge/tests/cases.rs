//! End-to-end drift rollout and subprocess driver validation tests.

use super::super::DeployDriver;

fn seed_host_a(store: &mut kiln_implementer::Implementer) -> super::TestResult {
    store.fleet_set_machine_spec(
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
    store.fleet_report_machine_status(
        kiln_fleet_core::drift::MachineObservedStatus {
            machine: super::HOST_A.to_owned(),
            observed_rev: Some("rev-1".to_owned()),
            observed_generation: 1,
            system_path: Some("/nix/store/old".to_owned()),
            conditions: vec![kiln_fleet_core::drift::MachineCondition {
                kind: kiln_fleet_core::drift::MachineConditionKind::Ready,
                status: kiln_fleet_core::drift::ConditionStatus::True,
                observed_generation: 1,
                reason: "ok".to_owned(),
                updated_ms: super::NOW_MS,
            }],
            reported_ms: super::NOW_MS,
        },
        super::NOW_MS,
    )?;
    Ok(())
}

fn verify_acquire_claim(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
) -> super::TestResult {
    let rv1 = store.fleet_head_rv()?;
    let plan1 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::AcquireDeployClaim {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-2".to_owned(),
                spec_generation: 1,
            },
        ],
        in_sync_hosts: Vec::new(),
        drifted_hosts: vec![super::HOST_A.to_owned()],
        degraded_hosts: Vec::new(),
        unknown_hosts: Vec::new(),
    };
    let r1 = super::execute_drift_plan(executor, store, rv1, &plan1, super::NOW_MS + 10);
    assert!(!r1.aborted_on_conflict);
    assert!(matches!(
        r1.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert_eq!(
        store.fleet_state()?.claims.live(super::NOW_MS + 10).count(),
        1
    );
    Ok(())
}

fn verify_pause_and_drain(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
) -> super::TestResult {
    let rv2 = store.fleet_head_rv()?;
    let plan2 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::PauseHost {
                machine: super::HOST_A.to_owned(),
                reason: "rolling-deploy: rev-2".to_owned(),
            },
        ],
        ..super::empty_drift_plan()
    };
    let r2 = super::execute_drift_plan(executor, store, rv2, &plan2, super::NOW_MS + 20);
    assert!(!r2.aborted_on_conflict);
    assert!(matches!(
        r2.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert!(matches!(
        store.fleet_scheduling_state()?.pauses.get(super::HOST_A),
        Some(kiln_fleet_core::scheduling::PauseState::Paused { .. })
    ));

    let rv3 = store.fleet_head_rv()?;
    let plan3 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::WaitDrain {
                machine: super::HOST_A.to_owned(),
                active_attempts: 2,
            },
        ],
        ..super::empty_drift_plan()
    };
    let r3 = super::execute_drift_plan(executor, store, rv3, &plan3, super::NOW_MS + 30);
    assert!(!r3.aborted_on_conflict);
    assert!(!r3.performed_mutation());
    assert!(matches!(
        r3.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Deferred { .. })
    ));
    Ok(())
}

fn verify_deploy_and_resume(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
    driver: &super::super::DryRunDeployDriver,
) -> super::TestResult {
    let rv4 = store.fleet_head_rv()?;
    let plan4 = kiln_fleet_core::reconciler::DriftReconcilePlan {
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
    let r4 = super::execute_drift_plan(executor, store, rv4, &plan4, super::NOW_MS + 40);
    assert!(!r4.aborted_on_conflict);
    assert!(matches!(
        r4.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert_eq!(
        driver.recorded_actions(),
        vec![super::super::DryRunAction::Deploy {
            host: super::HOST_A.to_owned(),
            target_rev: "rev-2".to_owned(),
        }]
    );

    let rv5 = store.fleet_head_rv()?;
    let plan5 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::ResumeHost {
                machine: super::HOST_A.to_owned(),
                reason: "rollout-complete".to_owned(),
            },
        ],
        ..super::empty_drift_plan()
    };
    let r5 = super::execute_drift_plan(executor, store, rv5, &plan5, super::NOW_MS + 50);
    assert!(!r5.aborted_on_conflict);
    assert!(matches!(
        r5.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Executed { .. })
    ));
    assert_eq!(
        store.fleet_scheduling_state()?.pauses.get(super::HOST_A),
        Some(&kiln_fleet_core::scheduling::PauseState::Active)
    );
    Ok(())
}

fn verify_halt_rollout(
    executor: &mut super::super::ReconcileExecutor,
    store: &mut kiln_implementer::Implementer,
) -> super::TestResult {
    let rv6 = store.fleet_head_rv()?;
    let plan6 = kiln_fleet_core::reconciler::DriftReconcilePlan {
        actions: vec![
            kiln_fleet_core::reconciler::DriftReconcileAction::HaltRollout {
                reason: kiln_fleet_core::reconciler::RolloutHaltReason::DegradedHosts {
                    hosts: vec![super::HOST_B.to_owned()],
                },
            },
            kiln_fleet_core::reconciler::DriftReconcileAction::RunDeploy {
                machine: super::HOST_A.to_owned(),
                target_rev: "rev-3".to_owned(),
                target_flake_ref: "github:onix/onix-core/rev-3".to_owned(),
                spec_generation: 2,
            },
        ],
        ..super::empty_drift_plan()
    };
    let r6 = super::execute_drift_plan(executor, store, rv6, &plan6, super::NOW_MS + 60);
    assert_eq!(r6.drift_results.len(), 1);
    assert!(matches!(
        r6.drift_results.first().map(|r| &r.outcome),
        Some(super::super::ActionExecutionOutcome::Halted { .. })
    ));
    Ok(())
}

#[test]
fn executes_all_drift_reconcile_actions_end_to_end_with_dry_run_driver() -> super::TestResult {
    let (_dir, mut store) = super::open_test_store()?;
    let driver = std::sync::Arc::new(super::super::DryRunDeployDriver::new());
    let mut executor = super::super::ReconcileExecutor::new(
        super::COORDINATOR,
        std::sync::Arc::clone(&driver) as std::sync::Arc<_>,
    );
    seed_host_a(&mut store)?;
    verify_acquire_claim(&mut executor, &mut store)?;
    verify_pause_and_drain(&mut executor, &mut store)?;
    verify_deploy_and_resume(&mut executor, &mut store, &driver)?;
    verify_halt_rollout(&mut executor, &mut store)?;
    Ok(())
}

#[test]
fn subprocess_driver_rejects_invalid_host_and_unconfigured_cleanup() {
    let driver = super::super::SubprocessDeployDriver::new(
        std::path::PathBuf::from("/nonexistent/onix-deploy"),
        std::path::PathBuf::from("/tmp"),
    )
    .with_max_output_bytes(32_768);
    assert!(driver.run_deploy("--bad-host", "rev-1").is_err());
    assert!(driver.run_deploy("aspen1", "--flag-injection").is_err());
    assert!(driver.run_deploy("aspen1", "rev with space").is_err());
    let cleanup_err = driver.cleanup_finalizer("att-1", "kiln.worktree/pruned");
    assert!(
        cleanup_err
            .as_ref()
            .is_err_and(|msg| msg.contains("reconcile_cleanup_unconfigured"))
    );

    let inputs = vec![kiln_fleet_core::reconciler::HostReconcileInput {
        machine: super::HOST_A.to_owned(),
        spec: None,
        status: None,
        pause: None,
        active_attempts: 0,
        system_claim_held: false,
    }];
    let policy = kiln_fleet_core::reconciler::RolloutPolicy {
        max_concurrent_rollouts: kiln_fleet_core::reconciler::DEFAULT_MAX_CONCURRENT_ROLLOUTS,
        stale_status_after_ms: kiln_fleet_core::drift::DEFAULT_STATUS_STALE_AFTER_MS,
        halt_on_any_degraded: true,
    };
    let plan =
        kiln_fleet_core::reconciler::plan_drift_reconcile(&inputs, &[], &policy, super::NOW_MS);
    assert!(plan.actions.is_empty());
}
