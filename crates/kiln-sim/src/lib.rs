//! Deterministic chaos simulation engine for `kiln-fleet-core` fleet state machines.
//!
//! Executes seed-reproducible multi-actor schedules over [`kiln_fleet_core`]
//! pure state machines (`claims`, `drift`, `scheduling`, `finalizers`, `watch`,
//! and `admission`) and validates global safety invariants after every step.

pub mod assurance;
pub mod candidate_diff;
pub mod diff;
mod diff_sqlite;
pub mod failure_trace;
pub mod fixture;
pub mod raft_and_merge_train_dst;
pub mod repro_remediate;
pub mod rng;
pub mod runner;
pub mod vermilion_correspondence;
pub mod workflow_lifecycle;
pub mod world;

pub use diff::{
    DifferentialParityReport, SqliteFaultInjection, detect_sqlite_state_divergence,
    detect_synthetic_divergence, run_differential_parity,
};
pub use failure_trace::{
    DEFAULT_REPLAY_STEPS_PER_EVENT, FAILURE_TRACE_SCHEMA_V1, FailureEvent, FailureEventKind,
    FailureReplayOutcome, FailureReplayScenario, FailureTrace, FailureTraceError, KickbackReason,
    MAX_CONFLICTED_PATHS_PER_EVENT, MAX_FAILURE_TRACE_EVENTS, MAX_FAILURE_TRACE_HOSTS,
    MAX_FAILURE_TRACE_ID_LEN, MAX_FAILURE_TRACE_JSON_BYTES, MAX_FAILURE_TRACE_PATH_LEN,
    MAX_REPLAY_STEPS, MIN_REPLAY_STEPS, build_replay_scenario, derive_replay_seed,
    derive_trace_digest_hex, parse_failure_trace_json, replay_failure_trace,
    replay_failure_trace_json, validate_failure_trace,
};
pub use repro_remediate::{
    CapturedReproTrace, ProductionAnomaly, REPRO_REMEDIATE_SCHEMA_V1, RemediationApplyContract,
    RemediationApplyOutcome, ReproRemediateError, SecretScreenFinding,
    build_remediate_apply_contract, capture_and_verify_repro_trace, screen_text_for_secrets,
};
pub use rng::{DEFAULT_FALLBACK_SEED, REPRO_SEED_ENV, ReproSeed, ReproSeedParseError, SimRng};
pub use runner::{run_simulation, run_simulation_with_faults};
pub use workflow_lifecycle::{
    ALLOWED_MERGE_TARGET_BRANCH, ActiveMergeBatch, CairnGateStage, DEFAULT_MAX_BATCH_SIZE,
    DEFAULT_MAX_FIFO_SKIPS, DEFAULT_PIPELINE_REV, DEFAULT_TENANT_ACTIVE_CAP,
    DEFAULT_WORKFLOW_MAX_STEP_ADVANCE_MS, DEFAULT_WORKFLOW_REPO, DEFAULT_WORKFLOW_SIM_SEED,
    DEFAULT_WORKFLOW_SIM_STEPS, EjectionReason, ExecutionBackend, GREEN_FRESHNESS_WINDOW_MS,
    GateVerdict, LandingReceipt, MECHANICAL_REGEN_ALLOWLIST, PlannedTerminalOutcome,
    TerminalSnapshot, WorkflowAction, WorkflowAuditRecord, WorkflowEvent, WorkflowFaultConfig,
    WorkflowInvariantKind, WorkflowInvariantViolation, WorkflowItem, WorkflowMetrics,
    WorkflowPhase, WorkflowSimConfig, WorkflowSimReport, WorkflowSimWorld, WorkflowTraceEntry,
    apply_workflow_event, check_workflow_invariants, compute_candidate_set_id,
    compute_candidate_sha, compute_head_sha, compute_workflow_trace_digest_hex,
    compute_workflow_world_digest_hex, is_forbidden_merge_target, is_mechanical_regen_path,
    run_workflow_lifecycle_sim, run_workflow_lifecycle_sim_with_faults,
    verify_deterministic_replay,
};
pub use world::{
    DEFAULT_FDB_MAX_UNAVAILABLE, DEFAULT_MAX_STEP_ADVANCE_MS, DEFAULT_SIM_SEED, DEFAULT_SIM_STEPS,
    DEFAULT_WATCH_RING_CAPACITY, InvariantKind, InvariantViolation, SIM_EPOCH_MS, SimConfig,
    SimFaults, SimReport, SimWorld, check_invariants, compute_world_digest_hex,
    has_degraded_condition,
};

#[cfg(test)]
mod tests {
    use kiln_fleet_core::claims::{
        ClaimState, FleetAgent, FleetClaim, MirrorStatus, claim_identity, default_lease_for,
    };
    use kiln_fleet_core::drift::{
        ConditionStatus, MachineCondition, MachineConditionKind, MachineObservedStatus, MachineSpec,
    };
    use kiln_fleet_core::finalizers::{AttemptLifecyclePhase, FinalizerKey, TargetOutcome};
    use kiln_fleet_core::scheduling::PauseState;
    use kiln_fleet_core::scope::parse_scope;
    use kiln_fleet_core::watch::{WatchEventKind, WatchResourceKind};

