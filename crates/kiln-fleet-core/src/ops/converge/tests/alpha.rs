use alloc::string::ToString;

#[test]
fn in_sync_fleet_produces_empty_actions() {
    let hosts = alloc::vec![
        super::in_sync_host("aspen3", "rev-2", 4),
        super::in_sync_host("aspen1", "rev-2", 4),
    ];
    let plan = super::super::plan_drift_reconcile(
        &hosts,
        &[],
        &super::super::RolloutPolicy::default(),
        super::NOW_MS,
    );
    assert!(plan.actions.is_empty());
    assert_eq!(
        plan.in_sync_hosts,
        alloc::vec!["aspen1".to_string(), "aspen3".to_string()]
    );
    assert!(plan.drifted_hosts.is_empty());
    assert!(plan.degraded_hosts.is_empty());
    assert!(plan.unknown_hosts.is_empty());
}

// r[verify kiln.fleet.reconcile.rolling_wave]
// r[verify kiln.fleet.reconcile.wave_order]
#[test]
fn single_drifted_host_progresses_through_ordered_wave_phases() {
    let policy = super::super::RolloutPolicy::default();
    let budgets = alloc::vec![crate::scheduling::FleetDisruptionBudget {
        name: "aspen-agents".to_string(),
        hosts: alloc::vec!["aspen1".to_string(), "aspen3".to_string()],
        max_unavailable: 1,
    }];
    let plan = |host: &super::super::HostReconcileInput| {
        super::super::plan_drift_reconcile(
            core::slice::from_ref(host),
            &budgets,
            &policy,
            super::NOW_MS,
        )
    };

    let mut host = super::drifted_host("aspen1", "rev-new", 5);
    assert_eq!(
        plan(&host).actions,
        alloc::vec![super::super::DriftReconcileAction::AcquireDeployClaim {
            machine: "aspen1".to_string(),
            target_rev: "rev-new".to_string(),
            spec_generation: 5,
        }]
    );

    host.system_claim_held = true;
    host.pause = Some(crate::scheduling::PauseState::Active);
    assert_eq!(
        plan(&host).actions,
        alloc::vec![super::super::DriftReconcileAction::PauseHost {
            machine: "aspen1".to_string(),
            reason: "rolling-deploy: rev-new".to_string(),
        }]
    );

    host.pause = Some(super::paused("rolling-deploy: rev-new"));
    host.active_attempts = 2;
    assert_eq!(
        plan(&host).actions,
        alloc::vec![super::super::DriftReconcileAction::WaitDrain {
            machine: "aspen1".to_string(),
            active_attempts: 2,
        }]
    );

    host.active_attempts = 0;
    assert_eq!(
        plan(&host).actions,
        alloc::vec![super::super::DriftReconcileAction::RunDeploy {
            machine: "aspen1".to_string(),
            target_rev: "rev-new".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen1".to_string(),
            spec_generation: 5,
        }]
    );

    host.status = Some(super::status(
        "aspen1",
        Some("rev-new"),
        5,
        super::NOW_MS,
        alloc::vec![super::ready_condition(5)],
    ));
    let plan5 = plan(&host);
    assert_eq!(
        plan5.actions,
        alloc::vec![super::super::DriftReconcileAction::ResumeHost {
            machine: "aspen1".to_string(),
            reason: "rollout-complete".to_string(),
        }]
    );
    assert_eq!(plan5.in_sync_hosts, alloc::vec!["aspen1".to_string()]);
}

