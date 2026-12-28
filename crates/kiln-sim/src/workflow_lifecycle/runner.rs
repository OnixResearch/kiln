//! Deterministic workflow lifecycle simulation harness, event generator, replay verification, and digests.

use std::collections::BTreeSet;

use kiln_fleet_core::claims::{FleetAgent, MIN_CLAIM_LEASE_MS, default_lease_for};
use kiln_fleet_core::scope::parse_scope;

use crate::rng::SimRng;
use crate::world::hash_json;

use super::finalizers::evict_stale_merge_queue_items;
use super::invariants::check_workflow_invariants;
use super::model::{
    ALLOWED_MERGE_TARGET_BRANCH, CairnGateStage, ExecutionBackend, GREEN_FRESHNESS_WINDOW_MS,
    MECHANICAL_REGEN_ALLOWLIST, WorkflowEvent, WorkflowFaultConfig, WorkflowInvariantKind,
    WorkflowInvariantViolation, WorkflowItem, WorkflowPhase, WorkflowSimConfig, WorkflowSimReport,
    WorkflowSimWorld, WorkflowTraceEntry, compute_head_sha, is_mechanical_regen_path,
};
use super::transitions::apply_workflow_event;

/// Run the deterministic workflow lifecycle chaos simulator using `config.faults`.
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] immediately if any post-step invariant fails.
pub fn run_workflow_lifecycle_sim(
    config: &WorkflowSimConfig,
) -> Result<WorkflowSimReport, WorkflowInvariantViolation> {
    run_workflow_lifecycle_sim_with_faults(config, &config.faults)
}

/// Run the deterministic workflow lifecycle chaos simulator with explicit fault toggles.
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] immediately if any post-step invariant fails.
pub fn run_workflow_lifecycle_sim_with_faults(
    config: &WorkflowSimConfig,
    faults: &WorkflowFaultConfig,
) -> Result<WorkflowSimReport, WorkflowInvariantViolation> {
    let mut world = WorkflowSimWorld::new(config);
    let mut rng = SimRng::new(config.seed);

    // Step 0 initial invariant verification.
    check_workflow_invariants(&world)?;
    world.invariants_checked = world.invariants_checked.saturating_add(1);

    for step in 1..=config.steps {
        world.steps_executed = step;
        advance_sim_clock(&mut world, config, faults, &mut rng);

        // Always sweep expired leases & stale 8h green CI before scheduling work.
        let _ = apply_workflow_event(&mut world, WorkflowEvent::SweepLeasesAndFreshness);

        let event = pick_next_event(&mut world, faults, &mut rng, step);
        let _ = apply_workflow_event(&mut world, event);

        // Post-step sweep ensures clock/transition edge cases remain clean before oracle.
        if world.active_batch.is_some() || !world.merge_queue.is_empty() {
            evict_stale_merge_queue_items(&mut world);
        }

        check_workflow_invariants(&world)?;
        world.invariants_checked = world.invariants_checked.saturating_add(1);
    }

    Ok(world.report())
}

/// Execute two independent runs with identical inputs and verify Invariant 10
/// (`DeterministicReplay`) via BLAKE3 world and trace digest equality.
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] if any runtime invariant or replay check fails.
pub fn verify_deterministic_replay(
    config: &WorkflowSimConfig,
    faults: &WorkflowFaultConfig,
) -> Result<WorkflowSimReport, WorkflowInvariantViolation> {
    let first = run_workflow_lifecycle_sim_with_faults(config, faults)?;
    let second = run_workflow_lifecycle_sim_with_faults(config, faults)?;
    if first != second
        || first.world_digest_hex != second.world_digest_hex
        || first.trace_digest_hex != second.trace_digest_hex
    {
        return Err(WorkflowInvariantViolation {
            seed: config.seed,
            step: config.steps,
            now_ms: config.initial_time_ms,
            invariant: WorkflowInvariantKind::DeterministicReplay,
            detail: format!(
                "replay digest mismatch: run1=({}, {}) vs run2=({}, {})",
                first.world_digest_hex,
                first.trace_digest_hex,
                second.world_digest_hex,
                second.trace_digest_hex
            ),
        });
    }
    Ok(first)
}