    use super::*;

    fn test_config(seed: u64, steps: usize) -> SimConfig {
        SimConfig {
            seed,
            steps,
            hosts: vec![
                String::from("aspen1"),
                String::from("aspen2"),
                String::from("aspen3"),
                String::from("aspen4"),
            ],
            initial_time_ms: SIM_EPOCH_MS,
            max_step_advance_ms: 120_000,
            watch_ring_capacity: 32,
            fdb_max_unavailable: 1,
        }
    }

    #[test]
    fn identical_seeds_produce_byte_identical_reports() -> Result<(), InvariantViolation> {
        let config = test_config(0x5EED_CAFE_0001, 400);
        let first = run_simulation(&config)?;
        let second = run_simulation(&config)?;
        assert_eq!(first, second);
        assert_eq!(first.steps_executed, 400);
        assert_eq!(first.invariants_checked, 401);
        assert_eq!(first.final_digest_hex.len(), 64);

        // Zero seed is remapped deterministically without degeneracy.
        let zero_a = run_simulation(&test_config(0, 100))?;
        let zero_b = run_simulation(&test_config(0, 100))?;
        assert_eq!(zero_a, zero_b);
        assert_ne!(zero_a.final_digest_hex, first.final_digest_hex);
        Ok(())
    }

    #[test]
    fn multi_seed_chaos_sweep_exercises_all_subsystems_with_zero_violations()
    -> Result<(), InvariantViolation> {
        let mut total_claims_granted = 0_u64;
        let mut total_claims_denied = 0_u64;
        let mut total_pauses_applied = 0_u64;
        let mut total_pauses_denied_fdb = 0_u64;
        let mut total_drift_transitions = 0_u64;
        let mut total_finalizers_completed = 0_u64;
        let mut total_finalizers_force_cleared = 0_u64;
        let mut total_watch_events = 0_u64;
        let mut total_steps = 0_usize;

        for idx in 1..=25_u64 {
            let seed = 0xA11C_E000_u64.wrapping_add(idx.wrapping_mul(0x9E37_79B9));
            let config = test_config(seed, 400);
            let report = run_simulation(&config)?;
            assert_eq!(report.steps_executed, 400);
            assert_eq!(report.invariants_checked, 401);

            total_steps = total_steps.saturating_add(report.steps_executed);
            total_claims_granted = total_claims_granted.saturating_add(report.claims_granted);
            total_claims_denied = total_claims_denied.saturating_add(report.claims_denied);
            total_pauses_applied = total_pauses_applied.saturating_add(report.pauses_applied);
            total_pauses_denied_fdb =
                total_pauses_denied_fdb.saturating_add(report.pauses_denied_fdb);
            total_drift_transitions =
                total_drift_transitions.saturating_add(report.drift_transitions);
            total_finalizers_completed =
                total_finalizers_completed.saturating_add(report.finalizers_completed);
            total_finalizers_force_cleared =
                total_finalizers_force_cleared.saturating_add(report.finalizers_force_cleared);
            total_watch_events = total_watch_events.saturating_add(report.watch_events_emitted);
        }

        assert_eq!(total_steps, 10_000);
        assert!(total_claims_granted > 0, "expected granted claims");
        assert!(total_claims_denied > 0, "expected denied/conflicted claims");
        assert!(total_pauses_applied > 0, "expected applied pauses");
        assert!(total_pauses_denied_fdb > 0, "expected FDB pause denials");
        assert!(total_drift_transitions > 0, "expected drift transitions");
        assert!(
            total_finalizers_completed > 0,
            "expected completed finalizers"
        );
        assert!(
            total_finalizers_force_cleared > 0,
            "expected force-cleared finalizers"
        );
        // Ring capacity is 32, so > 32 events guarantees wrap-around evictions occurred.
        assert!(
            total_watch_events > 25 * 32,
            "expected watch ring eviction pressure across seeds"
        );
        Ok(())
    }

