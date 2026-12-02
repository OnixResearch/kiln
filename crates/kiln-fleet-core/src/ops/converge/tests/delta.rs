use alloc::string::ToString;

fn make_drifted(machine: &str) -> super::super::HostReconcileInput {
    super::drifted_host(machine, "rev-2", 2)
}

fn make_in_sync(machine: &str) -> super::super::HostReconcileInput {
    super::in_sync_host(machine, "rev-2", 2)
}

#[test]
fn check_rollout_freshness_detects_revision_desired_and_policy_drift()
-> Result<(), super::super::RolloutReconcileError> {
    let planned = super::super::plan_reserve_before_deploy(&super::reserve_input(
        10,
        super::super::RolloutReservationState::Missing,
    ))?;

    assert_eq!(
        super::super::check_rollout_freshness(
            &planned.plan,
            10,
            planned.desired_state_identity,
            planned.policy_identity,
        ),
        Ok(())
    );
    assert_eq!(
        super::super::check_rollout_freshness(
            &planned.plan,
            11,
            planned.desired_state_identity,
            planned.policy_identity,
        ),
        Err(transactional_reconciliation_core::FreshnessError::Revision)
    );
    assert_eq!(
        super::super::check_rollout_freshness(
            &planned.plan,
            10,
            planned.policy_identity,
            planned.policy_identity,
        ),
        Err(transactional_reconciliation_core::FreshnessError::DesiredState)
    );
    assert_eq!(
        super::super::check_rollout_freshness(
            &planned.plan,
            10,
            planned.desired_state_identity,
            planned.desired_state_identity,
        ),
        Err(transactional_reconciliation_core::FreshnessError::Policy)
    );
    Ok(())
}

fn base_cleanup_input() -> super::super::FinalizerCleanupInput {
    super::super::FinalizerCleanupInput {
        attempt_id: "att-42".to_string(),
        key: crate::finalizers::FinalizerKey::ClaimReleased,
        failed_attempts: 2,
        last_attempt_ms: super::NOW_MS.saturating_sub(4_000),
        now_ms: super::NOW_MS,
        observed_revision: 7,
        current_revision: 7,
        cleanup_attempt_key: "cleanup-3".to_string(),
        reservation_state: super::super::RolloutReservationState::Missing,
        commit_observation: None,
        read_back_observation: None,
        terminal_observation: None,
    }
}

// r[verify kiln.eco.core.reconciliation.backoff]
#[test]
fn finalizer_cleanup_transition_bounds_backoff_and_escalates()
-> Result<(), super::super::RolloutReconcileError> {
    let policy = super::super::FinalizerBackoffPolicy::default();
    let wait_input = base_cleanup_input();
    assert_eq!(
        super::super::plan_finalizer_cleanup_transition(&wait_input, &policy)?,
        super::super::FinalizerCleanupDecision::WaitBackoff {
            attempt_id: "att-42".to_string(),
            key: crate::finalizers::FinalizerKey::ClaimReleased,
            delay_ms: 10_000,
            retry_at_ms: super::NOW_MS.saturating_add(6_000),
        }
    );

    let mut ready_input = wait_input.clone();
    ready_input.now_ms = super::NOW_MS.saturating_add(6_000);
    let super::super::FinalizerCleanupDecision::ReserveBeforeCleanup {
        binding,
        attempt_number: 3,
        ..
    } = super::super::plan_finalizer_cleanup_transition(&ready_input, &policy)?
    else {
        return Err(super::super::RolloutReconcileError::InvalidInput(
            "unexpected",
        ));
    };

    ready_input.reservation_state = super::super::RolloutReservationState::ConfirmedCurrent;
    assert!(matches!(
        super::super::plan_finalizer_cleanup_transition(&ready_input, &policy)?,
        super::super::FinalizerCleanupDecision::ExecuteCleanup {
            attempt_number: 3,
            ..
        }
    ));

    ready_input.commit_observation =
        Some(transactional_reconciliation_core::CommitObservation::OutcomeUnknown);
    assert!(matches!(
        super::super::plan_finalizer_cleanup_transition(&ready_input, &policy)?,
        super::super::FinalizerCleanupDecision::ReconcileOnly {
            reopen_intent: Some(_),
            ..
        }
    ));

    ready_input.commit_observation =
        Some(transactional_reconciliation_core::CommitObservation::Applied(binding));
    ready_input.terminal_observation = Some(super::super::RolloutEffectAck::Succeeded {
        receipt: "claim-released-ok".to_string(),
    });
    assert!(matches!(
        super::super::plan_finalizer_cleanup_transition(&ready_input, &policy)?,
        super::super::FinalizerCleanupDecision::Settled {
            terminal: transactional_reconciliation_core::EffectTerminal::Succeeded(_),
            ..
        }
    ));

    let mut cap_input = wait_input;
    cap_input.failed_attempts = super::super::DEFAULT_MAX_CLEANUP_ATTEMPTS;
    assert!(matches!(
        super::super::plan_finalizer_cleanup_transition(&cap_input, &policy)?,
        super::super::FinalizerCleanupDecision::EscalateStuck { attempts, .. }
            if attempts == super::super::DEFAULT_MAX_CLEANUP_ATTEMPTS
    ));
    Ok(())
}