#[test]
fn multiple_drifted_hosts_respect_max_concurrent_rollouts_in_alphabetical_order() {
    let policy = super::super::RolloutPolicy::default();
    assert_eq!(policy.max_concurrent_rollouts, 1);

    let hosts = alloc::vec![
        super::drifted_host("zeta", "rev-2", 2),
        super::drifted_host("alpha", "rev-2", 2),
        super::drifted_host("beta", "rev-2", 2),
    ];
    let plan = super::super::plan_drift_reconcile(&hosts, &[], &policy, super::NOW_MS);
    assert_eq!(
        plan.drifted_hosts,
        alloc::vec!["alpha".to_string(), "beta".to_string(), "zeta".to_string()]
    );
    assert_eq!(
        plan.actions,
        alloc::vec![super::super::DriftReconcileAction::AcquireDeployClaim {
            machine: "alpha".to_string(),
            target_rev: "rev-2".to_string(),
            spec_generation: 2,
        }]
    );

    let mut active_beta = super::drifted_host("beta", "rev-2", 2);
    active_beta.system_claim_held = true;
    active_beta.pause = Some(super::paused("rolling-deploy: rev-2"));
    let hosts_with_active = alloc::vec![
        super::drifted_host("alpha", "rev-2", 2),
        active_beta,
        super::drifted_host("zeta", "rev-2", 2),
    ];
    let plan_active =
        super::super::plan_drift_reconcile(&hosts_with_active, &[], &policy, super::NOW_MS);
    assert_eq!(
        plan_active.actions,
        alloc::vec![super::super::DriftReconcileAction::RunDeploy {
            machine: "beta".to_string(),
            target_rev: "rev-2".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#beta".to_string(),
            spec_generation: 2,
        }]
    );
}

// r[verify kiln.fleet.reconcile.halt_on_degraded]
// r[verify kiln.fleet.reconcile.degraded_halts]
#[test]
fn degraded_host_halts_rollout_and_blocks_all_deploys_and_resumes() {
    let mut paused_in_sync = super::in_sync_host("aspen1", "rev-2", 3);
    paused_in_sync.pause = Some(super::paused("rolling-deploy"));
    paused_in_sync.system_claim_held = true;

    let mut degraded = super::in_sync_host("aspen3", "rev-2", 3);
    degraded.status = Some(super::status(
        "aspen3",
        Some("rev-2"),
        3,
        super::NOW_MS,
        alloc::vec![
            super::ready_condition(3),
            super::degraded_condition(3, "systemd-unit-failed"),
        ],
    ));

    let drifted = super::drifted_host("britton-desktop", "rev-2", 3);
    let plan = super::super::plan_drift_reconcile(
        &[drifted, degraded, paused_in_sync],
        &[],
        &super::super::RolloutPolicy::default(),
        super::NOW_MS,
    );
    assert_eq!(
        plan.actions,
        alloc::vec![super::super::DriftReconcileAction::HaltRollout {
            reason: super::super::RolloutHaltReason::DegradedHosts {
                hosts: alloc::vec!["aspen3".to_string()],
            },
        }]
    );
    assert_eq!(plan.degraded_hosts, alloc::vec!["aspen3".to_string()]);
    assert_eq!(
        plan.drifted_hosts,
        alloc::vec!["britton-desktop".to_string()]
    );
    assert_eq!(plan.in_sync_hosts, alloc::vec!["aspen1".to_string()]);
}