fn advance_sim_clock(
    world: &mut WorkflowSimWorld,
    config: &WorkflowSimConfig,
    faults: &WorkflowFaultConfig,
    rng: &mut SimRng,
) {
    if config.max_step_advance_ms == 0 {
        return;
    }
    // Periodically inject larger virtual clock jumps to trigger lease expiry and
    // 8h green CI freshness expiration deterministically.
    let delta = if faults.lease_expiry && rng.chance(1, 22) {
        // 2 hours: expires short leases while letting normal items stay under 8h.
        7_200_000
    } else if faults.lease_expiry && rng.chance(1, 55) {
        // 9 hours: exceeds 8h GREEN_FRESHNESS_WINDOW_MS to exercise stale-green rejection.
        GREEN_FRESHNESS_WINDOW_MS.saturating_add(60_000)
    } else {
        rng.next_range_u64(1_000, config.max_step_advance_ms)
    };
    world.now_ms = world.now_ms.saturating_add(delta);
}

fn pick_sim_agent(rng: &mut SimRng) -> FleetAgent {
    crate::fixture::pick_sim_agent(rng, "wf-sim")
}

fn pick_next_event(
    world: &mut WorkflowSimWorld,
    faults: &WorkflowFaultConfig,
    rng: &mut SimRng,
    step: usize,
) -> WorkflowEvent {
    // 1. Operator pause/resume fault branch.
    if faults.operator_pause_resume {
        if world.operator_paused && rng.chance(1, 2) {
            return WorkflowEvent::SetOperatorPause { paused: false };
        }
        if !world.operator_paused && step > 10 && rng.chance(1, 45) {
            return WorkflowEvent::SetOperatorPause { paused: true };
        }
    }

    // 2. Drain active finalizing items promptly so claims/resources reap and terminal states accumulate.
    let finalizing_ids: Vec<String> = world
        .items
        .values()
        .filter(|i| matches!(i.phase, WorkflowPhase::Finalizing { .. }))
        .map(|i| i.item_id.clone())
        .collect();
    if !finalizing_ids.is_empty() && rng.chance(2, 3) {
        let idx = rng.next_usize(finalizing_ids.len());
        if let Some(id) = finalizing_ids.get(idx).cloned() {
            let stall = faults.finalizer_stall_and_force_clear && rng.chance(1, 4);
            let force_clear = !stall && faults.finalizer_stall_and_force_clear && rng.chance(1, 5);
            return WorkflowEvent::StepFinalizer {
                item_id: id,
                inject_stall: stall,
                force_clear,
            };
        }
    }

    // 3. Complete any active mechanical regeneration or bisection step.
    let mech_ids: Vec<String> = world
        .items
        .values()
        .filter(|i| matches!(i.phase, WorkflowPhase::MechanicalRegen))
        .map(|i| i.item_id.clone())
        .collect();
    if let Some(id) = mech_ids.first().cloned() {
        return WorkflowEvent::CompleteMechanicalRegen { item_id: id };
    }
    if world.active_batch.as_ref().is_some_and(|b| b.bisecting) {
        return WorkflowEvent::StepBisection;
    }

    // 4. Evaluate an active batch if one is running.
    if let Some(batch) = &world.active_batch {
        let stale_landing_fence = if faults.stale_fence_injection && rng.chance(1, 6) {
            Some(world.last_landing_fence)
        } else {
            None
        };
        let has_mech_path = batch.member_ids.iter().any(|id| {
            world
                .items
                .get(id)
                .is_some_and(|i| i.touched_paths.iter().any(|p| is_mechanical_regen_path(p)))
        });
        let inject_mech = faults.mechanical_conflict && has_mech_path && rng.chance(1, 6);
        let inject_logic = !inject_mech && faults.logic_conflict && rng.chance(1, 7);
        let inject_pair = !inject_mech
            && !inject_logic
            && faults.ci_failure_and_interacting_pair
            && batch.member_ids.len() >= 2
            && rng.chance(1, 4);
        let inject_ci_fail = !inject_mech
            && !inject_logic
            && !inject_pair
            && faults.ci_failure_and_interacting_pair
            && rng.chance(1, 5);
        return WorkflowEvent::EvaluateBatch {
            inject_mechanical_conflict: inject_mech,
            inject_logic_conflict: inject_logic,
            inject_ci_failure: inject_ci_fail,
            inject_interacting_pair: inject_pair,
            stale_landing_fence,
        };
    }

    // 5. Form a merge batch once queue has enough items (prefer batches of 2-3 so
    //    conflict-aware grouping, FIFO skips, barriers, and bisection all trigger).
    if !world.operator_paused
        && (world.merge_queue.len() >= 3
            || (world.merge_queue.len() == 2 && rng.chance(1, 2))
            || (!world.merge_queue.is_empty() && rng.chance(1, 14)))
    {
        return WorkflowEvent::FormMergeBatch;
    }

    // 6. Occasional external target branch drift.
    if faults.target_drift && step > 5 && rng.chance(1, 28) {
        let next_head = compute_head_sha(&world.target_head_sha, &[&format!("ext-drift-{step}")]);
        return WorkflowEvent::TargetBranchMoved {
            new_head_sha: next_head,
        };
    }

    // 7. Create new items whenever active pool is small so pipeline stays saturated.
    let active_count = world
        .items
        .values()
        .filter(|i| !i.phase.is_terminal())
        .count();
    if active_count < 12 && (active_count < 5 || rng.chance(1, 3)) {
        return make_new_item_event(world, faults, rng);
    }

    // 8. Progress an existing non-terminal, non-queued item through its next stage or inject a fault.
    let non_terminal: Vec<WorkflowItem> = world
        .items
        .values()
        .filter(|i| {
            !i.phase.is_terminal()
                && !matches!(
                    i.phase,
                    WorkflowPhase::Finalizing { .. }
                        | WorkflowPhase::MergeQueued
                        | WorkflowPhase::BatchTesting
                        | WorkflowPhase::Bisecting
                        | WorkflowPhase::MechanicalRegen
                )
        })
        .cloned()
        .collect();
    if non_terminal.is_empty() {
        if !world.merge_queue.is_empty() && !world.operator_paused {
            return WorkflowEvent::FormMergeBatch;
        }
        return make_new_item_event(world, faults, rng);
    }

    let pick = rng.next_usize(non_terminal.len());
    let Some(item) = non_terminal.get(pick) else {
        return make_new_item_event(world, faults, rng);
    };

    // Occasional explicit abandonment (Stage 6 Abandoned branch).
    if rng.chance(1, 35) && !item.phase.is_in_merge_train() {
        return WorkflowEvent::AbandonItem {
            item_id: item.item_id.clone(),
        };
    }

    // Occasional PR force-push sync on active Stage 3/4/5 items.
    if faults.pr_force_push_sync
        && matches!(
            item.phase,
            WorkflowPhase::GateRunning | WorkflowPhase::GatePassed | WorkflowPhase::MergeQueued
        )
        && rng.chance(1, 14)
    {
        let trigger_id = if faults.replayed_duplicate_trigger
            && !world.seen_triggers.is_empty()
            && rng.chance(1, 3)
        {
            world
                .seen_triggers
                .iter()
                .next()
                .cloned()
                .unwrap_or_else(|| format!("push-{step}-{}", item.item_id))
        } else {
            format!("push-{step}-{}", item.item_id)
        };
        return WorkflowEvent::PrForcePushSync {
            item_id: item.item_id.clone(),
            trigger_id,
        };
    }

    match item.phase {
        WorkflowPhase::IntakePlanned { cairn_stage } => {
            if cairn_stage == CairnGateStage::ImplementationReady {
                let lease_ms = if faults.lease_expiry && rng.chance(1, 3) {
                    MIN_CLAIM_LEASE_MS
                } else {
                    parse_scope(&item.repo, &item.scope_path)
                        .map_or(MIN_CLAIM_LEASE_MS, |s| default_lease_for(&s))
                };
                WorkflowEvent::AdmitAndClaim {
                    item_id: item.item_id.clone(),
                    lease_ms,
                }
            } else {
                WorkflowEvent::AdvanceCairnGate {
                    item_id: item.item_id.clone(),
                }
            }
        }
        WorkflowPhase::Admitted => {
            let backend_idx = rng.next_usize(ExecutionBackend::ALL.len());
            let backend = ExecutionBackend::ALL
                .get(backend_idx)
                .copied()
                .unwrap_or(ExecutionBackend::Herdr);
            WorkflowEvent::DispatchAttempt {
                item_id: item.item_id.clone(),
                backend,
            }
        }
        WorkflowPhase::Dispatched { .. } => {
            if rng.chance(1, 3) {
                let valid_fence = item.claim_fence.unwrap_or(1);
                let fence = if faults.stale_fence_injection && rng.chance(1, 2) {
                    valid_fence.saturating_add(77)
                } else {
                    valid_fence
                };
                WorkflowEvent::RenewLease {
                    item_id: item.item_id.clone(),
                    fence,
                    lease_ms: 1_800_000,
                }
            } else {
                let trigger_id = if faults.replayed_duplicate_trigger
                    && !world.seen_triggers.is_empty()
                    && rng.chance(1, 5)
                {
                    world
                        .seen_triggers
                        .iter()
                        .next()
                        .cloned()
                        .unwrap_or_else(|| format!("attempt-done-{step}-{}", item.item_id))
                } else {
                    format!("attempt-done-{step}-{}", item.item_id)
                };
                WorkflowEvent::CompleteAttempt {
                    item_id: item.item_id.clone(),
                    trigger_id,
                }
            }
        }
        WorkflowPhase::GateRunning => {
            if rng.chance(1, 16) {
                WorkflowEvent::DependencyFailed {
                    item_id: item.item_id.clone(),
                }
            } else {
                let passed = rng.chance(9, 10);
                WorkflowEvent::CompleteGate {
                    item_id: item.item_id.clone(),
                    passed,
                }
            }
        }
        WorkflowPhase::GatePassed => {
            if !item.reviewed {
                // Occasionally attempt merge-queue enqueue BEFORE review to verify rejection!
                if rng.chance(1, 5) {
                    WorkflowEvent::EnqueueMergeTrain {
                        item_id: item.item_id.clone(),
                    }
                } else {
                    WorkflowEvent::ApproveReview {
                        item_id: item.item_id.clone(),
                    }
                }
            } else {
                WorkflowEvent::EnqueueMergeTrain {
                    item_id: item.item_id.clone(),
                }
            }
        }
        WorkflowPhase::GateInvalidated | WorkflowPhase::NeedsRebase => {
            WorkflowEvent::RebaseFromKickback {
                item_id: item.item_id.clone(),
                trigger_id: format!("rebase-{step}-{}", item.item_id),
            }
        }
        WorkflowPhase::MergeQueued => WorkflowEvent::FormMergeBatch,
        WorkflowPhase::BatchTesting
        | WorkflowPhase::Bisecting
        | WorkflowPhase::MechanicalRegen
        | WorkflowPhase::Finalizing { .. }
        | WorkflowPhase::Landed
        | WorkflowPhase::Abandoned
        | WorkflowPhase::Ejected { .. } => WorkflowEvent::SweepLeasesAndFreshness,
    }
}

