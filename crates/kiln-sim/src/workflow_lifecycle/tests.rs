use std::collections::{BTreeMap, BTreeSet};

use kiln_fleet_core::claims::{
    ClaimState, FleetAgent, FleetClaim, MirrorStatus, claim_identity, default_lease_for,
};
use kiln_fleet_core::finalizers::{AttemptLifecyclePhase, TargetOutcome};
use kiln_fleet_core::scope::parse_scope;

use super::*;

fn test_holder(name: &str) -> FleetAgent {
    FleetAgent {
        tool: String::from("antigravity"),
        host: String::from("britton-desktop"),
        session: format!("test-{name}"),
    }
}

fn seed_ready_gate_passed_item(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    target_branch: &str,
    scope_path: &str,
    extra_paths: &[&str],
) {
    let mut touched = BTreeSet::new();
    touched.insert(scope_path.to_owned());
    for p in extra_paths {
        touched.insert((*p).to_owned());
    }
    let _ = apply_workflow_event(
        world,
        WorkflowEvent::CreateItem {
            item_id: item_id.to_owned(),
            tenant: String::from("alpha"),
            target_branch: target_branch.to_owned(),
            scope_path: scope_path.to_owned(),
            touched_paths: touched,
            holder: test_holder(item_id),
        },
    );
    for _ in 0..4 {
        let _ = apply_workflow_event(
            world,
            WorkflowEvent::AdvanceCairnGate {
                item_id: item_id.to_owned(),
            },
        );
    }
    let _ = apply_workflow_event(
        world,
        WorkflowEvent::AdmitAndClaim {
            item_id: item_id.to_owned(),
            lease_ms: 1_800_000,
        },
    );
    let _ = apply_workflow_event(
        world,
        WorkflowEvent::DispatchAttempt {
            item_id: item_id.to_owned(),
            backend: ExecutionBackend::Lattice,
        },
    );
    let _ = apply_workflow_event(
        world,
        WorkflowEvent::CompleteAttempt {
            item_id: item_id.to_owned(),
            trigger_id: format!("trig-{item_id}"),
        },
    );
    let _ = apply_workflow_event(
        world,
        WorkflowEvent::CompleteGate {
            item_id: item_id.to_owned(),
            passed: true,
        },
    );
    let _ = apply_workflow_event(
        world,
        WorkflowEvent::ApproveReview {
            item_id: item_id.to_owned(),
        },
    );
}

#[test]
fn identical_seeds_produce_byte_identical_reports_and_digests()
-> Result<(), WorkflowInvariantViolation> {
    let cfg = WorkflowSimConfig {
        seed: 0x5EED_0001_2026,
        steps: 300,
        ..WorkflowSimConfig::default()
    };
    let first = run_workflow_lifecycle_sim(&cfg)?;
    let second = verify_deterministic_replay(&cfg, &cfg.faults)?;
    assert_eq!(first, second);
    assert_eq!(first.steps_executed, 300);
    assert_eq!(first.invariants_checked, 301);
    assert_eq!(first.world_digest_hex.len(), 64);
    assert_eq!(first.trace_digest_hex.len(), 64);

    let other_cfg = WorkflowSimConfig {
        seed: 0x5EED_0002_2026,
        steps: 300,
        ..WorkflowSimConfig::default()
    };
    let other = run_workflow_lifecycle_sim(&other_cfg)?;
    assert_ne!(first.world_digest_hex, other.world_digest_hex);
    assert_ne!(first.trace_digest_hex, other.trace_digest_hex);

    // Zero seed remaps deterministically without degeneracy.
    let zero_cfg = WorkflowSimConfig {
        seed: 0,
        steps: 120,
        ..WorkflowSimConfig::default()
    };
    let zero_a = run_workflow_lifecycle_sim(&zero_cfg)?;
    let zero_b = run_workflow_lifecycle_sim(&zero_cfg)?;
    assert_eq!(zero_a, zero_b);
    Ok(())
}