#[test]
fn fdb_quorum_manual_pause_and_zero_concurrency_cap_are_enforced() {
    let budgets = alloc::vec![crate::scheduling::FleetDisruptionBudget {
        name: "aspen-quorum".to_string(),
        hosts: alloc::vec!["aspen1".to_string(), "aspen3".to_string()],
        max_unavailable: 1,
    }];
    let mut aspen3 = super::in_sync_host("aspen3", "rev-1", 1);
    aspen3.pause = Some(super::paused("manual-maintenance"));
    let mut aspen1 = super::drifted_host("aspen1", "rev-2", 2);
    aspen1.system_claim_held = true;

    let plan = super::super::plan_drift_reconcile(
        &[aspen1, aspen3],
        &budgets,
        &super::super::RolloutPolicy::default(),
        super::NOW_MS,
    );
    assert_eq!(
        plan.actions,
        alloc::vec![super::super::DriftReconcileAction::HaltRollout {
            reason: super::super::RolloutHaltReason::FdbBlocked {
                host: "aspen1".to_string(),
                budget: "aspen-quorum".to_string(),
            },
        }]
    );

    let mut manual_paused = super::in_sync_host("aspen1", "rev-1", 1);
    manual_paused.pause = Some(super::paused("manual-maintenance"));
    let unknown = super::super::HostReconcileInput {
        machine: "aspen3".to_string(),
        spec: Some(super::spec("aspen3", "rev-1", 1)),
        status: None,
        pause: None,
        active_attempts: 0,
        system_claim_held: false,
    };
    let manual_plan = super::super::plan_drift_reconcile(
        &[manual_paused, unknown],
        &[],
        &super::super::RolloutPolicy::default(),
        super::NOW_MS,
    );
    assert!(manual_plan.actions.is_empty());
    assert_eq!(manual_plan.unknown_hosts, alloc::vec!["aspen3".to_string()]);

    let zero_policy = super::super::RolloutPolicy {
        max_concurrent_rollouts: 0,
        ..super::super::RolloutPolicy::default()
    };
    let zero_plan = super::super::plan_drift_reconcile(
        &[super::drifted_host("aspen1", "rev-2", 2)],
        &[],
        &zero_policy,
        super::NOW_MS,
    );
    assert_eq!(
        zero_plan.actions,
        alloc::vec![super::super::DriftReconcileAction::HaltRollout {
            reason: super::super::RolloutHaltReason::ConcurrencyCapReached {
                active_hosts: alloc::vec![],
            },
        }]
    );
}

#[test]
fn chaos_regressions_fdb_counts_unknown_hosts_and_backoff_survives_u64_max() {
    let mut offline_a = super::drifted_host("aspen1", "rev-2", 2);
    offline_a.status = None;
    let drifted_b = super::drifted_host("aspen2", "rev-2", 2);
    let budget = crate::scheduling::FleetDisruptionBudget {
        name: alloc::string::String::from("aspen-quorum"),
        hosts: alloc::vec![
            alloc::string::String::from("aspen1"),
            alloc::string::String::from("aspen2"),
        ],
        max_unavailable: 1,
    };
    let policy = super::super::RolloutPolicy {
        max_concurrent_rollouts: 2,
        ..super::super::RolloutPolicy::default()
    };
    let plan = super::super::plan_drift_reconcile(
        &[offline_a, drifted_b],
        &[budget],
        &policy,
        super::NOW_MS,
    );
    assert!(matches!(
        plan.actions.as_slice(),
        [super::super::DriftReconcileAction::HaltRollout {
            reason: super::super::RolloutHaltReason::FdbBlocked { host, .. }
        }] if host == "aspen2"
    ));

    // Finalizer backoff must not be bypassed at u64::MAX when last_attempt_ms == now_ms.
    let mut finalizers = alloc::collections::BTreeMap::new();
    let mut state = crate::finalizers::FinalizerState {
        phase: crate::finalizers::AttemptLifecyclePhase::Terminating {
            target: crate::finalizers::TargetOutcome::Failed,
            started_ms: 100,
        },
        ..crate::finalizers::FinalizerState::default()
    };
    state
        .pending
        .insert(crate::finalizers::FinalizerKey::WorktreePruned);
    finalizers.insert(alloc::string::String::from("att-1"), state);
    let mut counts = alloc::collections::BTreeMap::new();
    counts.insert(
        (
            alloc::string::String::from("att-1"),
            crate::finalizers::FinalizerKey::WorktreePruned,
        ),
        (1u32, u64::MAX),
    );
    let fin_plan = super::super::plan_finalizer_reconcile(
        &finalizers,
        &counts,
        &super::super::FinalizerBackoffPolicy::default(),
        u64::MAX,
    );
    assert!(matches!(
        fin_plan.actions.as_slice(),
        [super::super::FinalizerReconcileAction::WaitBackoff { .. }]
    ));
}
