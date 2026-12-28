//! Speculative merge-train batching, evaluation, mechanical regen, bisection, and kickback rebase.

use std::collections::{BTreeMap, BTreeSet};

use super::finalizers::{begin_finalizing, evict_stale_merge_queue_items};
use super::model::{
    ALLOWED_MERGE_TARGET_BRANCH, ActiveMergeBatch, DEFAULT_PIPELINE_REV, EjectionReason,
    GREEN_FRESHNESS_WINDOW_MS, GateVerdict, LandingReceipt, PlannedTerminalOutcome, WorkflowAction,
    WorkflowItem, WorkflowPhase, WorkflowSimWorld, compute_candidate_set_id, compute_candidate_sha,
    compute_head_sha, is_mechanical_regen_path,
};
use super::transitions::{
    invalidate_for_target_drift, rebind_item_and_start_gate, reject_if_replayed_trigger,
};

fn items_conflict(left: &WorkflowItem, right: &WorkflowItem) -> bool {
    left.touched_paths
        .iter()
        .any(|path| right.touched_paths.contains(path))
}

pub(super) fn handle_form_merge_batch(world: &mut WorkflowSimWorld) -> Vec<WorkflowAction> {
    if world.operator_paused || world.active_batch.is_some() || world.merge_queue.is_empty() {
        return Vec::new();
    }

    // Ensure every queued item is still valid and fresh before batching.
    evict_stale_merge_queue_items(world);
    if world.merge_queue.is_empty() {
        return Vec::new();
    }

    // Sort queue deterministically by FIFO `enqueued_seq`.
    world.merge_queue.sort_by_key(|id| {
        world
            .items
            .get(id)
            .and_then(|item| item.enqueued_seq)
            .unwrap_or(u64::MAX)
    });

    // Check anti-starvation barrier: earliest item with `fifo_skips >= max_fifo_skips`.
    let barrier_pos = world.merge_queue.iter().position(|id| {
        world
            .items
            .get(id)
            .is_some_and(|item| item.fifo_skips >= world.max_fifo_skips)
    });

    let mut selected_indices: Vec<usize> = Vec::new();
    let mut selected_items: Vec<WorkflowItem> = Vec::new();

    if let Some(b_idx) = barrier_pos {
        // Anti-starvation barrier active: schedule barrier item FIRST and never let
        // any later item (`idx > b_idx`) jump ahead of it.
        world.metrics.starvation_barriers_enforced =
            world.metrics.starvation_barriers_enforced.saturating_add(1);
        if let Some(barrier_id) = world.merge_queue.get(b_idx)
            && let Some(barrier_item) = world.items.get(barrier_id).cloned()
        {
            selected_indices.push(b_idx);
            selected_items.push(barrier_item);
        }
        for idx in 0..b_idx {
            if selected_items.len() >= world.max_batch_size {
                break;
            }
            if let Some(cand_id) = world.merge_queue.get(idx)
                && let Some(cand) = world.items.get(cand_id)
                && !selected_items.iter().any(|s| items_conflict(s, cand))
            {
                selected_indices.push(idx);
                selected_items.push(cand.clone());
            }
        }
        selected_indices.sort_unstable();
    } else {
        // No barrier active: conflict-aware pre-grouping from queue head.
        if let Some(head_id) = world.merge_queue.first()
            && let Some(head_item) = world.items.get(head_id).cloned()
        {
            selected_indices.push(0);
            selected_items.push(head_item);
        }
        for idx in 1..world.merge_queue.len() {
            if selected_items.len() >= world.max_batch_size {
                break;
            }
            if let Some(cand_id) = world.merge_queue.get(idx)
                && let Some(cand) = world.items.get(cand_id)
                && !selected_items.iter().any(|s| items_conflict(s, cand))
            {
                selected_indices.push(idx);
                selected_items.push(cand.clone());
            }
        }
    }

    if selected_indices.is_empty() {
        return Vec::new();
    }

    let max_selected_idx = selected_indices.iter().copied().max().unwrap_or(0);
    let selected_index_set: BTreeSet<usize> = selected_indices.iter().copied().collect();

    // Increment `fifo_skips` ONCE for every earlier unselected item jumped by this batch.
    for idx in 0..max_selected_idx {
        if !selected_index_set.contains(&idx)
            && let Some(skipped_id) = world.merge_queue.get(idx).cloned()
            && let Some(skipped_item) = world.items.get_mut(&skipped_id)
        {
            skipped_item.fifo_skips = skipped_item.fifo_skips.saturating_add(1);
        }
    }

    let mut member_ids = Vec::with_capacity(selected_indices.len());
    let mut member_shas = BTreeMap::new();
    for idx in &selected_indices {
        if let Some(id) = world.merge_queue.get(*idx).cloned()
            && let Some(item) = world.items.get_mut(&id)
        {
            item.phase = WorkflowPhase::BatchTesting;
            member_shas.insert(id.clone(), item.candidate_sha.clone());
            member_ids.push(id);
        }
    }

    let member_set: BTreeSet<String> = member_ids.iter().cloned().collect();
    world.merge_queue.retain(|id| !member_set.contains(id));

    let batch_id = world.next_batch_id;
    world.next_batch_id = world.next_batch_id.saturating_add(1);
    let expected_base_sha = world.target_head_sha.clone();

    world.active_batch = Some(ActiveMergeBatch {
        batch_id,
        target_branch: String::from(ALLOWED_MERGE_TARGET_BRANCH),
        expected_base_sha: expected_base_sha.clone(),
        member_ids: member_ids.clone(),
        member_shas,
        ci_passed: false,
        bisecting: false,
        left_half: Vec::new(),
        right_half: Vec::new(),
        interacting_pair: None,
        skipped_barrier_item: None,
    });
    world.metrics.batches_formed = world.metrics.batches_formed.saturating_add(1);

    vec![WorkflowAction::RunBatchSpeculativeCi {
        batch_id,
        expected_base_sha,
        member_ids,
    }]
}