    #[test]
    fn negative_oracle_catches_corrupted_invariants() -> Result<(), String> {
        let config = test_config(42, 10);

        // 1. Overlapping live claims.
        let mut world = SimWorld::new(&config);
        let holder_a = FleetAgent {
            tool: String::from("omp"),
            host: String::from("aspen1"),
            session: String::from("s1"),
        };
        let holder_b = FleetAgent {
            tool: String::from("codex"),
            host: String::from("aspen2"),
            session: String::from("s2"),
        };
        let scope_whole = parse_scope("OnixResearch/kiln", ".").map_err(|e| e.message)?;
        let scope_narrow =
            parse_scope("OnixResearch/kiln", "crates/kiln-sim").map_err(|e| e.message)?;
        let id_a =
            claim_identity(&scope_whole, &holder_a, world.now_ms, 1).map_err(|e| e.message)?;
        let id_b =
            claim_identity(&scope_narrow, &holder_b, world.now_ms, 2).map_err(|e| e.message)?;
        let lease = default_lease_for(&scope_whole);
        world.claims.claims.insert(
            id_a.clone(),
            FleetClaim {
                identity: id_a,
                scope: scope_whole,
                holder: holder_a,
                purpose: String::from("overlap-a"),
                fence: 1,
                initial_fence: Some(1),
                granted_ms: world.now_ms,
                expires_ms: world.now_ms + lease,
                state: ClaimState::Open,
                attempt: None,
                claim_mirror: MirrorStatus::Pending,
                release_mirror: MirrorStatus::Pending,
                extra_scopes: Vec::new(),
                touched: Vec::new(),
                pinned: Vec::new(),
                carved_units: Vec::new(),
                renew_count: 0,
                whole_reason: None,
                holder_pid: None,
                rex_block_id: None,
                last_heartbeat_ms: None,
                orphaned_since_ms: None,
            },
        );
        world.claims.claims.insert(
            id_b.clone(),
            FleetClaim {
                identity: id_b,
                scope: scope_narrow,
                holder: holder_b,
                purpose: String::from("overlap-b"),
                fence: 2,
                initial_fence: Some(2),
                granted_ms: world.now_ms,
                expires_ms: world.now_ms + lease,
                state: ClaimState::Open,
                attempt: None,
                claim_mirror: MirrorStatus::Pending,
                release_mirror: MirrorStatus::Pending,
                extra_scopes: Vec::new(),
                touched: Vec::new(),
                pinned: Vec::new(),
                carved_units: Vec::new(),
                renew_count: 0,
                whole_reason: None,
                holder_pid: None,
                rex_block_id: None,
                last_heartbeat_ms: None,
                orphaned_since_ms: None,
            },
        );
        let err = check_invariants(&world).err();
        assert_eq!(
            err.map(|v| v.invariant),
            Some(InvariantKind::OverlappingOpenClaims)
        );

        // 2. Terminal finalizer with pending keys and force_cleared == false.
        let mut world = SimWorld::new(&config);
        let mut bad_finalizer = kiln_fleet_core::finalizers::FinalizerState::new();
        bad_finalizer.pending.insert(FinalizerKey::ClaimReleased);
        bad_finalizer.phase = AttemptLifecyclePhase::Terminal {
            outcome: TargetOutcome::Succeeded,
            completed_ms: world.now_ms,
            force_cleared: false,
        };
        world
            .finalizers
            .insert(String::from("attempt-bad"), bad_finalizer);
        assert_eq!(
            check_invariants(&world).err().map(|v| v.invariant),
            Some(InvariantKind::TerminalFinalizerWithPendingKeys)
        );

        // 3. Non-forced pause violating FDB max_unavailable.
        let mut world = SimWorld::new(&config);
        world.pauses.insert(
            String::from("aspen1"),
            PauseState::Paused {
                reason: String::from("bypass-1"),
                since_ms: world.now_ms,
                drain_deadline_ms: world.now_ms + 60_000,
            },
        );
        world.pauses.insert(
            String::from("aspen2"),
            PauseState::Paused {
                reason: String::from("bypass-2"),
                since_ms: world.now_ms,
                drain_deadline_ms: world.now_ms + 60_000,
            },
        );
        assert_eq!(
            check_invariants(&world).err().map(|v| v.invariant),
            Some(InvariantKind::DisruptionBudgetViolated)
        );

        // 4. Non-monotonic spec_generation and watch head_rv.
        let mut world = SimWorld::new(&config);
        world
            .last_spec_generations
            .insert(String::from("aspen1"), 5);
        world.specs.insert(
            String::from("aspen1"),
            MachineSpec {
                machine: String::from("aspen1"),
                target_rev: String::from("rev-1"),
                target_flake_ref: String::from("github:OnixResearch/onix-core#aspen1"),
                spec_generation: 4,
                updated_ms: world.now_ms,
            },
        );
        assert_eq!(
            check_invariants(&world).err().map(|v| v.invariant),
            Some(InvariantKind::NonMonotonicSpecGeneration)
        );

        let mut world = SimWorld::new(&config);
        let _ = world.watch.record(
            WatchEventKind::Added,
            WatchResourceKind::Machine,
            String::from("aspen1"),
            world.now_ms,
            None,
        );
        world.last_watch_head_rv = 10;
        assert_eq!(
            check_invariants(&world).err().map(|v| v.invariant),
            Some(InvariantKind::NonMonotonicWatchHeadRv)
        );

        // 5. Degraded host never misclassified when checking invariants (verify healthy state passes).
        let mut world = SimWorld::new(&config);
        world.specs.insert(
            String::from("aspen1"),
            MachineSpec {
                machine: String::from("aspen1"),
                target_rev: String::from("rev-1"),
                target_flake_ref: String::from("github:OnixResearch/onix-core#aspen1"),
                spec_generation: 1,
                updated_ms: world.now_ms,
            },
        );
        world.observed.insert(
            String::from("aspen1"),
            MachineObservedStatus {
                machine: String::from("aspen1"),
                observed_rev: Some(String::from("rev-1")),
                observed_generation: 1,
                system_path: None,
                conditions: vec![
                    MachineCondition {
                        kind: MachineConditionKind::Ready,
                        status: ConditionStatus::True,
                        observed_generation: 1,
                        reason: String::from("ok"),
                        updated_ms: world.now_ms,
                    },
                    MachineCondition {
                        kind: MachineConditionKind::Degraded,
                        status: ConditionStatus::True,
                        observed_generation: 1,
                        reason: String::from("failed"),
                        updated_ms: world.now_ms,
                    },
                ],
                reported_ms: world.now_ms,
            },
        );
        assert!(check_invariants(&world).is_ok());
        Ok(())
    }

