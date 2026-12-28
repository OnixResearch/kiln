//! Global safety and liveness invariant checks for [`WorkflowSimWorld`].

use kiln_fleet_core::claims::FleetClaim;
use kiln_fleet_core::finalizers::AttemptLifecyclePhase;
use kiln_fleet_core::scope::overlaps;

use super::model::{
    DEFAULT_PIPELINE_REV, GREEN_FRESHNESS_WINDOW_MS, PlannedTerminalOutcome, WorkflowInvariantKind,
    WorkflowInvariantViolation, WorkflowPhase, WorkflowSimWorld, compute_candidate_set_id,
    is_forbidden_merge_target,
};

fn violation(
    world: &WorkflowSimWorld,
    invariant: WorkflowInvariantKind,
    detail: String,
) -> WorkflowInvariantViolation {
    WorkflowInvariantViolation {
        seed: world.seed,
        step: world.steps_executed,
        now_ms: world.now_ms,
        invariant,
        detail,
    }
}

/// Verify all runtime safety & liveness invariants on `world`.
///
/// Invariants 1–9 are checked structurally on every step; Invariant 10
/// (`DeterministicReplay`) is verified by [`verify_deterministic_replay`].
///
/// # Errors
/// Returns [`WorkflowInvariantViolation`] on the first detected safety breach.
pub fn check_workflow_invariants(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    check_exact_candidate_binding(world)?;
    check_no_overlapping_active_claims(world)?;
    check_monotonic_fence_authority(world)?;
    check_forbidden_main_target(world)?;
    check_reviewed_and_fresh_green(world)?;
    check_no_unverified_landing(world)?;
    check_no_starvation_past_barrier(world)?;
    check_terminal_immutability(world)?;
    check_finalizer_drain_before_reap(world)?;
    Ok(())
}

fn check_exact_candidate_binding(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let expected_set_id = compute_candidate_set_id(
            &item.repo,
            &item.target_branch,
            &item.candidate_sha,
            &item.target_base_sha,
            DEFAULT_PIPELINE_REV,
        );
        if item.candidate_set_id != expected_set_id {
            return Err(violation(
                world,
                WorkflowInvariantKind::ExactCandidateBinding,
                format!(
                    "item '{}' candidate_set_id '{}' mismatches recomputed '{}'",
                    item.item_id, item.candidate_set_id, expected_set_id
                ),
            ));
        }

        if matches!(
            item.phase,
            WorkflowPhase::GatePassed
                | WorkflowPhase::MergeQueued
                | WorkflowPhase::BatchTesting
                | WorkflowPhase::Bisecting
                | WorkflowPhase::MechanicalRegen
                | WorkflowPhase::Finalizing {
                    target: PlannedTerminalOutcome::Landed
                }
                | WorkflowPhase::Landed
        ) {
            let Some(verdict) = &item.gate_verdict else {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "item '{}' in phase {:?} is missing a bound gate_verdict",
                        item.item_id, item.phase
                    ),
                ));
            };
            if !verdict.passed
                || verdict.candidate_sha != item.candidate_sha
                || verdict.target_base_sha != item.target_base_sha
                || verdict.candidate_set_id != item.candidate_set_id
            {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "item '{}' gate verdict ({}, {}, {}) mismatches active candidate ({}, {}, {})",
                        item.item_id,
                        verdict.candidate_set_id,
                        verdict.candidate_sha,
                        verdict.target_base_sha,
                        item.candidate_set_id,
                        item.candidate_sha,
                        item.target_base_sha
                    ),
                ));
            }
            if matches!(item.phase, WorkflowPhase::GatePassed)
                && verdict.target_base_sha != world.target_head_sha
            {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "item '{}' remained GatePassed on stale target_base_sha '{}' (head is '{}')",
                        item.item_id, verdict.target_base_sha, world.target_head_sha
                    ),
                ));
            }
        }

        if let Some(receipt) = &item.landing_receipt
            && (receipt.candidate_sha != item.candidate_sha
                || receipt.candidate_set_id != item.candidate_set_id)
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::ExactCandidateBinding,
                format!(
                    "item '{}' landing receipt ({}, {}) mismatches item ({}, {})",
                    item.item_id,
                    receipt.candidate_sha,
                    receipt.candidate_set_id,
                    item.candidate_sha,
                    item.candidate_set_id
                ),
            ));
        }
    }

    if let Some(batch) = &world.active_batch {
        if batch.expected_base_sha != world.target_head_sha {
            return Err(violation(
                world,
                WorkflowInvariantKind::ExactCandidateBinding,
                format!(
                    "active batch {} targets stale base '{}' (head is '{}')",
                    batch.batch_id, batch.expected_base_sha, world.target_head_sha
                ),
            ));
        }
        for member_id in &batch.member_ids {
            let Some(item) = world.items.get(member_id) else {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "active batch {} references missing item '{member_id}'",
                        batch.batch_id
                    ),
                ));
            };
            if batch.member_shas.get(member_id) != Some(&item.candidate_sha) {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::ExactCandidateBinding,
                    format!(
                        "active batch {} pinned sha {:?} for '{}' but item is at '{}'",
                        batch.batch_id,
                        batch.member_shas.get(member_id),
                        member_id,
                        item.candidate_sha
                    ),
                ));
            }
        }
    }

    Ok(())
}