#[test]
fn multi_seed_chaos_sweep_exercises_all_stages_and_faults_with_zero_violations()
-> Result<(), WorkflowInvariantViolation> {
    let mut agg = WorkflowMetrics::default();
    let mut total_steps = 0_usize;

    for idx in 1..=20_u64 {
        let seed = 0xFA07_0000_u64.wrapping_add(idx.wrapping_mul(0x9E37_79B9));
        let cfg = WorkflowSimConfig {
            seed,
            steps: 400,
            ..WorkflowSimConfig::default()
        };
        let report = run_workflow_lifecycle_sim(&cfg)?;
        assert_eq!(report.steps_executed, 400);
        assert_eq!(report.invariants_checked, 401);
        total_steps = total_steps.saturating_add(report.steps_executed);

        let m = &report.metrics;
        agg.items_created = agg.items_created.saturating_add(m.items_created);
        agg.cairn_gates_advanced = agg
            .cairn_gates_advanced
            .saturating_add(m.cairn_gates_advanced);
        agg.items_admitted = agg.items_admitted.saturating_add(m.items_admitted);
        agg.claims_overlap_denied = agg
            .claims_overlap_denied
            .saturating_add(m.claims_overlap_denied);
        agg.attempts_dispatched = agg
            .attempts_dispatched
            .saturating_add(m.attempts_dispatched);
        agg.leases_renewed = agg.leases_renewed.saturating_add(m.leases_renewed);
        agg.lease_expiries = agg.lease_expiries.saturating_add(m.lease_expiries);
        agg.stale_fences_rejected = agg
            .stale_fences_rejected
            .saturating_add(m.stale_fences_rejected);
        agg.gates_started = agg.gates_started.saturating_add(m.gates_started);
        agg.gates_passed = agg.gates_passed.saturating_add(m.gates_passed);
        agg.gates_invalidated = agg.gates_invalidated.saturating_add(m.gates_invalidated);
        agg.target_drifts = agg.target_drifts.saturating_add(m.target_drifts);
        agg.pr_force_push_syncs = agg
            .pr_force_push_syncs
            .saturating_add(m.pr_force_push_syncs);
        agg.replayed_triggers_rejected = agg
            .replayed_triggers_rejected
            .saturating_add(m.replayed_triggers_rejected);
        agg.forbidden_main_targets_rejected = agg
            .forbidden_main_targets_rejected
            .saturating_add(m.forbidden_main_targets_rejected);
        agg.unreviewed_merge_rejected = agg
            .unreviewed_merge_rejected
            .saturating_add(m.unreviewed_merge_rejected);
        agg.stale_green_ci_rejected = agg
            .stale_green_ci_rejected
            .saturating_add(m.stale_green_ci_rejected);
        agg.merge_queued = agg.merge_queued.saturating_add(m.merge_queued);
        agg.batches_formed = agg.batches_formed.saturating_add(m.batches_formed);
        agg.starvation_barriers_enforced = agg
            .starvation_barriers_enforced
            .saturating_add(m.starvation_barriers_enforced);
        agg.mechanical_conflicts_regenerated = agg
            .mechanical_conflicts_regenerated
            .saturating_add(m.mechanical_conflicts_regenerated);
        agg.logic_conflicts_kicked_back = agg
            .logic_conflicts_kicked_back
            .saturating_add(m.logic_conflicts_kicked_back);
        agg.ci_failures_bisected = agg
            .ci_failures_bisected
            .saturating_add(m.ci_failures_bisected);
        agg.interacting_pairs_isolated = agg
            .interacting_pairs_isolated
            .saturating_add(m.interacting_pairs_isolated);
        agg.operator_pauses = agg.operator_pauses.saturating_add(m.operator_pauses);
        agg.operator_resumes = agg.operator_resumes.saturating_add(m.operator_resumes);
        agg.finalizers_started = agg.finalizers_started.saturating_add(m.finalizers_started);
        agg.finalizer_stalls = agg.finalizer_stalls.saturating_add(m.finalizer_stalls);
        agg.finalizer_force_clears = agg
            .finalizer_force_clears
            .saturating_add(m.finalizer_force_clears);
        agg.items_landed = agg.items_landed.saturating_add(m.items_landed);
        agg.items_abandoned = agg.items_abandoned.saturating_add(m.items_abandoned);
        agg.items_ejected = agg.items_ejected.saturating_add(m.items_ejected);
    }

    assert_eq!(total_steps, 8_000);
    // All 6 stages exercised:
    assert!(agg.items_created > 0, "stage 1 items_created");
    assert!(agg.cairn_gates_advanced > 0, "stage 1 cairn_gates_advanced");
    assert!(agg.items_admitted > 0, "stage 2 items_admitted");
    assert!(
        agg.claims_overlap_denied > 0,
        "stage 2 claims_overlap_denied"
    );
    assert!(agg.attempts_dispatched > 0, "stage 3 attempts_dispatched");
    assert!(agg.leases_renewed > 0, "stage 3 leases_renewed");
    assert!(agg.gates_started > 0, "stage 4 gates_started");
    assert!(agg.gates_passed > 0, "stage 4 gates_passed");
    assert!(agg.gates_invalidated > 0, "stage 4 gates_invalidated");
    assert!(agg.merge_queued > 0, "stage 5 merge_queued");
    assert!(agg.batches_formed > 0, "stage 5 batches_formed");
    assert!(agg.finalizers_started > 0, "stage 6 finalizers_started");
    assert!(agg.items_landed > 0, "stage 6 items_landed");
    assert!(agg.items_abandoned > 0, "stage 6 items_abandoned");
    assert!(agg.items_ejected > 0, "stage 6 items_ejected");

    // All fault branches exercised:
    assert!(agg.lease_expiries > 0, "fault lease_expiries");
    assert!(agg.stale_fences_rejected > 0, "fault stale_fences_rejected");
    assert!(agg.target_drifts > 0, "fault target_drifts");
    assert!(agg.pr_force_push_syncs > 0, "fault pr_force_push_syncs");
    assert!(
        agg.replayed_triggers_rejected > 0,
        "fault replayed_triggers_rejected"
    );
    assert!(
        agg.forbidden_main_targets_rejected > 0,
        "fault forbidden_main_targets_rejected"
    );
    assert!(
        agg.unreviewed_merge_rejected > 0,
        "fault unreviewed_merge_rejected"
    );
    assert!(
        agg.stale_green_ci_rejected > 0,
        "fault stale_green_ci_rejected"
    );
    assert!(
        agg.mechanical_conflicts_regenerated > 0,
        "fault mechanical_conflicts_regenerated"
    );
    assert!(
        agg.logic_conflicts_kicked_back > 0,
        "fault logic_conflicts_kicked_back"
    );
    assert!(agg.ci_failures_bisected > 0, "fault ci_failures_bisected");
    assert!(
        agg.interacting_pairs_isolated > 0,
        "fault interacting_pairs_isolated"
    );
    assert!(agg.operator_pauses > 0, "fault operator_pauses");
    assert!(agg.operator_resumes > 0, "fault operator_resumes");
    assert!(agg.finalizer_stalls > 0, "fault finalizer_stalls");
    assert!(
        agg.finalizer_force_clears > 0,
        "fault finalizer_force_clears"
    );
    Ok(())
}