    #[test]
    fn differential_parity_agrees_across_seeds() -> Result<(), String> {
        let seeds = [0x5EED_CAFE_0001_u64, 0, 42, 0xDEAD_BEEF_CAFE];
        for seed in seeds {
            let config = test_config(seed, 250);
            let report = run_differential_parity(&config)?;
            assert_eq!(
                report.comparison.verdict,
                differential_execution_core::ComparisonVerdict::Agreement
            );
            assert!(report.comparison.mismatch.is_none());
            assert_eq!(report.left_final_state, report.right_final_state);
            assert_eq!(report.primary_report, report.shadow_report);
            assert_ne!(
                report.replay_artifact.left_observation,
                report.replay_artifact.right_observation
            );
        }
        Ok(())
    }

    #[test]
    fn differential_harness_detects_synthetic_backend_divergence() -> Result<(), String> {
        let config = test_config(0x5EED_CAFE_0001, 200);
        let detected = detect_synthetic_divergence(&config)?;
        assert!(detected, "expected differential harness to flag divergence");
        Ok(())
    }

    #[test]
    fn self_healing_remediation_never_exceeds_attempt_budget_under_chaos() -> Result<(), String> {
        use kiln_fleet_core::remediation::{
            FailureSource, RemediationAttemptRecord, RemediationDecision, RemediationFailureReport,
            RemediationPolicy, compute_failure_fingerprint, plan_remediation,
        };
        let policy = RemediationPolicy {
            enabled: true,
            max_attempts_per_fingerprint: 3,
            cooldown_ms: 60_000,
            auto_remediate_branches: vec![String::from("main")],
            escalate_on_deploy_degraded: false,
        };
        let mut history: Vec<RemediationAttemptRecord> = Vec::new();
        let mut enqueued = 0u32;
        let mut escalated = 0u32;
        let mut deferred = 0u32;
        let mut skipped = 0u32;

        for step in 0..40u64 {
            let now_ms = 1_000_000 + step * 25_000;
            // Mark prior active attempt finished after 40s so cooldown/budget are exercised.
            for rec in &mut history {
                if rec.active && now_ms.saturating_sub(rec.started_ms) >= 40_000 {
                    rec.active = false;
                }
            }
            let report = RemediationFailureReport {
                repository: String::from("OnixResearch/kiln"),
                branch: String::from("main"),
                revision: format!("rev-{step}"),
                candidate_id: format!("cand-{step}"),
                source: FailureSource::NixBuild {
                    attr_path: String::from("packages.x86_64-linux.kiln-fleet"),
                    drv_path: Some(String::from("/nix/store/demo.drv")),
                },
                error_summary: String::from("error[E0425]: cannot find value in scope"),
                log_tail: format!("build log step {step}"),
                eval_warnings: vec![String::from("evaluation warning: deprecated attr")],
                reported_ms: now_ms,
            };
            let fp = compute_failure_fingerprint(&report).map_err(|e| e.message)?;
            let decision =
                plan_remediation(&policy, &report, &history, now_ms).map_err(|e| e.message)?;
            match decision {
                RemediationDecision::EnqueueRepairWork(plan) => {
                    assert_eq!(plan.fingerprint, fp);
                    enqueued += 1;
                    assert!(
                        enqueued <= policy.max_attempts_per_fingerprint,
                        "remediation exceeded retry budget"
                    );
                    history.push(RemediationAttemptRecord {
                        fingerprint: fp,
                        candidate_id: plan.candidate_id,
                        attempt_number: plan.attempt_number,
                        started_ms: now_ms,
                        active: true,
                    });
                }
                RemediationDecision::SkipActiveDuplicate { .. } => skipped += 1,
                RemediationDecision::DeferCooldown { .. } => deferred += 1,
                RemediationDecision::EscalateOperator {
                    attempts_exhausted, ..
                } => {
                    assert_eq!(attempts_exhausted, policy.max_attempts_per_fingerprint);
                    escalated += 1;
                }
                other => return Err(format!("unexpected decision: {other:?}")),
            }
        }
        assert_eq!(enqueued, 3);
        assert!(skipped >= 1);
        assert!(deferred >= 1);
        assert!(escalated >= 1);
        Ok(())
    }