pub(super) fn handle_evaluate_batch(
    world: &mut WorkflowSimWorld,
    inject_mechanical_conflict: bool,
    inject_logic_conflict: bool,
    inject_ci_failure: bool,
    inject_interacting_pair: bool,
    stale_landing_fence: Option<u64>,
) -> Vec<WorkflowAction> {
    let Some(batch) = world.active_batch.clone() else {
        return Vec::new();
    };
    if batch.bisecting {
        return Vec::new();
    }

    // Verify exact base SHA before evaluating or landing.
    if batch.expected_base_sha != world.target_head_sha {
        let mut actions = Vec::new();
        invalidate_for_target_drift(world, &mut actions);
        return actions;
    }

    // Ensure freshness of all batch members at evaluation time.
    for member_id in &batch.member_ids {
        let stale = world.items.get(member_id).is_some_and(|item| {
            item.gate_verdict.as_ref().is_none_or(|v| {
                !v.passed
                    || world.now_ms.saturating_sub(v.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS
            })
        });
        if stale {
            let _ = world.active_batch.take();
            for id in &batch.member_ids {
                if let Some(item) = world.items.get_mut(id) {
                    if id == member_id {
                        item.phase = WorkflowPhase::GateInvalidated;
                        item.gate_verdict = None;
                        world.metrics.stale_green_ci_rejected =
                            world.metrics.stale_green_ci_rejected.saturating_add(1);
                        world.metrics.gates_invalidated =
                            world.metrics.gates_invalidated.saturating_add(1);
                    } else if item.phase.is_in_merge_train() {
                        item.phase = WorkflowPhase::MergeQueued;
                        if !world.merge_queue.iter().any(|q| q == id) {
                            world.merge_queue.push(id.clone());
                        }
                    }
                }
            }
            return vec![WorkflowAction::RejectAction {
                item_id: Some(member_id.clone()),
                code: String::from("batch_member_stale_green"),
            }];
        }
    }

    // Branch 1: Allowlisted mechanical conflict -> MechanicalRegen.
    if inject_mechanical_conflict
        && let Some((mech_id, mech_path)) = batch.member_ids.iter().find_map(|id| {
            let item = world.items.get(id)?;
            let path = item
                .touched_paths
                .iter()
                .find(|p| is_mechanical_regen_path(p))?;
            Some((id.clone(), path.clone()))
        })
    {
        let _ = world.active_batch.take();
        for id in &batch.member_ids {
            if let Some(item) = world.items.get_mut(id) {
                if id == &mech_id {
                    item.phase = WorkflowPhase::MechanicalRegen;
                } else {
                    item.phase = WorkflowPhase::MergeQueued;
                    if !world.merge_queue.iter().any(|q| q == id) {
                        world.merge_queue.push(id.clone());
                    }
                }
            }
        }
        return vec![WorkflowAction::RunMechanicalRegen {
            item_id: mech_id,
            allowlisted_path: mech_path,
        }];
    }

    // Branch 2: Non-allowlisted logic conflict -> kickback `NeedsRebase`.
    if inject_logic_conflict && let Some(conflict_id) = batch.member_ids.last().cloned() {
        let _ = world.active_batch.take();
        world.metrics.logic_conflicts_kicked_back =
            world.metrics.logic_conflicts_kicked_back.saturating_add(1);
        for id in &batch.member_ids {
            if let Some(item) = world.items.get_mut(id) {
                if id == &conflict_id {
                    item.phase = WorkflowPhase::NeedsRebase;
                    item.logic_conflict_count = item.logic_conflict_count.saturating_add(1);
                    item.enqueued_seq = None;
                    item.fifo_skips = 0;
                    item.gate_verdict = None;
                } else {
                    item.phase = WorkflowPhase::MergeQueued;
                    if !world.merge_queue.iter().any(|q| q == id) {
                        world.merge_queue.push(id.clone());
                    }
                }
            }
        }
        return vec![WorkflowAction::RejectAction {
            item_id: Some(conflict_id),
            code: String::from("logic_conflict_needs_rebase"),
        }];
    }

    // Branch 3: Batch CI failure -> binary-split or interacting-pair bisection.
    if inject_ci_failure || inject_interacting_pair {
        if batch.member_ids.len() >= 2 {
            let mid = batch.member_ids.len() / 2;
            let left_half = batch.member_ids.iter().take(mid).cloned().collect();
            let right_half = batch.member_ids.iter().skip(mid).cloned().collect();
            let interacting_pair = if inject_interacting_pair {
                match (batch.member_ids.first(), batch.member_ids.last()) {
                    (Some(a), Some(b)) if a != b => Some((a.clone(), b.clone())),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(active) = world.active_batch.as_mut() {
                active.bisecting = true;
                active.left_half = left_half;
                active.right_half = right_half;
                active.interacting_pair = interacting_pair;
            }
            for id in &batch.member_ids {
                if let Some(item) = world.items.get_mut(id) {
                    item.phase = WorkflowPhase::Bisecting;
                }
            }
            return vec![WorkflowAction::RejectAction {
                item_id: None,
                code: String::from("batch_ci_failed_entering_bisection"),
            }];
        } else if let Some(single_id) = batch.member_ids.first().cloned() {
            let _ = world.active_batch.take();
            let mut actions = Vec::new();
            begin_finalizing(
                world,
                &single_id,
                PlannedTerminalOutcome::Ejected(EjectionReason::BatchCiFailure),
                &mut actions,
            );
            return actions;
        }
    }

    // Branch 4: Batch CI passed! Verify monotonic landing fence before CAS fast-forward.
    let proposed_fence =
        stale_landing_fence.unwrap_or_else(|| world.last_landing_fence.saturating_add(1).max(1));
    if proposed_fence <= world.last_landing_fence {
        world.metrics.stale_fences_rejected = world.metrics.stale_fences_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: None,
            code: String::from("stale_landing_fence_rejected"),
        }];
    }

    // CAS fast-forward landing on `dev`.
    let _ = world.active_batch.take();
    let base_sha = batch.expected_base_sha.clone();
    let sha_refs: Vec<&str> = batch
        .member_ids
        .iter()
        .filter_map(|id| batch.member_shas.get(id).map(String::as_str))
        .collect();
    let new_head_sha = compute_head_sha(&base_sha, &sha_refs);
    world
        .head_history
        .push((base_sha.clone(), new_head_sha.clone()));
    world.target_head_sha = new_head_sha.clone();
    world.last_landing_fence = proposed_fence;

    let mut actions = vec![WorkflowAction::ExecuteCasFastForward {
        batch_id: batch.batch_id,
        target_branch: batch.target_branch.clone(),
        expected_base_sha: base_sha.clone(),
        new_head_sha: new_head_sha.clone(),
        landing_fence: proposed_fence,
    }];

    for member_id in &batch.member_ids {
        let Some(snapshot) = world.items.get(member_id).cloned() else {
            continue;
        };
        let claim_fence = snapshot
            .claim_fence
            .unwrap_or(snapshot.high_water_fence)
            .max(1);
        let receipt = LandingReceipt {
            item_id: member_id.clone(),
            batch_id: batch.batch_id,
            target_branch: snapshot.target_branch.clone(),
            base_sha: base_sha.clone(),
            new_head_sha: new_head_sha.clone(),
            candidate_sha: snapshot.candidate_sha.clone(),
            candidate_set_id: snapshot.candidate_set_id.clone(),
            claim_fence,
            landing_fence: proposed_fence,
            batch_ci_passed: true,
            landed_at_ms: world.now_ms,
            skipped_barrier_item: batch.skipped_barrier_item.clone(),
        };
        if let Some(item) = world.items.get_mut(member_id) {
            item.landing_receipt = Some(receipt.clone());
        }
        world.landings.push(receipt);
        begin_finalizing(
            world,
            member_id,
            PlannedTerminalOutcome::Landed,
            &mut actions,
        );
    }

    // Moving `dev` head invalidates any other in-flight Stage 3/4 candidates on the old base.
    invalidate_for_target_drift(world, &mut actions);
    actions
}

pub(super) fn handle_complete_mechanical_regen(
    world: &mut WorkflowSimWorld,
    item_id: &str,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::MechanicalRegen) {
        return Vec::new();
    }

    let next_rev = snapshot.revision_seq.saturating_add(1);
    let current_head = world.target_head_sha.clone();
    let salt = format!("mechanical-regen-{next_rev}");
    let new_sha = compute_candidate_sha(&snapshot.repo, item_id, next_rev, &current_head, &salt);
    let new_set_id = compute_candidate_set_id(
        &snapshot.repo,
        &snapshot.target_branch,
        &new_sha,
        &current_head,
        DEFAULT_PIPELINE_REV,
    );
    let verdict = GateVerdict {
        candidate_set_id: new_set_id.clone(),
        candidate_sha: new_sha.clone(),
        target_base_sha: current_head.clone(),
        passed: true,
        verified_at_ms: world.now_ms,
    };

    if let Some(item) = world.items.get_mut(item_id) {
        item.revision_seq = next_rev;
        item.candidate_sha = new_sha;
        item.target_base_sha = current_head;
        item.candidate_set_id = new_set_id;
        item.gate_verdict = Some(verdict);
        // Allowlisted mechanical-only regen preserves prior review attestation for the new SHA.
        item.reviewed = true;
        item.reviewed_sha = Some(item.candidate_sha.clone());
        item.regen_count = item.regen_count.saturating_add(1);
        item.phase = WorkflowPhase::MergeQueued;
    }
    if !world.merge_queue.iter().any(|id| id == item_id) {
        world.merge_queue.push(item_id.to_owned());
    }
    world.metrics.mechanical_conflicts_regenerated = world
        .metrics
        .mechanical_conflicts_regenerated
        .saturating_add(1);
    Vec::new()
}