fn make_new_item_event(
    world: &mut WorkflowSimWorld,
    faults: &WorkflowFaultConfig,
    rng: &mut SimRng,
) -> WorkflowEvent {
    let seq = world.next_item_seq;
    world.next_item_seq = world.next_item_seq.saturating_add(1);
    let item_id = format!("wf-{seq:04}");
    let tenants = ["alpha", "beta", "gamma"];
    let tenant = tenants
        .get(rng.next_usize(tenants.len()))
        .copied()
        .unwrap_or("alpha")
        .to_owned();

    // Scope pool balances claim overlap contention with disjoint paths for multi-PR batches.
    let scopes = [
        "crates/kiln-core",
        "crates/kiln-sim",
        "crates/kiln-fleet",
        "crates/kiln-ci-core",
        "crates/kiln-review-core",
        "docs/workflow-lifecycle.md",
    ];
    let scope_path = scopes
        .get(rng.next_usize(scopes.len()))
        .copied()
        .unwrap_or("crates/kiln-sim")
        .to_owned();

    let mut touched_paths = BTreeSet::new();
    touched_paths.insert(scope_path.clone());
    // Occasionally share a secondary path to drive conflict-aware pre-grouping & FIFO skips.
    if rng.chance(1, 3) {
        let shared = ["shared/schema.ncl", "shared/routes.rs"];
        if let Some(&p) = shared.get(rng.next_usize(shared.len())) {
            touched_paths.insert(p.to_owned());
        }
    }
    // Attach an allowlisted mechanical file on ~25% of items so mechanical regen fires.
    if rng.chance(1, 4) {
        let mech_idx = rng.next_usize(MECHANICAL_REGEN_ALLOWLIST.len());
        if let Some(&mech) = MECHANICAL_REGEN_ALLOWLIST.get(mech_idx) {
            touched_paths.insert(mech.to_owned());
        }
    }

    let target_branch = if faults.forbidden_main_target_attempt && rng.chance(1, 14) {
        if rng.chance(1, 2) {
            String::from("main")
        } else {
            String::from("master")
        }
    } else {
        String::from(ALLOWED_MERGE_TARGET_BRANCH)
    };

    WorkflowEvent::CreateItem {
        item_id,
        tenant,
        target_branch,
        scope_path,
        touched_paths,
        holder: pick_sim_agent(rng),
    }
}