    #[test]
    fn live_policy_multi_seed_chaos_preserves_monotonic_generation_and_bounds() -> Result<(), String>
    {
        use kiln_fleet_core::live_policy::{
            LiveMachineSlotOverride, LivePolicyPatch, LivePolicyState, MAX_LIVE_POLICY_OVERRIDES,
            MAX_MACHINE_SLOT_CAP, MAX_TICK_MS, MAX_WORKLOAD_AUDIENCES, MIN_TICK_MS,
            apply_live_policy_patch,
        };

        let run_seed = |seed: u64| -> Result<(LivePolicyState, u64, u64, u64), String> {
            let mut rng = SimRng::new(seed);
            let mut state = LivePolicyState::default();
            let mut now_ms = SIM_EPOCH_MS;
            let mut valid_applied = 0_u64;
            let mut invalid_rejected = 0_u64;
            let mut cap_rejected = 0_u64;

            for step in 0..120_u64 {
                now_ms = now_ms.saturating_add(rng.next_range_u64(1, 30_000));
                let mode = rng.next_usize(8);
                let prev = state.clone();

                let (patch, expect_valid) = match mode {
                    // Valid partial slot override + toggle update.
                    0..=3 => {
                        let count = rng.next_usize(4).saturating_add(1);
                        let mut machine_slots = Vec::with_capacity(count);
                        let mut used = std::collections::BTreeSet::new();
                        for _ in 0..count {
                            // Keep host pool within MAX_LIVE_POLICY_OVERRIDES during normal steps.
                            let host_idx = rng.next_usize(16);
                            if used.insert(host_idx) {
                                let max_slots = u32::try_from(
                                    rng.next_range_u64(0, u64::from(MAX_MACHINE_SLOT_CAP)),
                                )
                                .unwrap_or(MAX_MACHINE_SLOT_CAP);
                                machine_slots.push(LiveMachineSlotOverride {
                                    machine: format!("aspen-{host_idx}"),
                                    max_slots,
                                });
                            }
                        }
                        let tick_ms = if rng.chance(1, 2) {
                            Some(rng.next_range_u64(MIN_TICK_MS, MAX_TICK_MS))
                        } else {
                            None
                        };
                        let audiences = if rng.chance(1, 3) {
                            let aud_count = rng.next_usize(4);
                            let mut list = Vec::with_capacity(aud_count);
                            for idx in 0..aud_count {
                                list.push(format!("kiln-aud-{step}-{idx}"));
                            }
                            Some(list)
                        } else {
                            None
                        };
                        (
                            LivePolicyPatch {
                                machine_slots,
                                autonomous_reconcile: if rng.chance(1, 2) {
                                    Some(rng.chance(1, 2))
                                } else {
                                    None
                                },
                                auto_remediate: if rng.chance(1, 2) {
                                    Some(rng.chance(1, 2))
                                } else {
                                    None
                                },
                                tick_ms,
                                workload_identity_audiences: audiences,
                                reload_from_disk: rng.chance(1, 4),
                                ..LivePolicyPatch::default()
                            },
                            true,
                        )
                    }
                    // Invalid: max_slots exceeds MAX_MACHINE_SLOT_CAP.
                    4 => (
                        LivePolicyPatch {
                            machine_slots: vec![LiveMachineSlotOverride {
                                machine: String::from("aspen-0"),
                                max_slots: MAX_MACHINE_SLOT_CAP.saturating_add(1),
                            }],
                            ..LivePolicyPatch::default()
                        },
                        false,
                    ),
                    // Invalid: duplicate machine in single patch.
                    5 => (
                        LivePolicyPatch {
                            machine_slots: vec![
                                LiveMachineSlotOverride {
                                    machine: String::from("aspen-dup"),
                                    max_slots: 2,
                                },
                                LiveMachineSlotOverride {
                                    machine: String::from("aspen-dup"),
                                    max_slots: 4,
                                },
                            ],
                            ..LivePolicyPatch::default()
                        },
                        false,
                    ),
                    // Invalid: tick_ms out of bounds.
                    6 => {
                        let bad_tick = if rng.chance(1, 2) {
                            MIN_TICK_MS.saturating_sub(1)
                        } else {
                            MAX_TICK_MS.saturating_add(1)
                        };
                        (
                            LivePolicyPatch {
                                tick_ms: Some(bad_tick),
                                ..LivePolicyPatch::default()
                            },
                            false,
                        )
                    }
                    // Invalid: audience count cap or control char.
                    _ => {
                        let audiences = if rng.chance(1, 2) {
                            (0..=MAX_WORKLOAD_AUDIENCES)
                                .map(|i| format!("aud-{i}"))
                                .collect()
                        } else {
                            vec![String::from("bad\naudience")]
                        };
                        (
                            LivePolicyPatch {
                                workload_identity_audiences: Some(audiences),
                                ..LivePolicyPatch::default()
                            },
                            false,
                        )
                    }
                };

                match apply_live_policy_patch(&state, &patch, now_ms) {
                    Ok(next) => {
                        if !expect_valid {
                            return Err(format!(
                                "seed {seed} step {step}: expected invalid patch refusal, got Ok"
                            ));
                        }
                        assert_eq!(next.generation, prev.generation.saturating_add(1));
                        assert_eq!(next.updated_ms, now_ms);
                        assert!(next.machine_slot_overrides.len() <= MAX_LIVE_POLICY_OVERRIDES);
                        for &slots in next.machine_slot_overrides.values() {
                            assert!(slots <= MAX_MACHINE_SLOT_CAP);
                        }
                        if let Some(tick) = next.tick_ms {
                            assert!((MIN_TICK_MS..=MAX_TICK_MS).contains(&tick));
                        }
                        if let Some(auds) = &next.workload_identity_audiences {
                            assert!(auds.len() <= MAX_WORKLOAD_AUDIENCES);
                        }
                        if patch.autonomous_reconcile.is_none() {
                            assert_eq!(next.autonomous_reconcile, prev.autonomous_reconcile);
                        }
                        if patch.auto_remediate.is_none() {
                            assert_eq!(next.auto_remediate, prev.auto_remediate);
                        }
                        if patch.tick_ms.is_none() {
                            assert_eq!(next.tick_ms, prev.tick_ms);
                        }
                        state = next;
                        valid_applied = valid_applied.saturating_add(1);
                    }
                    Err(_) => {
                        if expect_valid {
                            return Err(format!(
                                "seed {seed} step {step}: valid live policy patch unexpectedly failed"
                            ));
                        }
                        assert_eq!(state, prev);
                        invalid_rejected = invalid_rejected.saturating_add(1);
                    }
                }
            }

            // Exercise merged MAX_LIVE_POLICY_OVERRIDES ceiling explicitly.
            let mut overflow_state = LivePolicyState::default();
            for idx in 0..MAX_LIVE_POLICY_OVERRIDES {
                let patch = LivePolicyPatch {
                    machine_slots: vec![LiveMachineSlotOverride {
                        machine: format!("cap-host-{idx}"),
                        max_slots: 1,
                    }],
                    ..LivePolicyPatch::default()
                };
                overflow_state = apply_live_policy_patch(&overflow_state, &patch, now_ms)
                    .map_err(|e| e.message)?;
            }
            let one_too_many = LivePolicyPatch {
                machine_slots: vec![LiveMachineSlotOverride {
                    machine: String::from("cap-host-overflow"),
                    max_slots: 1,
                }],
                ..LivePolicyPatch::default()
            };
            if apply_live_policy_patch(&overflow_state, &one_too_many, now_ms).is_err() {
                cap_rejected = cap_rejected.saturating_add(1);
            } else {
                return Err(String::from("expected MAX_LIVE_POLICY_OVERRIDES refusal"));
            }

            Ok((state, valid_applied, invalid_rejected, cap_rejected))
        };

        let mut total_valid = 0_u64;
        let mut total_invalid = 0_u64;
        let mut total_cap = 0_u64;
        for idx in 1..=12_u64 {
            let seed = 0x11CE_0000_u64.wrapping_add(idx.wrapping_mul(0x9E37_79B9));
            let first = run_seed(seed)?;
            let second = run_seed(seed)?;
            assert_eq!(first, second, "live_policy sim must be deterministic");
            total_valid = total_valid.saturating_add(first.1);
            total_invalid = total_invalid.saturating_add(first.2);
            total_cap = total_cap.saturating_add(first.3);
        }
        assert!(total_valid > 100);
        assert!(total_invalid > 100);
        assert_eq!(total_cap, 12);
        Ok(())
    }