fn check_no_overlapping_active_claims(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    let live: Vec<&FleetClaim> = world.claims.live(world.now_ms).collect();
    for (idx, left) in live.iter().enumerate() {
        for right in live.iter().skip(idx + 1) {
            if overlaps(&left.scope, &right.scope) {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::NoOverlappingActiveClaims,
                    format!(
                        "active claims '{}' (fence {}) and '{}' (fence {}) overlap: '{}' vs '{}'",
                        left.identity.as_str(),
                        left.fence,
                        right.identity.as_str(),
                        right.fence,
                        left.scope.text(),
                        right.scope.text()
                    ),
                ));
            }
        }
    }
    Ok(())
}

fn check_monotonic_fence_authority(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    if world.stale_fence_mutations_applied > 0 {
        return Err(violation(
            world,
            WorkflowInvariantKind::MonotonicFenceAuthority,
            format!(
                "stale fence mutation was applied {} time(s)",
                world.stale_fence_mutations_applied
            ),
        ));
    }

    let current_claim_fence = world
        .claims
        .claims
        .values()
        .map(|claim| claim.fence)
        .max()
        .unwrap_or(0);
    if current_claim_fence < world.high_water_claim_fence {
        return Err(violation(
            world,
            WorkflowInvariantKind::MonotonicFenceAuthority,
            format!(
                "claim registry max fence regressed from {} to {current_claim_fence}",
                world.high_water_claim_fence
            ),
        ));
    }

    for item in world.items.values() {
        if let Some(fence) = item.claim_fence {
            if fence < item.high_water_fence {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::MonotonicFenceAuthority,
                    format!(
                        "item '{}' fence regressed from {} to {fence}",
                        item.item_id, item.high_water_fence
                    ),
                ));
            }
            if let Some(claim_id) = &item.claim_id
                && let Some(claim) = world.claims.claims.get(claim_id)
                && claim.is_live(world.now_ms)
                && claim.fence != fence
            {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::MonotonicFenceAuthority,
                    format!(
                        "item '{}' holds stale fence {fence} while live claim '{}' is at fence {}",
                        item.item_id,
                        claim_id.as_str(),
                        claim.fence
                    ),
                ));
            }
        }
    }

    let mut prev_landing_fence = 0_u64;
    for receipt in &world.landings {
        if receipt.landing_fence == 0 || receipt.landing_fence < prev_landing_fence {
            return Err(violation(
                world,
                WorkflowInvariantKind::MonotonicFenceAuthority,
                format!(
                    "landing receipt for '{}' has non-monotonic landing_fence {} after {}",
                    receipt.item_id, receipt.landing_fence, prev_landing_fence
                ),
            ));
        }
        if receipt.claim_fence == 0 {
            return Err(violation(
                world,
                WorkflowInvariantKind::MonotonicFenceAuthority,
                format!(
                    "landing receipt for '{}' has zero claim_fence",
                    receipt.item_id
                ),
            ));
        }
        prev_landing_fence = receipt.landing_fence;
    }

    Ok(())
}

