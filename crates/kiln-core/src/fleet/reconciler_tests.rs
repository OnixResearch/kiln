use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::ToString;
use alloc::vec;

use super::*;
use crate::fleet::drift::{ConditionStatus, MachineCondition, MachineConditionKind};
use crate::fleet::finalizers::TargetOutcome;

const NOW_MS: u64 = 1_800_000_000_000;

fn spec(machine: &str, rev: &str, generation: u64) -> MachineSpec {
    MachineSpec {
        machine: machine.to_string(),
        target_rev: rev.to_string(),
        target_flake_ref: alloc::format!("github:OnixResearch/onix-core#{machine}"),
        spec_generation: generation,
        updated_ms: NOW_MS.saturating_sub(5_000),
    }
}

fn ready_condition(generation: u64) -> MachineCondition {
    MachineCondition {
        kind: MachineConditionKind::Ready,
        status: ConditionStatus::True,
        observed_generation: generation,
        reason: "ready".to_string(),
        updated_ms: NOW_MS.saturating_sub(1_000),
    }
}

fn degraded_condition(generation: u64, reason: &str) -> MachineCondition {
    MachineCondition {
        kind: MachineConditionKind::Degraded,
        status: ConditionStatus::True,
        observed_generation: generation,
        reason: reason.to_string(),
        updated_ms: NOW_MS.saturating_sub(1_000),
    }
}

fn status(
    machine: &str,
    rev: Option<&str>,
    generation: u64,
    reported_ms: u64,
    conditions: Vec<MachineCondition>,
) -> MachineObservedStatus {
    MachineObservedStatus {
        machine: machine.to_string(),
        observed_rev: rev.map(ToString::to_string),
        observed_generation: generation,
        system_path: Some(alloc::format!(
            "/nix/store/00000000000000000000000000000000-nixos-system-{machine}"
        )),
        conditions,
        reported_ms,
    }
}

fn in_sync_host(machine: &str, rev: &str, generation: u64) -> HostReconcileInput {
    HostReconcileInput {
        machine: machine.to_string(),
        spec: Some(spec(machine, rev, generation)),
        status: Some(status(
            machine,
            Some(rev),
            generation,
            NOW_MS,
            vec![ready_condition(generation)],
        )),
        cordon: None,
        active_attempts: 0,
        system_claim_held: false,
    }
}

fn drifted_host(machine: &str, target_rev: &str, generation: u64) -> HostReconcileInput {
    HostReconcileInput {
        machine: machine.to_string(),
        spec: Some(spec(machine, target_rev, generation)),
        status: Some(status(
            machine,
            Some("rev-old"),
            generation.saturating_sub(1),
            NOW_MS,
            vec![ready_condition(generation.saturating_sub(1))],
        )),
        cordon: None,
        active_attempts: 0,
        system_claim_held: false,
    }
}

fn cordoned(reason: &str) -> CordonState {
    CordonState::Cordoned {
        reason: reason.to_string(),
        since_ms: NOW_MS.saturating_sub(10_000),
        drain_deadline_ms: NOW_MS.saturating_add(290_000),
    }
}

#[test]
fn in_sync_fleet_produces_empty_actions() {
    let hosts = vec![
        in_sync_host("aspen3", "rev-2", 4),
        in_sync_host("aspen1", "rev-2", 4),
    ];
    let plan = plan_drift_reconcile(&hosts, &[], &RolloutPolicy::default(), NOW_MS);

    assert!(plan.actions.is_empty());
    assert_eq!(
        plan.in_sync_hosts,
        vec!["aspen1".to_string(), "aspen3".to_string()]
    );
    assert!(plan.drifted_hosts.is_empty());
    assert!(plan.degraded_hosts.is_empty());
    assert!(plan.unknown_hosts.is_empty());
}