    #[test]
    fn autoscaler_multi_seed_chaos_preserves_scaling_cooldown_and_budget_invariants()
    -> Result<(), String> {
        use kiln_fleet_core::autoscaler::{
            AutoscaleDecision, AutoscaleObservation, AutoscalePoolSpec, ComputeProviderKind,
            MAX_HOURLY_BUDGET_CENTS, MAX_POOL_WORKERS, MAX_PRESSURE_PERMILLE, MAX_SCALE_STEP,
            MIN_COOLDOWN_MS, plan_compute_scale,
        };

        #[derive(Clone, Debug, Eq, PartialEq)]
        struct AutoscaleSweepSummary {
            final_workers: u32,
            scale_ups: u64,
            scale_downs: u64,
            holds: u64,
            cooldowns: u64,
            budget_caps: u64,
        }

        let providers = [
            ComputeProviderKind::MicroVmPool,
            ComputeProviderKind::CloudApi,
            ComputeProviderKind::BareMetalWake,
            ComputeProviderKind::DryRun,
        ];

        let run_seed = |seed: u64| -> Result<AutoscaleSweepSummary, String> {
            let mut rng = SimRng::new(seed);
            let provider = providers
                .get(rng.next_usize(providers.len()))
                .copied()
                .unwrap_or(ComputeProviderKind::DryRun);
            let min_workers = u32::try_from(rng.next_range_u64(0, 3)).unwrap_or(1);
            let max_workers = min_workers
                .saturating_add(u32::try_from(rng.next_range_u64(4, 16)).unwrap_or(8))
                .min(MAX_POOL_WORKERS);
            let unit_cost_cents_per_hour = rng.next_range_u64(100, 500);
            let affordable_cap = rng.next_range_u64(
                u64::from(min_workers.saturating_add(2)),
                u64::from(max_workers),
            );
            let max_hourly_budget_cents = unit_cost_cents_per_hour
                .saturating_mul(affordable_cap)
                .min(MAX_HOURLY_BUDGET_CENTS);
            let spec = AutoscalePoolSpec {
                pool_id: format!("pool-{seed:x}"),
                provider,
                min_workers,
                max_workers,
                target_queue_per_worker: u32::try_from(rng.next_range_u64(1, 4)).unwrap_or(2),
                scale_up_cooldown_ms: rng.next_range_u64(MIN_COOLDOWN_MS, 60_000),
                scale_down_cooldown_ms: rng.next_range_u64(MIN_COOLDOWN_MS, 90_000),
                max_scale_step: u32::try_from(rng.next_range_u64(1, 4))
                    .unwrap_or(2)
                    .min(MAX_SCALE_STEP),
                unit_cost_cents_per_hour,
                max_hourly_budget_cents,
            };

            let mut total_workers = min_workers;
            let mut now_ms = SIM_EPOCH_MS;
            let mut last_scale_ms: Option<u64> = None;
            let mut summary = AutoscaleSweepSummary {
                final_workers: total_workers,
                scale_ups: 0,
                scale_downs: 0,
                holds: 0,
                cooldowns: 0,
                budget_caps: 0,
            };

            for step in 0..150_u64 {
                // Alternate short steps (triggering cooldowns) and long steps (allowing scale).
                let advance_ms = if rng.chance(1, 3) {
                    rng.next_range_u64(1_000, MIN_COOLDOWN_MS.saturating_sub(1))
                } else {
                    rng.next_range_u64(15_000, 120_000)
                };
                now_ms = now_ms.saturating_add(advance_ms);

                // Mix empty queue (scale-down), moderate load, and heavy bursts (budget cap).
                let queue_depth = match rng.next_usize(4) {
                    0 => 0,
                    1 => u32::try_from(rng.next_range_u64(1, 8)).unwrap_or(4),
                    2 => u32::try_from(rng.next_range_u64(10, 40)).unwrap_or(20),
                    _ => u32::try_from(rng.next_range_u64(50, 150)).unwrap_or(80),
                };
                let active_workers = if queue_depth == 0 {
                    if total_workers > 0 && rng.chance(1, 4) {
                        u32::try_from(rng.next_range_u64(0, u64::from(total_workers))).unwrap_or(0)
                    } else {
                        0
                    }
                } else {
                    total_workers.min(queue_depth)
                };
                let idle_workers = total_workers.saturating_sub(active_workers);
                let pressure_permille =
                    u16::try_from(rng.next_range_u64(0, u64::from(MAX_PRESSURE_PERMILLE)))
                        .unwrap_or(0);
                let obs = AutoscaleObservation {
                    queue_depth,
                    active_workers,
                    idle_workers,
                    draining_workers: u32::try_from(rng.next_usize(3)).unwrap_or(0),
                    pressure_permille,
                    now_ms,
                    last_scale_ms,
                };

                let decision = plan_compute_scale(&spec, &obs)
                    .map_err(|e| format!("seed {seed} step {step}: {}", e.message))?;

                match decision {
                    AutoscaleDecision::ScaleUp {
                        delta,
                        current_workers,
                        target_workers,
                        estimated_hourly_cents,
                        ..
                    } => {
                        assert_eq!(current_workers, total_workers);
                        assert!(delta >= 1 && delta <= spec.max_scale_step);
                        assert_eq!(target_workers, current_workers.saturating_add(delta));
                        assert!(target_workers <= spec.max_workers);
                        assert_eq!(
                            estimated_hourly_cents,
                            u64::from(target_workers).saturating_mul(spec.unit_cost_cents_per_hour)
                        );
                        if spec.unit_cost_cents_per_hour > 0 {
                            assert!(estimated_hourly_cents <= spec.max_hourly_budget_cents);
                        }
                        if let Some(last) = last_scale_ms {
                            assert!(now_ms >= last.saturating_add(spec.scale_up_cooldown_ms));
                        }
                        total_workers = target_workers;
                        last_scale_ms = Some(now_ms);
                        summary.scale_ups = summary.scale_ups.saturating_add(1);
                    }
                    AutoscaleDecision::ScaleDown {
                        delta,
                        current_workers,
                        target_workers,
                        estimated_hourly_cents,
                        ..
                    } => {
                        assert_eq!(queue_depth, 0, "must never scale down with non-zero queue");
                        assert_eq!(current_workers, total_workers);
                        assert!(delta >= 1 && delta <= spec.max_scale_step);
                        assert!(delta <= idle_workers, "must never terminate active workers");
                        assert_eq!(target_workers, current_workers.saturating_sub(delta));
                        assert!(target_workers >= spec.min_workers);
                        assert_eq!(
                            estimated_hourly_cents,
                            u64::from(target_workers).saturating_mul(spec.unit_cost_cents_per_hour)
                        );
                        if let Some(last) = last_scale_ms {
                            assert!(now_ms >= last.saturating_add(spec.scale_down_cooldown_ms));
                        }
                        total_workers = target_workers;
                        last_scale_ms = Some(now_ms);
                        summary.scale_downs = summary.scale_downs.saturating_add(1);
                    }
                    AutoscaleDecision::Hold {
                        current_workers, ..
                    } => {
                        assert_eq!(current_workers, total_workers);
                        summary.holds = summary.holds.saturating_add(1);
                    }
                    AutoscaleDecision::CooldownActive { retry_after_ms, .. } => {
                        assert!(retry_after_ms > 0);
                        assert!(last_scale_ms.is_some());
                        summary.cooldowns = summary.cooldowns.saturating_add(1);
                    }
                    AutoscaleDecision::BudgetCapped {
                        current_workers,
                        max_affordable_workers,
                        max_hourly_budget_cents: capped_budget,
                        ..
                    } => {
                        assert_eq!(current_workers, total_workers);
                        assert_eq!(capped_budget, spec.max_hourly_budget_cents);
                        assert!(spec.unit_cost_cents_per_hour > 0);
                        assert!(max_affordable_workers <= current_workers);
                        summary.budget_caps = summary.budget_caps.saturating_add(1);
                    }
                }
            }

            // Negative checks: invalid pressure or spec bounds are rejected.
            let bad_obs = AutoscaleObservation {
                queue_depth: 1,
                active_workers: 0,
                idle_workers: 0,
                draining_workers: 0,
                pressure_permille: MAX_PRESSURE_PERMILLE.saturating_add(1),
                now_ms,
                last_scale_ms: None,
            };
            assert!(plan_compute_scale(&spec, &bad_obs).is_err());

            let mut bad_spec = spec.clone();
            bad_spec.min_workers = bad_spec.max_workers.saturating_add(1);
            let ok_obs = AutoscaleObservation {
                queue_depth: 0,
                active_workers: 0,
                idle_workers: 0,
                draining_workers: 0,
                pressure_permille: 0,
                now_ms,
                last_scale_ms: None,
            };
            assert!(plan_compute_scale(&bad_spec, &ok_obs).is_err());

            summary.final_workers = total_workers;
            Ok(summary)
        };

        let mut total_up = 0_u64;
        let mut total_down = 0_u64;
        let mut total_hold = 0_u64;
        let mut total_cooldown = 0_u64;
        let mut total_budget = 0_u64;

        for idx in 1..=16_u64 {
            let seed = 0x5CA1_E000_u64.wrapping_add(idx.wrapping_mul(0x9E37_79B9));
            let first = run_seed(seed)?;
            let second = run_seed(seed)?;
            assert_eq!(first, second, "autoscaler sim must be deterministic");
            total_up = total_up.saturating_add(first.scale_ups);
            total_down = total_down.saturating_add(first.scale_downs);
            total_hold = total_hold.saturating_add(first.holds);
            total_cooldown = total_cooldown.saturating_add(first.cooldowns);
            total_budget = total_budget.saturating_add(first.budget_caps);
        }

        assert!(total_up > 0, "expected scale-up decisions");
        assert!(total_down > 0, "expected scale-down decisions");
        assert!(total_hold > 0, "expected hold decisions");
        assert!(total_cooldown > 0, "expected cooldown decisions");
        assert!(total_budget > 0, "expected budget-cap decisions");
        Ok(())
    }