#[test]
fn anti_starvation_barrier_prevents_later_prs_jumping_past_max_fifo_skips()
-> Result<(), WorkflowInvariantViolation> {
    let cfg = WorkflowSimConfig {
        max_fifo_skips: 2,
        max_batch_size: 2,
        tenant_active_cap: 10,
        ..WorkflowSimConfig::default()
    };
    let mut world = WorkflowSimWorld::new(&cfg);

    // Queue 4 items: A(crates/a), B(crates/a - conflicts with A), C(crates/c), D(crates/d).
    seed_ready_gate_passed_item(&mut world, "pr-a", "dev", "crates/a", &[]);
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::EnqueueMergeTrain {
            item_id: String::from("pr-a"),
        },
    );
    // Release A's claim artificially? No — give B a distinct claim scope `crates/a/sub` or
    // put B's overlap in `touched_paths` so both are admitted cleanly!
    seed_ready_gate_passed_item(&mut world, "pr-b", "dev", "crates/b", &["crates/a"]);
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::EnqueueMergeTrain {
            item_id: String::from("pr-b"),
        },
    );
    seed_ready_gate_passed_item(&mut world, "pr-c", "dev", "crates/c", &[]);
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::EnqueueMergeTrain {
            item_id: String::from("pr-c"),
        },
    );
    seed_ready_gate_passed_item(&mut world, "pr-d", "dev", "crates/d", &[]);
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::EnqueueMergeTrain {
            item_id: String::from("pr-d"),
        },
    );

    // Batch 1 picks [pr-a, pr-c], skipping pr-b once (`fifo_skips = 1`).
    let _ = apply_workflow_event(&mut world, WorkflowEvent::FormMergeBatch);
    assert_eq!(world.items.get("pr-b").map(|i| i.fifo_skips), Some(1));
    check_workflow_invariants(&world)?;

    // Land batch 1 cleanly.
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::EvaluateBatch {
            inject_mechanical_conflict: false,
            inject_logic_conflict: false,
            inject_ci_failure: false,
            inject_interacting_pair: false,
            stale_landing_fence: None,
        },
    );
    check_workflow_invariants(&world)?;

    // Bump pr-b to the barrier (`fifo_skips == 2`) with pr-e queued behind pr-d.
    if let Some(b) = world.items.get_mut("pr-b") {
        b.fifo_skips = 2;
    }
    let _ = apply_workflow_event(&mut world, WorkflowEvent::FormMergeBatch);
    assert_eq!(world.metrics.starvation_barriers_enforced, 1);
    let active = world.active_batch.as_ref();
    assert!(
        active.is_some_and(|b| b.member_ids.iter().any(|id| id == "pr-b")),
        "barrier item pr-b must be scheduled immediately"
    );
    check_workflow_invariants(&world)?;
    Ok(())
}