// r[verify kiln.fleet.reconcile.rolling_wave]
// r[verify kiln.fleet.reconcile.wave_order]
#[test]
fn single_drifted_host_progresses_through_ordered_wave_phases() {
    let policy = RolloutPolicy::default();
    let budgets = vec![FleetDisruptionBudget {
        name: "aspen-agents".to_string(),
        hosts: vec!["aspen1".to_string(), "aspen3".to_string()],
        max_unavailable: 1,
    }];

    // Phase 1: AcquireDeployClaim when no system claim is held.
    let mut host = drifted_host("aspen1", "rev-new", 5);
    let plan1 = plan_drift_reconcile(core::slice::from_ref(&host), &budgets, &policy, NOW_MS);
    assert_eq!(
        plan1.actions,
        vec![DriftReconcileAction::AcquireDeployClaim {
            machine: "aspen1".to_string(),
            target_rev: "rev-new".to_string(),
            spec_generation: 5,
        }]
    );

    // Phase 2: CordonHost once claim is held (even if CordonState::Active is explicitly present).
    host.system_claim_held = true;
    host.cordon = Some(CordonState::Active);
    let plan2 = plan_drift_reconcile(core::slice::from_ref(&host), &budgets, &policy, NOW_MS);
    assert_eq!(
        plan2.actions,
        vec![DriftReconcileAction::CordonHost {
            machine: "aspen1".to_string(),
            reason: "rolling-deploy: rev-new".to_string(),
        }]
    );

    // Phase 3: WaitDrain while active_attempts > 0.
    host.cordon = Some(cordoned("rolling-deploy: rev-new"));
    host.active_attempts = 2;
    let plan3 = plan_drift_reconcile(core::slice::from_ref(&host), &budgets, &policy, NOW_MS);
    assert_eq!(
        plan3.actions,
        vec![DriftReconcileAction::WaitDrain {
            machine: "aspen1".to_string(),
            active_attempts: 2,
        }]
    );

    // Phase 4: RunDeploy once active_attempts == 0.
    host.active_attempts = 0;
    let plan4 = plan_drift_reconcile(core::slice::from_ref(&host), &budgets, &policy, NOW_MS);
    assert_eq!(
        plan4.actions,
        vec![DriftReconcileAction::RunDeploy {
            machine: "aspen1".to_string(),
            target_rev: "rev-new".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen1".to_string(),
            spec_generation: 5,
        }]
    );

    // Phase 5: UncordonHost once observed status confirms InSync.
    host.status = Some(status(
        "aspen1",
        Some("rev-new"),
        5,
        NOW_MS,
        vec![ready_condition(5)],
    ));
    let plan5 = plan_drift_reconcile(core::slice::from_ref(&host), &budgets, &policy, NOW_MS);
    assert_eq!(
        plan5.actions,
        vec![DriftReconcileAction::UncordonHost {
            machine: "aspen1".to_string(),
            reason: "rollout-complete".to_string(),
        }]
    );
    assert_eq!(plan5.in_sync_hosts, vec!["aspen1".to_string()]);
}

