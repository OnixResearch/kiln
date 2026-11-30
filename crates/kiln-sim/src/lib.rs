//! Deterministic chaos simulation engine for `kiln-core` fleet state machines.
//!
//! Executes seed-reproducible multi-actor schedules over [`kiln_core::fleet`]
//! pure state machines (`claims`, `drift`, `scheduling`, `finalizers`, `watch`,
//! and `admission`) and validates global safety invariants after every step.

pub mod diff;
pub mod rng;
pub mod runner;
pub mod world;

pub use diff::{DifferentialParityReport, detect_synthetic_divergence, run_differential_parity};
pub use rng::{DEFAULT_FALLBACK_SEED, SimRng};
pub use runner::{run_simulation, run_simulation_with_faults};
pub use world::{
    DEFAULT_FDB_MAX_UNAVAILABLE, DEFAULT_MAX_STEP_ADVANCE_MS, DEFAULT_SIM_SEED, DEFAULT_SIM_STEPS,
    DEFAULT_WATCH_RING_CAPACITY, InvariantKind, InvariantViolation, SIM_EPOCH_MS, SimConfig,
    SimFaults, SimReport, SimWorld, check_invariants, compute_world_digest_hex,
    has_degraded_condition,
};

#[cfg(test)]
mod tests {
    use kiln_core::fleet::claims::{
        ClaimState, FleetAgent, FleetClaim, MirrorStatus, claim_identity, default_lease_for,
    };
    use kiln_core::fleet::drift::{
        ConditionStatus, MachineCondition, MachineConditionKind, MachineObservedStatus, MachineSpec,
    };
    use kiln_core::fleet::finalizers::{AttemptLifecyclePhase, FinalizerKey, TargetOutcome};
    use kiln_core::fleet::scheduling::CordonState;
    use kiln_core::fleet::scope::parse_scope;
    use kiln_core::fleet::watch::{WatchEventKind, WatchResourceKind};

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
        let mut total_cordons_applied = 0_u64;
        let mut total_cordons_denied_fdb = 0_u64;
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
            total_cordons_applied = total_cordons_applied.saturating_add(report.cordons_applied);
            total_cordons_denied_fdb =
                total_cordons_denied_fdb.saturating_add(report.cordons_denied_fdb);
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
        assert!(total_cordons_applied > 0, "expected applied cordons");
        assert!(total_cordons_denied_fdb > 0, "expected FDB cordon denials");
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
            },
        );
        let err = check_invariants(&world).err();
        assert_eq!(
            err.map(|v| v.invariant),
            Some(InvariantKind::OverlappingOpenClaims)
        );

        // 2. Terminal finalizer with pending keys and force_cleared == false.
        let mut world = SimWorld::new(&config);
        let mut bad_finalizer = kiln_core::fleet::finalizers::FinalizerState::new();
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

        // 3. Non-forced cordon violating FDB max_unavailable.
        let mut world = SimWorld::new(&config);
        world.cordons.insert(
            String::from("aspen1"),
            CordonState::Cordoned {
                reason: String::from("bypass-1"),
                since_ms: world.now_ms,
                drain_deadline_ms: world.now_ms + 60_000,
            },
        );
        world.cordons.insert(
            String::from("aspen2"),
            CordonState::Cordoned {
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
        use kiln_core::fleet::remediation::{
            FailureSource, RemediationAttemptRecord, RemediationDecision,
            RemediationFailureReport, RemediationPolicy, compute_failure_fingerprint,
            plan_remediation,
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
            let decision = plan_remediation(&policy, &report, &history, now_ms)
                .map_err(|e| e.message)?;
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
}