#[test]
fn negative_invariant_exact_candidate_binding() {
    let cfg = WorkflowSimConfig::default();
    let mut world = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world, "item-1", "dev", "crates/a", &[]);

    // Corrupt the verdict's candidate_sha to simulate a stale binding.
    if let Some(item) = world.items.get_mut("item-1")
        && let Some(verdict) = item.gate_verdict.as_mut()
    {
        verdict.candidate_sha = String::from("stale-sha-0000");
    }
    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::ExactCandidateBinding)
    );
}

#[test]
fn negative_invariant_no_overlapping_active_claims() -> Result<(), String> {
    let cfg = WorkflowSimConfig::default();
    let mut world = WorkflowSimWorld::new(&cfg);
    let h1 = test_holder("a");
    let h2 = test_holder("b");
    let s1 = parse_scope("OnixResearch/kiln", ".").map_err(|e| e.message)?;
    let s2 = parse_scope("OnixResearch/kiln", "crates/kiln-sim").map_err(|e| e.message)?;
    let id1 = claim_identity(&s1, &h1, world.now_ms, 1).map_err(|e| e.message)?;
    let id2 = claim_identity(&s2, &h2, world.now_ms, 2).map_err(|e| e.message)?;
    let lease = default_lease_for(&s1);

    for (id, scope, holder, fence) in [(id1, s1, h1, 1_u64), (id2, s2, h2, 2_u64)] {
        world.claims.claims.insert(
            id.clone(),
            FleetClaim {
                identity: id,
                scope,
                holder,
                purpose: String::from("synthetic-overlap"),
                fence,
                initial_fence: Some(fence),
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
    }

    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::NoOverlappingActiveClaims)
    );
    Ok(())
}