    #[test]
    fn dst_violations_emit_canonical_repro_seed_replay_tokens() -> Result<(), String> {
        let seed = ReproSeed::from_env_or(0x0000_5EED_CAFE_0042);
        let violation = InvariantViolation {
            seed: seed.as_u64(),
            step: 17,
            now_ms: SIM_EPOCH_MS,
            invariant: InvariantKind::OverlappingOpenClaims,
            detail: String::from("synthetic conflict"),
        };
        let expected_token = seed.format_replay_token();
        assert_eq!(violation.repro_seed(), seed);
        assert_eq!(violation.replay_token(), expected_token);
        assert!(violation.to_string().contains(&expected_token));

        let wf_violation = WorkflowInvariantViolation {
            seed: seed.as_u64(),
            step: 9,
            now_ms: SIM_EPOCH_MS,
            invariant: WorkflowInvariantKind::ForbiddenMainTarget,
            detail: String::from("synthetic workflow breach"),
        };
        assert_eq!(wf_violation.repro_seed(), seed);
        assert_eq!(wf_violation.replay_token(), expected_token);
        assert!(wf_violation.to_string().contains(&expected_token));

        // Round-trip the emitted `0x...` token back into an identical simulation report.
        let token_hex = expected_token
            .strip_prefix("REPRO_SEED=")
            .ok_or_else(|| String::from("missing REPRO_SEED= prefix"))?;
        let parsed = ReproSeed::parse_str(token_hex).map_err(|err| err.to_string())?;
        assert_eq!(parsed, seed);
        let first = run_simulation(&test_config(seed.as_u64(), 120)).map_err(|e| e.to_string())?;
        let replayed =
            run_simulation(&test_config(parsed.as_u64(), 120)).map_err(|e| e.to_string())?;
        assert_eq!(first, replayed);
        Ok(())
    }
}