pub(super) fn handle_step_bisection(world: &mut WorkflowSimWorld) -> Vec<WorkflowAction> {
    let Some(batch) = world.active_batch.take() else {
        return Vec::new();
    };
    if !batch.bisecting {
        world.active_batch = Some(batch);
        return Vec::new();
    }

    let mut actions = Vec::new();
    if let Some((first_id, second_id)) = batch.interacting_pair {
        // Interacting pair: both pass individually, fail together.
        // Re-queue earlier member solo and eject/isolate the interacting partner.
        world.metrics.interacting_pairs_isolated =
            world.metrics.interacting_pairs_isolated.saturating_add(1);
        for id in &batch.member_ids {
            if id == &second_id {
                begin_finalizing(
                    world,
                    id,
                    PlannedTerminalOutcome::Ejected(EjectionReason::InteractingPairIsolated),
                    &mut actions,
                );
            } else if let Some(item) = world.items.get_mut(id) {
                item.phase = WorkflowPhase::MergeQueued;
                if !world.merge_queue.iter().any(|q| q == id) {
                    world.merge_queue.push(id.clone());
                }
            }
        }
        let _ = first_id;
        return actions;
    }

    // Binary split: narrow down to the culprit (last element of right half) and
    // re-queue all innocent siblings cleanly.
    world.metrics.ci_failures_bisected = world.metrics.ci_failures_bisected.saturating_add(1);
    let culprit = batch
        .right_half
        .last()
        .or_else(|| batch.member_ids.last())
        .cloned();
    for id in &batch.member_ids {
        if culprit.as_deref() == Some(id.as_str()) {
            begin_finalizing(
                world,
                id,
                PlannedTerminalOutcome::Ejected(EjectionReason::BatchCiFailure),
                &mut actions,
            );
        } else if let Some(item) = world.items.get_mut(id) {
            item.phase = WorkflowPhase::MergeQueued;
            if !world.merge_queue.iter().any(|q| q == id) {
                world.merge_queue.push(id.clone());
            }
        }
    }
    actions
}

pub(super) fn handle_rebase_from_kickback(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    trigger_id: &str,
) -> Vec<WorkflowAction> {
    if let Some(rejection) = reject_if_replayed_trigger(world, item_id, trigger_id) {
        return rejection;
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(
        snapshot.phase,
        WorkflowPhase::NeedsRebase | WorkflowPhase::GateInvalidated
    ) {
        return Vec::new();
    }
    world.seen_triggers.insert(trigger_id.to_owned());

    // After repeated logic conflicts, permanently eject via Stage 6 finalizers.
    if snapshot.logic_conflict_count >= 2 {
        let mut actions = Vec::new();
        begin_finalizing(
            world,
            item_id,
            PlannedTerminalOutcome::Ejected(EjectionReason::LogicConflictNeedsRebase),
            &mut actions,
        );
        return actions;
    }

    rebind_item_and_start_gate(world, &snapshot, item_id, trigger_id, false)
}