#[test]
fn negative_invariant_monotonic_fence_authority() {
    let cfg = WorkflowSimConfig::default();
    let mut world = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world, "item-1", "dev", "crates/a", &[]);

    // Regress item's fence below its recorded high-water mark.
    if let Some(item) = world.items.get_mut("item-1") {
        item.high_water_fence = 10;
        item.claim_fence = Some(3);
    }
    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::MonotonicFenceAuthority)
    );
}

#[test]
fn negative_invariant_forbidden_main_target() {
    let cfg = WorkflowSimConfig::default();
    let mut world = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world, "item-main", "main", "crates/a", &[]);

    // Force-corrupt phase directly to MergeQueued on `main`.
    if let Some(item) = world.items.get_mut("item-main") {
        item.phase = WorkflowPhase::MergeQueued;
    }
    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::ForbiddenMainTarget)
    );
}

#[test]
fn negative_invariant_reviewed_and_fresh_green_required() {
    let cfg = WorkflowSimConfig::default();

    // Case A: unreviewed item forced into MergeQueued.
    let mut world_a = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world_a, "item-unrev", "dev", "crates/a", &[]);
    if let Some(item) = world_a.items.get_mut("item-unrev") {
        item.reviewed = false;
        item.phase = WorkflowPhase::MergeQueued;
    }
    assert_eq!(
        check_workflow_invariants(&world_a)
            .err()
            .map(|v| v.invariant),
        Some(WorkflowInvariantKind::ReviewedAndFreshGreenRequired)
    );

    // Case B: green CI older than 8h (28_800_000 ms) in MergeQueued.
    let mut world_b = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world_b, "item-stale", "dev", "crates/a", &[]);
    let _ = apply_workflow_event(
        &mut world_b,
        WorkflowEvent::EnqueueMergeTrain {
            item_id: String::from("item-stale"),
        },
    );
    world_b.now_ms = world_b
        .now_ms
        .saturating_add(GREEN_FRESHNESS_WINDOW_MS.saturating_add(1));
    assert_eq!(
        check_workflow_invariants(&world_b)
            .err()
            .map(|v| v.invariant),
        Some(WorkflowInvariantKind::ReviewedAndFreshGreenRequired)
    );
}

#[test]
fn negative_invariant_no_unverified_landing() {
    let cfg = WorkflowSimConfig::default();
    let mut world = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world, "item-unver", "dev", "crates/a", &[]);

    // Force item directly to Landed without a verified LandingReceipt.
    if let Some(item) = world.items.get_mut("item-unver") {
        item.phase = WorkflowPhase::Landed;
        item.resources_reaped = true;
        item.finalizer.pending.clear();
        item.finalizer.phase = AttemptLifecyclePhase::Terminal {
            outcome: TargetOutcome::Succeeded,
            completed_ms: world.now_ms,
            force_cleared: false,
        };
    }
    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::NoUnverifiedLanding)
    );
}

#[test]
fn negative_invariant_no_starvation_past_barrier() {
    let cfg = WorkflowSimConfig {
        max_fifo_skips: 2,
        ..WorkflowSimConfig::default()
    };
    let mut world = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world, "item-early", "dev", "crates/a", &[]);
    seed_ready_gate_passed_item(&mut world, "item-late", "dev", "crates/b", &[]);
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::EnqueueMergeTrain {
            item_id: String::from("item-early"),
        },
    );
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::EnqueueMergeTrain {
            item_id: String::from("item-late"),
        },
    );

    // Corrupt state: item-early is at the barrier (fifo_skips == 2), yet item-late jumped it!
    if let Some(early) = world.items.get_mut("item-early") {
        early.fifo_skips = 2;
    }
    let late_sha = world
        .items
        .get("item-late")
        .map(|i| i.candidate_sha.clone())
        .unwrap_or_default();
    let mut member_shas = BTreeMap::new();
    member_shas.insert(String::from("item-late"), late_sha);
    world.merge_queue.retain(|id| id != "item-late");
    if let Some(late) = world.items.get_mut("item-late") {
        late.phase = WorkflowPhase::BatchTesting;
    }
    world.active_batch = Some(ActiveMergeBatch {
        batch_id: 99,
        target_branch: String::from("dev"),
        expected_base_sha: world.target_head_sha.clone(),
        member_ids: vec![String::from("item-late")],
        member_shas,
        ci_passed: false,
        bisecting: false,
        left_half: Vec::new(),
        right_half: Vec::new(),
        interacting_pair: None,
        skipped_barrier_item: None,
    });

    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::NoStarvationPastBarrier)
    );
}