fn check_forbidden_main_target(world: &WorkflowSimWorld) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let entering_or_landed = item.phase.is_in_merge_train()
            || matches!(
                item.phase,
                WorkflowPhase::Finalizing {
                    target: PlannedTerminalOutcome::Landed
                } | WorkflowPhase::Landed
            );
        if entering_or_landed && is_forbidden_merge_target(&item.target_branch) {
            return Err(violation(
                world,
                WorkflowInvariantKind::ForbiddenMainTarget,
                format!(
                    "item '{}' entered forbidden merge-train target '{}' in phase {:?}",
                    item.item_id, item.target_branch, item.phase
                ),
            ));
        }
    }

    for queued_id in &world.merge_queue {
        if let Some(item) = world.items.get(queued_id)
            && is_forbidden_merge_target(&item.target_branch)
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::ForbiddenMainTarget,
                format!(
                    "queued item '{}' targets forbidden branch '{}'",
                    item.item_id, item.target_branch
                ),
            ));
        }
    }

    if let Some(batch) = &world.active_batch
        && is_forbidden_merge_target(&batch.target_branch)
    {
        return Err(violation(
            world,
            WorkflowInvariantKind::ForbiddenMainTarget,
            format!(
                "active batch {} targets forbidden branch '{}'",
                batch.batch_id, batch.target_branch
            ),
        ));
    }

    for receipt in &world.landings {
        if is_forbidden_merge_target(&receipt.target_branch) {
            return Err(violation(
                world,
                WorkflowInvariantKind::ForbiddenMainTarget,
                format!(
                    "landing receipt for '{}' targeted forbidden branch '{}'",
                    receipt.item_id, receipt.target_branch
                ),
            ));
        }
    }

    Ok(())
}

fn check_reviewed_and_fresh_green(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let requires_review_and_fresh_green = item.phase.is_in_merge_train()
            || matches!(
                item.phase,
                WorkflowPhase::Finalizing {
                    target: PlannedTerminalOutcome::Landed
                } | WorkflowPhase::Landed
            );
        if !requires_review_and_fresh_green {
            continue;
        }
        if !item.reviewed || item.reviewed_sha.as_deref() != Some(item.candidate_sha.as_str()) {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} lacks exact-SHA review (reviewed={}, reviewed_sha={:?}, candidate_sha='{}')",
                    item.item_id, item.phase, item.reviewed, item.reviewed_sha, item.candidate_sha
                ),
            ));
        }
        let Some(verdict) = &item.gate_verdict else {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} lacks passing CI verdict",
                    item.item_id, item.phase
                ),
            ));
        };
        if !verdict.passed {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} has failing CI verdict",
                    item.item_id, item.phase
                ),
            ));
        }
        let reference_ms = match item.phase {
            WorkflowPhase::Finalizing {
                target: PlannedTerminalOutcome::Landed,
            }
            | WorkflowPhase::Landed => item
                .landing_receipt
                .as_ref()
                .map_or(world.now_ms, |r| r.landed_at_ms),
            _ => world.now_ms,
        };
        let age_ms = reference_ms.saturating_sub(verdict.verified_at_ms);
        if age_ms > GREEN_FRESHNESS_WINDOW_MS {
            return Err(violation(
                world,
                WorkflowInvariantKind::ReviewedAndFreshGreenRequired,
                format!(
                    "item '{}' in phase {:?} has stale green CI ({age_ms}ms > {GREEN_FRESHNESS_WINDOW_MS}ms)",
                    item.item_id, item.phase
                ),
            ));
        }
    }
    Ok(())
}

fn check_no_unverified_landing(world: &WorkflowSimWorld) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let is_landing = matches!(
            item.phase,
            WorkflowPhase::Finalizing {
                target: PlannedTerminalOutcome::Landed
            } | WorkflowPhase::Landed
        );
        if !is_landing {
            continue;
        }
        let Some(receipt) = &item.landing_receipt else {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "item '{}' entered {:?} without a verified LandingReceipt",
                    item.item_id, item.phase
                ),
            ));
        };
        if !receipt.batch_ci_passed {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "item '{}' landed with batch_ci_passed=false (batch {})",
                    item.item_id, receipt.batch_id
                ),
            ));
        }
        let has_head_edge = world
            .head_history
            .iter()
            .any(|(base, head)| base == &receipt.base_sha && head == &receipt.new_head_sha);
        if !has_head_edge {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "item '{}' landing transition {} -> {} is absent from CAS head_history",
                    item.item_id, receipt.base_sha, receipt.new_head_sha
                ),
            ));
        }
    }

    for receipt in &world.landings {
        if !receipt.batch_ci_passed {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoUnverifiedLanding,
                format!(
                    "recorded landing for '{}' has batch_ci_passed=false",
                    receipt.item_id
                ),
            ));
        }
    }

    Ok(())
}