#[test]
fn multiple_drifted_hosts_respect_max_concurrent_rollouts_in_alphabetical_order() {
    let policy = RolloutPolicy::default();
    assert_eq!(policy.max_concurrent_rollouts, 1);

    // Unsorted input order: zeta first, alpha second.
    let hosts = vec![
        drifted_host("zeta", "rev-2", 2),
        drifted_host("alpha", "rev-2", 2),
        drifted_host("beta", "rev-2", 2),
    ];

    let plan = plan_drift_reconcile(&hosts, &[], &policy, NOW_MS);
    assert_eq!(
        plan.drifted_hosts,
        vec!["alpha".to_string(), "beta".to_string(), "zeta".to_string()]
    );
    assert_eq!(
        plan.actions,
        vec![DriftReconcileAction::AcquireDeployClaim {
            machine: "alpha".to_string(),
            target_rev: "rev-2".to_string(),
            spec_generation: 2,
        }]
    );

    // When beta is already rolling (claim held + cordoned), only beta advances; alpha does not start.
    let mut active_beta = drifted_host("beta", "rev-2", 2);
    active_beta.system_claim_held = true;
    active_beta.cordon = Some(cordoned("rolling-deploy: rev-2"));
    let hosts_with_active = vec![
        drifted_host("alpha", "rev-2", 2),
        active_beta,
        drifted_host("zeta", "rev-2", 2),
    ];
    let plan_active = plan_drift_reconcile(&hosts_with_active, &[], &policy, NOW_MS);
    assert_eq!(
        plan_active.actions,
        vec![DriftReconcileAction::RunDeploy {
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
fn degraded_host_halts_rollout_and_blocks_all_deploys_and_uncordons() {
    let mut cordoned_in_sync = in_sync_host("aspen1", "rev-2", 3);
    cordoned_in_sync.cordon = Some(cordoned("rolling-deploy"));
    cordoned_in_sync.system_claim_held = true;

    let mut degraded = in_sync_host("aspen3", "rev-2", 3);
    degraded.status = Some(status(
        "aspen3",
        Some("rev-2"),
        3,
        NOW_MS,
        vec![
            ready_condition(3),
            degraded_condition(3, "systemd-unit-failed"),
        ],
    ));

    let drifted = drifted_host("britton-desktop", "rev-2", 3);

    let plan = plan_drift_reconcile(
        &[drifted, degraded, cordoned_in_sync],
        &[],
        &RolloutPolicy::default(),
        NOW_MS,
    );

    assert_eq!(
        plan.actions,
        vec![DriftReconcileAction::HaltRollout {
            reason: RolloutHaltReason::DegradedHosts {
                hosts: vec!["aspen3".to_string()],
            },
        }]
    );
    assert_eq!(plan.degraded_hosts, vec!["aspen3".to_string()]);
    assert_eq!(plan.drifted_hosts, vec!["britton-desktop".to_string()]);
    assert_eq!(plan.in_sync_hosts, vec!["aspen1".to_string()]);
}

#[test]
fn fdb_quorum_violation_blocks_cordon_with_fdb_blocked() {
    let budgets = vec![FleetDisruptionBudget {
        name: "aspen-quorum".to_string(),
        hosts: vec!["aspen1".to_string(), "aspen3".to_string()],
        max_unavailable: 1,
    }];

    // aspen3 is manually cordoned (InSync, not rollout-cordoned -> stays cordoned).
    let mut aspen3 = in_sync_host("aspen3", "rev-1", 1);
    aspen3.cordon = Some(cordoned("manual-maintenance"));

    // aspen1 is Drifted and already holds the deploy claim, ready to cordon -> blocked by FDB.
    let mut aspen1 = drifted_host("aspen1", "rev-2", 2);
    aspen1.system_claim_held = true;

    let plan = plan_drift_reconcile(
        &[aspen1, aspen3],
        &budgets,
        &RolloutPolicy::default(),
        NOW_MS,
    );
    assert_eq!(
        plan.actions,
        vec![DriftReconcileAction::HaltRollout {
            reason: RolloutHaltReason::FdbBlocked {
                host: "aspen1".to_string(),
                budget: "aspen-quorum".to_string(),
            },
        }]
    );
}

#[test]
fn manual_cordon_without_system_claim_is_not_auto_uncordoned_and_unknown_is_classified() {
    let mut manual_cordoned = in_sync_host("aspen1", "rev-1", 1);
    manual_cordoned.cordon = Some(cordoned("manual-maintenance"));

    let unknown = HostReconcileInput {
        machine: "aspen3".to_string(),
        spec: Some(spec("aspen3", "rev-1", 1)),
        status: None,
        cordon: None,
        active_attempts: 0,
        system_claim_held: false,
    };

    let plan = plan_drift_reconcile(
        &[manual_cordoned, unknown],
        &[],
        &RolloutPolicy::default(),
        NOW_MS,
    );
    assert!(plan.actions.is_empty());
    assert_eq!(plan.in_sync_hosts, vec!["aspen1".to_string()]);
    assert_eq!(plan.unknown_hosts, vec!["aspen3".to_string()]);
}

#[test]
fn zero_concurrency_cap_halts_with_concurrency_cap_reached() {
    let policy = RolloutPolicy {
        max_concurrent_rollouts: 0,
        ..RolloutPolicy::default()
    };
    let hosts = vec![drifted_host("aspen1", "rev-2", 2)];
    let plan = plan_drift_reconcile(&hosts, &[], &policy, NOW_MS);
    assert_eq!(
        plan.actions,
        vec![DriftReconcileAction::HaltRollout {
            reason: RolloutHaltReason::ConcurrencyCapReached {
                active_hosts: vec![],
            },
        }]
    );
}

// r[verify kiln.fleet.reconcile.finalizer_backoff]
// r[verify kiln.fleet.reconcile.stuck_escalation]
#[test]
fn finalizer_reconciler_schedules_backoff_escalates_and_never_auto_clears_stuck() {
    let policy = FinalizerBackoffPolicy::default();
    assert_eq!(policy.base_backoff_ms, DEFAULT_CLEANUP_BASE_BACKOFF_MS);
    assert_eq!(policy.max_attempts, DEFAULT_MAX_CLEANUP_ATTEMPTS);

    let mut finalizers = BTreeMap::new();
    let mut attempt_counts = BTreeMap::new();

    // att-1: Terminating with 3 pending keys at different failure counts.
    finalizers.insert(
        "att-1".to_string(),
        FinalizerState {
            phase: AttemptLifecyclePhase::Terminating {
                target: TargetOutcome::Succeeded,
                started_ms: NOW_MS.saturating_sub(100_000),
            },
            pending: BTreeSet::from([
                FinalizerKey::WorktreePruned,
                FinalizerKey::ClaimReleased,
                FinalizerKey::HerdrPaneClosed,
            ]),
            attempts: BTreeMap::new(),
            force_clear_audit: None,
        },
    );
    // WorktreePruned: 0 prior attempts -> immediate ExecuteCleanup (attempt 1).
    attempt_counts.insert(
        ("att-1".to_string(), FinalizerKey::WorktreePruned),
        (0, NOW_MS),
    );
    // ClaimReleased: 2 prior failures at NOW_MS - 6_000 -> backoff is 5_000 * 2^1 = 10_000 -> WaitBackoff until NOW_MS + 4_000.
    attempt_counts.insert(
        ("att-1".to_string(), FinalizerKey::ClaimReleased),
        (2, NOW_MS.saturating_sub(6_000)),
    );
    // HerdrPaneClosed: 5 prior failures (== max_attempts) -> EscalateStuck.
    attempt_counts.insert(
        ("att-1".to_string(), FinalizerKey::HerdrPaneClosed),
        (DEFAULT_MAX_CLEANUP_ATTEMPTS, NOW_MS.saturating_sub(60_000)),
    );

    // att-2: Already FinalizerStuck -> counted in stuck_attempts, zero actions emitted (no auto-clear).
    finalizers.insert(
        "att-2".to_string(),
        FinalizerState {
            phase: AttemptLifecyclePhase::FinalizerStuck {
                target: TargetOutcome::Failed,
                stuck_key: FinalizerKey::GuestStopped,
                last_error: "vm stop timed out".to_string(),
            },
            pending: BTreeSet::from([FinalizerKey::GuestStopped]),
            attempts: BTreeMap::from([(FinalizerKey::GuestStopped, DEFAULT_MAX_CLEANUP_ATTEMPTS)]),
            force_clear_audit: None,
        },
    );

    // att-3: Terminal -> ignored.
    finalizers.insert(
        "att-3".to_string(),
        FinalizerState {
            phase: AttemptLifecyclePhase::Terminal {
                outcome: TargetOutcome::Succeeded,
                completed_ms: NOW_MS.saturating_sub(5_000),
                force_cleared: false,
            },
            pending: BTreeSet::new(),
            attempts: BTreeMap::new(),
            force_clear_audit: None,
        },
    );

    let plan = plan_finalizer_reconcile(&finalizers, &attempt_counts, &policy, NOW_MS);
    assert_eq!(plan.terminating_attempts, 1);
    assert_eq!(plan.stuck_attempts, 1);
    assert_eq!(
        plan.actions,
        vec![
            FinalizerReconcileAction::ExecuteCleanup {
                attempt_id: "att-1".to_string(),
                key: FinalizerKey::WorktreePruned,
                attempt_number: 1,
            },
            FinalizerReconcileAction::WaitBackoff {
                attempt_id: "att-1".to_string(),
                key: FinalizerKey::ClaimReleased,
                retry_at_ms: NOW_MS.saturating_add(4_000),
            },
            FinalizerReconcileAction::EscalateStuck {
                attempt_id: "att-1".to_string(),
                key: FinalizerKey::HerdrPaneClosed,
                reason: alloc::format!(
                    "exhausted {DEFAULT_MAX_CLEANUP_ATTEMPTS}/{DEFAULT_MAX_CLEANUP_ATTEMPTS} cleanup attempts for kiln.herdr/pane-closed"
                ),
            },
        ]
    );

    // Once clock advances to NOW_MS + 4_000, ClaimReleased becomes eligible for ExecuteCleanup (attempt 3).
    let plan_later =
        plan_finalizer_reconcile(&finalizers, &attempt_counts, &policy, NOW_MS + 4_000);
    assert!(
        plan_later
            .actions
            .contains(&FinalizerReconcileAction::ExecuteCleanup {
                attempt_id: "att-1".to_string(),
                key: FinalizerKey::ClaimReleased,
                attempt_number: 3,
            })
    );
}

#[test]
fn finalizer_backoff_caps_at_max_backoff_ms() {
    let policy = FinalizerBackoffPolicy {
        base_backoff_ms: 5_000,
        max_backoff_ms: 30_000,
        max_attempts: 10,
    };
    assert_eq!(finalizer_backoff_ms(&policy, 0), 0);
    assert_eq!(finalizer_backoff_ms(&policy, 1), 5_000);
    assert_eq!(finalizer_backoff_ms(&policy, 2), 10_000);
    assert_eq!(finalizer_backoff_ms(&policy, 3), 20_000);
    assert_eq!(finalizer_backoff_ms(&policy, 4), 30_000);
    assert_eq!(finalizer_backoff_ms(&policy, 9), 30_000);
}

fn reserve_input(
    current_revision: u64,
    reservation_state: RolloutReservationState,
) -> RolloutReserveInput {
    RolloutReserveInput {
        machine: "aspen1".to_string(),
        target_rev: "rev-new".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen1".to_string(),
        spec_generation: 5,
        observed_revision: 10,
        current_revision,
        prior_rev: "rev-old".to_string(),
        attempt_key: "attempt-1".to_string(),
        reservation_state,
    }
}

#[test]
fn reserve_before_deploy_plans_reservation_then_admits_exact_durable_dispatch() {
    let missing = plan_reserve_before_deploy(&reserve_input(10, RolloutReservationState::Missing))
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(
        missing.dispatch_gate,
        RolloutDispatchGate::ReserveBeforeEffect
    );
    assert_eq!(
        missing.publication_intent.expected_revision(),
        transactional_reconciliation_core::Revision::observed(10)
    );
    assert_eq!(
        missing.publication_intent.successor_revision(),
        transactional_reconciliation_core::Revision::observed(11)
    );

    let admitted = plan_reserve_before_deploy(&reserve_input(
        10,
        RolloutReservationState::ConfirmedCurrent,
    ))
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    match admitted.dispatch_gate {
        RolloutDispatchGate::Admitted(intent) => {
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
        RolloutDispatchGate::ReserveBeforeEffect => unreachable!("expected admitted dispatch"),
    }
}

#[test]
fn reserve_before_deploy_rejects_stale_revision_foreign_reservation_and_invalid_input() {
    let stale_err = plan_reserve_before_deploy(&reserve_input(
        11,
        RolloutReservationState::ConfirmedCurrent,
    ))
    .err()
    .unwrap_or_else(|| unreachable!("expected stale plan error"));
    assert_eq!(
        stale_err,
        RolloutReconcileError::Core(transactional_reconciliation_core::CoreError::StalePlan)
    );

    let foreign_err = plan_reserve_before_deploy(&reserve_input(
        10,
        RolloutReservationState::ForeignAttempt {
            foreign_attempt_key: "attempt-other".to_string(),
        },
    ))
    .err()
    .unwrap_or_else(|| unreachable!("expected reservation mismatch"));
    assert_eq!(
        foreign_err,
        RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::ReservationMismatch
        )
    );

    let mut bad = reserve_input(10, RolloutReservationState::Missing);
    bad.machine = String::new();
    let invalid_err = plan_reserve_before_deploy(&bad)
        .err()
        .unwrap_or_else(|| unreachable!("expected invalid input error"));
    assert_eq!(invalid_err, RolloutReconcileError::InvalidInput("machine"));
}

#[test]
fn classify_rollout_publication_distinguishes_published_stale_uncertain_and_invalid() {
    let reserved = plan_reserve_before_deploy(&reserve_input(10, RolloutReservationState::Missing))
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    let intent = &reserved.publication_intent;

    assert_eq!(
        classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::Applied {
                predecessor: intent.expected_revision(),
                successor: intent.successor_revision(),
                successor_content_identity: intent.successor_content_identity(),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::Published
    );
    assert_eq!(
        classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::NotApplied {
                current_revision: intent.expected_revision(),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::NotPublished
    );
    assert_eq!(
        classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::NotApplied {
                current_revision: transactional_reconciliation_core::Revision::observed(99),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::Stale
    );
    assert_eq!(
        classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::OutcomeUnknown
        ),
        transactional_reconciliation_core::PublicationClassification::Uncertain
    );
    assert_eq!(
        classify_rollout_publication(
            intent,
            transactional_reconciliation_core::PublicationObservation::Applied {
                predecessor: transactional_reconciliation_core::Revision::observed(99),
                successor: intent.successor_revision(),
                successor_content_identity: intent.successor_content_identity(),
            }
        ),
        transactional_reconciliation_core::PublicationClassification::Invalid
    );
}

// r[verify kiln.eco.core.reconciliation.recover]
#[test]
fn uncertain_commit_and_uncertain_deploy_enter_reconcile_only_and_require_explicit_acks() {
    let planned = plan_reserve_before_deploy(&reserve_input(
        10,
        RolloutReservationState::ConfirmedCurrent,
    ))
    .unwrap_or_else(|err| unreachable!("{err:?}"));

    // 1. Uncertain commit without read-back quarantines and emits ReconcileOnly with ReopenIntent.
    let mut input = RolloutRecoveryInput {
        machine: "aspen1".to_string(),
        plan: planned.plan.clone(),
        current_revision: 10,
        desired_state_identity: planned.desired_state_identity,
        policy_identity: planned.policy_identity,
        reservation: planned.reservation,
        binding: planned.binding,
        commit_observation: transactional_reconciliation_core::CommitObservation::OutcomeUnknown,
        read_back_observation: None,
        terminal_observation: None,
        retry_attempt_key: None,
        duplicate_risk_ack:
            transactional_reconciliation_core::DuplicateRiskAcknowledgement::Missing,
        unknown_outcome_ack:
            transactional_reconciliation_core::UnknownOutcomeAcknowledgement::Missing,
    };
    let quarantined =
        classify_rollout_cas_and_recovery(&input).unwrap_or_else(|err| unreachable!("{err:?}"));
    match quarantined {
        RolloutRecoveryAction::ReconcileOnly {
            persistence,
            reopen_intent,
        } => {
            assert_eq!(
                persistence.quarantine(),
                transactional_reconciliation_core::QuarantineStatus::Quarantined(
                    transactional_reconciliation_core::QuarantineReason::CommitOutcomeUnknown
                )
            );
            assert!(reopen_intent.is_some());
        }
        other => unreachable!("expected ReconcileOnly, got {other:?}"),
    }

    // 2. Read-back confirming prior revision clears quarantine and requests republish.
    input.read_back_observation = Some(
        transactional_reconciliation_core::ReadBackObservation::Prior {
            revision: planned.binding.expected_predecessor(),
            content_identity: planned.binding.predecessor_content_identity(),
        },
    );
    let republish =
        classify_rollout_cas_and_recovery(&input).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(matches!(
        republish,
        RolloutRecoveryAction::RepublishRequired { .. }
    ));

    // 3. Read-back confirming reservation + Unknown effect ack enters ReconcileOnly without retry.
    input.read_back_observation =
        Some(transactional_reconciliation_core::ReadBackObservation::Reservation(planned.binding));
    input.terminal_observation = Some(RolloutEffectAck::Unknown);
    let uncertain_effect =
        classify_rollout_cas_and_recovery(&input).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(matches!(
        uncertain_effect,
        RolloutRecoveryAction::ReconcileOnly {
            reopen_intent: None,
            ..
        }
    ));

    // 4. Retry without DuplicateRiskAcknowledgement::Accepted fails closed.
    input.retry_attempt_key = Some("attempt-2".to_string());
    let ack_err = classify_rollout_cas_and_recovery(&input)
        .err()
        .unwrap_or_else(|| unreachable!("expected acknowledgement required"));
    assert_eq!(
        ack_err,
        RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::AcknowledgementRequired
        )
    );

    // 5. Retry reusing same attempt_key fails closed even with ack.
    input.duplicate_risk_ack =
        transactional_reconciliation_core::DuplicateRiskAcknowledgement::Accepted;
    input.retry_attempt_key = Some("attempt-1".to_string());
    let reuse_err = classify_rollout_cas_and_recovery(&input)
        .err()
        .unwrap_or_else(|| unreachable!("expected attempt reuse error"));
    assert_eq!(
        reuse_err,
        RolloutReconcileError::Core(
            transactional_reconciliation_core::CoreError::AttemptIdentityReused
        )
    );

    // 6. Retry with distinct attempt_key and explicit duplicate-risk ack reserves retry.
    input.retry_attempt_key = Some("attempt-2".to_string());
    let retried =
        classify_rollout_cas_and_recovery(&input).unwrap_or_else(|err| unreachable!("{err:?}"));
    match retried {
        RolloutRecoveryAction::RetryReserved {
            next_reservation, ..
        } => {
            assert_ne!(
                next_reservation.attempt_identity(),
                planned.reservation.attempt_identity()
            );
        }
        other => unreachable!("expected RetryReserved, got {other:?}"),
    }

    // 7. Explicit unknown-outcome ack closes as AbandonedUnknown without inventing failure.
    input.retry_attempt_key = None;
    input.unknown_outcome_ack =
        transactional_reconciliation_core::UnknownOutcomeAcknowledgement::Accepted;
    let abandoned =
        classify_rollout_cas_and_recovery(&input).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(
        abandoned,
        RolloutRecoveryAction::AbandonedUnknown {
            published: transactional_reconciliation_core::admit_published(
                transactional_reconciliation_core::classify_commit(
                    planned.binding,
                    transactional_reconciliation_core::CommitObservation::Applied(planned.binding)
                ),
                planned.reservation
            )
            .unwrap_or_else(|err| unreachable!("{err:?}")),
            decision: transactional_reconciliation_core::AbandonDecision::AbandonedUnknown,
        }
    );

    // 8. Applied commit + Succeeded deploy receipt settles cleanly.
    input.commit_observation =
        transactional_reconciliation_core::CommitObservation::Applied(planned.binding);
    input.read_back_observation = None;
    input.unknown_outcome_ack =
        transactional_reconciliation_core::UnknownOutcomeAcknowledgement::Missing;
    input.terminal_observation = Some(RolloutEffectAck::Succeeded {
        receipt: "/nix/store/11111111111111111111111111111111-nixos-system-aspen1".to_string(),
    });
    let settled =
        classify_rollout_cas_and_recovery(&input).unwrap_or_else(|err| unreachable!("{err:?}"));
    assert!(matches!(
        settled,
        RolloutRecoveryAction::Settled {
            terminal: transactional_reconciliation_core::EffectTerminal::Succeeded(_),
            ..
        }
    ));
}