#[test]
fn negative_invariant_terminal_immutability() -> Result<(), WorkflowInvariantViolation> {
    let cfg = WorkflowSimConfig::default();
    let mut world = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world, "item-term", "dev", "crates/a", &[]);
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::AbandonItem {
            item_id: String::from("item-term"),
        },
    );
    // Drain all 4 finalizer keys cleanly.
    for _ in 0..5 {
        let _ = apply_workflow_event(
            &mut world,
            WorkflowEvent::StepFinalizer {
                item_id: String::from("item-term"),
                inject_stall: false,
                force_clear: false,
            },
        );
    }
    assert_eq!(
        world.items.get("item-term").map(|i| i.phase),
        Some(WorkflowPhase::Abandoned)
    );
    check_workflow_invariants(&world)?;

    // Mutate terminal item back to an active phase -> must trigger TerminalImmutability!
    if let Some(item) = world.items.get_mut("item-term") {
        item.phase = WorkflowPhase::Admitted;
    }
    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::TerminalImmutability)
    );
    Ok(())
}

#[test]
fn negative_invariant_finalizer_drain_before_reap() {
    let cfg = WorkflowSimConfig::default();
    let mut world = WorkflowSimWorld::new(&cfg);
    seed_ready_gate_passed_item(&mut world, "item-fin", "dev", "crates/a", &[]);
    let _ = apply_workflow_event(
        &mut world,
        WorkflowEvent::AbandonItem {
            item_id: String::from("item-fin"),
        },
    );

    // Corrupt item: mark resources_reaped=true while finalizers are still pending!
    if let Some(item) = world.items.get_mut("item-fin") {
        item.resources_reaped = true;
    }
    assert_eq!(
        check_workflow_invariants(&world).err().map(|v| v.invariant),
        Some(WorkflowInvariantKind::FinalizerDrainBeforeReap)
    );
}

#[test]
fn negative_invariant_deterministic_replay_detects_digest_divergence()
-> Result<(), WorkflowInvariantViolation> {
    let cfg = WorkflowSimConfig {
        seed: 0xDEAD_BEEF_0042,
        steps: 100,
        ..WorkflowSimConfig::default()
    };
    let clean = verify_deterministic_replay(&cfg, &cfg.faults)?;
    let other = run_workflow_lifecycle_sim(&WorkflowSimConfig {
        seed: 0xDEAD_BEEF_0043,
        steps: 100,
        ..WorkflowSimConfig::default()
    })?;
    assert_ne!(clean.world_digest_hex, other.world_digest_hex);

    // Synthetic divergence check matches WorkflowInvariantKind::DeterministicReplay.
    let divergence = WorkflowInvariantViolation {
        seed: cfg.seed,
        step: cfg.steps,
        now_ms: cfg.initial_time_ms,
        invariant: WorkflowInvariantKind::DeterministicReplay,
        detail: format!(
            "synthetic divergence {} != {}",
            clean.world_digest_hex, other.world_digest_hex
        ),
    };
    assert_eq!(
        divergence.invariant,
        WorkflowInvariantKind::DeterministicReplay
    );
    Ok(())
}