/// Compute a deterministic 64-hex BLAKE3 digest over the full workflow world state.
#[must_use]
pub fn compute_workflow_world_digest_hex(world: &WorkflowSimWorld) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.sim.workflow_lifecycle.world.v1\0");
    hasher.update(&world.seed.to_le_bytes());
    hasher.update(&(world.steps_executed as u64).to_le_bytes());
    hasher.update(&world.now_ms.to_le_bytes());
    hasher.update(&world.invariants_checked.to_le_bytes());
    hasher.update(world.target_head_sha.as_bytes());
    hash_json(&mut hasher, &world.head_history);
    hash_json(&mut hasher, &world.claims);
    hash_json(&mut hasher, &world.items);
    hash_json(&mut hasher, &world.merge_queue);
    hash_json(&mut hasher, &world.active_batch);
    hash_json(&mut hasher, &world.landings);
    hash_json(&mut hasher, &world.terminal_snapshots);
    hash_json(&mut hasher, &world.audit_log);
    hash_json(&mut hasher, &world.metrics);
    hasher.finalize().to_hex().to_string()
}

/// Compute a deterministic 64-hex BLAKE3 digest over the full recorded event/action trace.
#[must_use]
pub fn compute_workflow_trace_digest_hex(trace: &[WorkflowTraceEntry]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.sim.workflow_lifecycle.trace.v1\0");
    hasher.update(&(trace.len() as u64).to_le_bytes());
    for entry in trace {
        hash_json(&mut hasher, entry);
    }
    hasher.finalize().to_hex().to_string()
}