// r[verify kiln.eco.core.execution_graph.cycle]
#[test]
fn compute_rollout_waves_rejects_cycles_and_unknown_dependencies() {
    let cyclic = alloc::vec![
        super::super::RolloutWaveNode {
            machine: "aspen1".to_string(),
            depends_on: alloc::vec!["aspen3".to_string()],
        },
        super::super::RolloutWaveNode {
            machine: "aspen3".to_string(),
            depends_on: alloc::vec!["aspen1".to_string()],
        },
    ];
    assert_eq!(
        super::super::compute_rollout_waves(&cyclic),
        Err(super::super::RolloutWaveError::CyclicDependency {
            hosts: alloc::vec!["aspen1".to_string(), "aspen3".to_string()],
        })
    );

    let unknown_dep = alloc::vec![super::super::RolloutWaveNode {
        machine: "aspen1".to_string(),
        depends_on: alloc::vec!["ghost-host".to_string()],
    }];
    assert_eq!(
        super::super::compute_rollout_waves(&unknown_dep),
        Err(super::super::RolloutWaveError::UnknownDependency {
            machine: "aspen1".to_string(),
            dependency: "ghost-host".to_string(),
        })
    );
}

fn sample_wave_dag() -> alloc::vec::Vec<super::super::RolloutWaveNode> {
    alloc::vec![
        super::super::RolloutWaveNode {
            machine: "canary".to_string(),
            depends_on: alloc::vec![]
        },
        super::super::RolloutWaveNode {
            machine: "aspen1".to_string(),
            depends_on: alloc::vec!["canary".to_string()]
        },
        super::super::RolloutWaveNode {
            machine: "aspen3".to_string(),
            depends_on: alloc::vec!["canary".to_string()]
        },
        super::super::RolloutWaveNode {
            machine: "desktop".to_string(),
            depends_on: alloc::vec!["aspen1".to_string(), "aspen3".to_string()]
        },
    ]
}

fn assert_degraded_wave_halt(
    dag: &[super::super::RolloutWaveNode],
    policy: &super::super::RolloutPolicy,
) -> Result<(), super::super::RolloutWaveError> {
    let mut degraded_canary = make_in_sync("canary");
    if let Some(st) = degraded_canary.status.as_mut() {
        st.conditions
            .push(super::degraded_condition(2, "deploy-guard-failed"));
    }
    let halted = super::super::plan_ordered_rollout_waves(
        dag,
        &[
            make_drifted("desktop"),
            make_drifted("aspen3"),
            make_drifted("aspen1"),
            degraded_canary,
        ],
        &[],
        policy,
        super::NOW_MS,
    )?;
    assert_eq!(
        halted.next_plan.actions,
        alloc::vec![super::super::DriftReconcileAction::HaltRollout {
            reason: super::super::RolloutHaltReason::DegradedHosts {
                hosts: alloc::vec!["canary".to_string()]
            },
        }]
    );
    Ok(())
}

// r[verify kiln.eco.core.execution_graph.waves]
#[test]
fn ordered_rollout_waves_enforce_edges_concurrency_and_degraded_halt()
-> Result<(), super::super::RolloutWaveError> {
    let dag = sample_wave_dag();
    let policy = super::super::RolloutPolicy::default();
    let wave1 = super::super::plan_ordered_rollout_waves(
        &dag,
        &[
            make_drifted("desktop"),
            make_drifted("aspen3"),
            make_drifted("aspen1"),
            make_drifted("canary"),
        ],
        &[],
        &policy,
        super::NOW_MS,
    )?;
    assert_eq!(
        wave1.waves,
        alloc::vec![
            alloc::vec!["canary".to_string()],
            alloc::vec!["aspen1".to_string(), "aspen3".to_string()],
            alloc::vec!["desktop".to_string()],
        ]
    );
    assert_eq!(
        wave1.blocked_hosts,
        alloc::vec![
            "aspen1".to_string(),
            "aspen3".to_string(),
            "desktop".to_string()
        ]
    );
    assert_eq!(
        wave1.next_plan.actions,
        alloc::vec![super::super::DriftReconcileAction::AcquireDeployClaim {
            machine: "canary".to_string(),
            target_rev: "rev-2".to_string(),
            spec_generation: 2,
        }]
    );

    let wave2 = super::super::plan_ordered_rollout_waves(
        &dag,
        &[
            make_drifted("desktop"),
            make_drifted("aspen3"),
            make_drifted("aspen1"),
            make_in_sync("canary"),
        ],
        &[],
        &policy,
        super::NOW_MS,
    )?;
    assert_eq!(wave2.blocked_hosts, alloc::vec!["desktop".to_string()]);
    assert_eq!(
        wave2.next_plan.actions,
        alloc::vec![super::super::DriftReconcileAction::AcquireDeployClaim {
            machine: "aspen1".to_string(),
            target_rev: "rev-2".to_string(),
            spec_generation: 2,
        }]
    );
    assert_degraded_wave_halt(&dag, &policy)
}