fn check_no_starvation_past_barrier(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for queued_id in &world.merge_queue {
        if let Some(item) = world.items.get(queued_id)
            && item.fifo_skips > world.max_fifo_skips
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoStarvationPastBarrier,
                format!(
                    "queued item '{}' exceeded max_fifo_skips ({} > {})",
                    item.item_id, item.fifo_skips, world.max_fifo_skips
                ),
            ));
        }
    }

    if let Some(batch) = &world.active_batch {
        if let Some(skipped) = &batch.skipped_barrier_item {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoStarvationPastBarrier,
                format!(
                    "active batch {} jumped ahead of barrier item '{skipped}'",
                    batch.batch_id
                ),
            ));
        }
        for queued_id in &world.merge_queue {
            let Some(queued) = world.items.get(queued_id) else {
                continue;
            };
            if queued.fifo_skips < world.max_fifo_skips {
                continue;
            }
            let Some(queued_seq) = queued.enqueued_seq else {
                continue;
            };
            for member_id in &batch.member_ids {
                if let Some(member) = world.items.get(member_id)
                    && let Some(member_seq) = member.enqueued_seq
                    && member_seq > queued_seq
                {
                    return Err(violation(
                        world,
                        WorkflowInvariantKind::NoStarvationPastBarrier,
                        format!(
                            "batch member '{}' (seq {member_seq}) jumped ahead of barrier item '{}' (seq {queued_seq}, skips={})",
                            member.item_id, queued.item_id, queued.fifo_skips
                        ),
                    ));
                }
            }
        }
    }

    for receipt in &world.landings {
        if let Some(skipped) = &receipt.skipped_barrier_item {
            return Err(violation(
                world,
                WorkflowInvariantKind::NoStarvationPastBarrier,
                format!(
                    "landing for '{}' (batch {}) jumped ahead of barrier item '{skipped}'",
                    receipt.item_id, receipt.batch_id
                ),
            ));
        }
    }

    Ok(())
}

fn check_terminal_immutability(world: &WorkflowSimWorld) -> Result<(), WorkflowInvariantViolation> {
    for (item_id, snap) in &world.terminal_snapshots {
        let Some(item) = world.items.get(item_id) else {
            return Err(violation(
                world,
                WorkflowInvariantKind::TerminalImmutability,
                format!("terminal item '{item_id}' disappeared from world state"),
            ));
        };
        if item.phase != snap.phase
            || item.candidate_sha != snap.candidate_sha
            || item.candidate_set_id != snap.candidate_set_id
            || item.terminal_at_ms != Some(snap.terminal_at_ms)
        {
            return Err(violation(
                world,
                WorkflowInvariantKind::TerminalImmutability,
                format!(
                    "terminal item '{item_id}' mutated from ({:?}, {}, {}) to ({:?}, {}, {})",
                    snap.phase,
                    snap.candidate_sha,
                    snap.candidate_set_id,
                    item.phase,
                    item.candidate_sha,
                    item.candidate_set_id
                ),
            ));
        }
    }
    Ok(())
}

fn check_finalizer_drain_before_reap(
    world: &WorkflowSimWorld,
) -> Result<(), WorkflowInvariantViolation> {
    for item in world.items.values() {
        let (is_fin_terminal, force_cleared) = match item.finalizer.phase {
            AttemptLifecyclePhase::Terminal { force_cleared, .. } => (true, force_cleared),
            AttemptLifecyclePhase::Running
            | AttemptLifecyclePhase::Terminating { .. }
            | AttemptLifecyclePhase::FinalizerStuck { .. } => (false, false),
        };

        if item.resources_reaped {
            if !is_fin_terminal {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "item '{}' marked resources_reaped=true while finalizer phase is {:?}",
                        item.item_id, item.finalizer.phase
                    ),
                ));
            }
            if !item.finalizer.pending.is_empty() && !force_cleared {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "item '{}' marked resources_reaped=true with pending finalizers {:?} and force_cleared=false",
                        item.item_id, item.finalizer.pending
                    ),
                ));
            }
        }

        if item.phase.is_terminal() {
            if !is_fin_terminal || !item.resources_reaped {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "terminal item '{}' has non-terminal finalizer ({:?}) or resources_reaped={}",
                        item.item_id, item.finalizer.phase, item.resources_reaped
                    ),
                ));
            }
            if !item.finalizer.pending.is_empty() && !force_cleared {
                return Err(violation(
                    world,
                    WorkflowInvariantKind::FinalizerDrainBeforeReap,
                    format!(
                        "terminal item '{}' has pending finalizers {:?} without operator force_clear",
                        item.item_id, item.finalizer.pending
                    ),
                ));
            }
        }
    }
    Ok(())
}
