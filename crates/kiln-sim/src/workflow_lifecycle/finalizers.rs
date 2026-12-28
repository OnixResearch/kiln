//! Stage 6 finalization, claim release, operator pause, and lease/freshness sweeps.

use std::collections::BTreeSet;

use kiln_fleet_core::claims::{ClaimCommand, ClaimContext, ClaimOutcome, decide as decide_claim};
use kiln_fleet_core::finalizers::{
    AttemptLifecyclePhase, FinalizerCommand, FinalizerKey, step_finalizers,
};
use kiln_types::ContentId;

use super::model::{
    CairnGateStage, GREEN_FRESHNESS_WINDOW_MS, PlannedTerminalOutcome, SIM_COORDINATOR,
    TerminalSnapshot, WorkflowAction, WorkflowAuditRecord, WorkflowItem, WorkflowPhase,
    WorkflowSimWorld,
};

pub(super) fn handle_abandon_item(
    world: &mut WorkflowSimWorld,
    item_id: &str,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if snapshot.phase.is_terminal() || matches!(snapshot.phase, WorkflowPhase::Finalizing { .. }) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("cannot_abandon_terminal_or_finalizing"),
        }];
    }
    world.merge_queue.retain(|id| id != item_id);
    if world
        .active_batch
        .as_ref()
        .is_some_and(|b| b.member_ids.iter().any(|id| id == item_id))
        && let Some(batch) = world.active_batch.take()
    {
        for other_id in batch.member_ids {
            if other_id != item_id
                && let Some(other) = world.items.get_mut(&other_id)
                && other.phase.is_in_merge_train()
            {
                other.phase = WorkflowPhase::MergeQueued;
                if !world.merge_queue.iter().any(|q| q == &other_id) {
                    world.merge_queue.push(other_id);
                }
            }
        }
    }
    let mut actions = Vec::new();
    begin_finalizing(
        world,
        item_id,
        PlannedTerminalOutcome::Abandoned,
        &mut actions,
    );
    actions
}

pub(super) fn begin_finalizing(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    target: PlannedTerminalOutcome,
    actions: &mut Vec<WorkflowAction>,
) {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return;
    };
    if snapshot.phase.is_terminal() || matches!(snapshot.phase, WorkflowPhase::Finalizing { .. }) {
        return;
    }

    let mut fin = snapshot.finalizer;
    if matches!(fin.phase, AttemptLifecyclePhase::Running) && fin.pending.is_empty() {
        for key in [
            FinalizerKey::ClaimReleased,
            FinalizerKey::WorktreePruned,
            FinalizerKey::ArtifactFlushed,
        ] {
            if let Ok((next_fin, _)) = step_finalizers(&fin, FinalizerCommand::Attach { key }) {
                fin = next_fin;
            }
        }
    }
    if matches!(fin.phase, AttemptLifecyclePhase::Running)
        && let Ok((next_fin, _)) = step_finalizers(
            &fin,
            FinalizerCommand::RequestFinish {
                target: target.to_finalizer_target(),
                now_ms: world.now_ms,
            },
        )
    {
        fin = next_fin;
    }

    if let Some(item) = world.items.get_mut(item_id) {
        item.phase = WorkflowPhase::Finalizing { target };
        item.finalizer = fin;
    }
    world.metrics.finalizers_started = world.metrics.finalizers_started.saturating_add(1);
    actions.push(WorkflowAction::EmitAuditEvent {
        item_id: item_id.to_owned(),
        summary: format!("begin_finalizing:{target:?}"),
    });
}

pub(super) fn handle_step_finalizer(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    inject_stall: bool,
    force_clear: bool,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    let WorkflowPhase::Finalizing { target } = snapshot.phase else {
        return Vec::new();
    };

    let mut actions = Vec::new();
    let mut fin = snapshot.finalizer.clone();
    let is_stuck = matches!(fin.phase, AttemptLifecyclePhase::FinalizerStuck { .. });
    if matches!(
        fin.phase,
        AttemptLifecyclePhase::Terminating { .. } | AttemptLifecyclePhase::FinalizerStuck { .. }
    ) && let Some(key) = fin.pending.iter().next().copied()
    {
        if inject_stall && !force_clear && !is_stuck {
            if let Ok((next_fin, _)) = step_finalizers(
                &fin,
                FinalizerCommand::FailAttempt {
                    key,
                    error: String::from("simulated finalizer stall"),
                    now_ms: world.now_ms,
                },
            ) {
                fin = next_fin;
                world.metrics.finalizer_stalls = world.metrics.finalizer_stalls.saturating_add(1);
            }
        } else if force_clear || is_stuck {
            if key == FinalizerKey::ClaimReleased {
                release_item_claim_if_open(world, &snapshot);
            }
            if let Ok((next_fin, _)) = step_finalizers(
                &fin,
                FinalizerCommand::OperatorForceClear {
                    key,
                    operator: String::from("sim-operator"),
                    reason: String::from("bounded stall override"),
                    now_ms: world.now_ms,
                },
            ) {
                fin = next_fin;
                world.metrics.finalizer_force_clears =
                    world.metrics.finalizer_force_clears.saturating_add(1);
                actions.push(WorkflowAction::DrainFinalizerKey {
                    item_id: item_id.to_owned(),
                    key,
                    force_cleared: true,
                });
            }
        } else {
            if key == FinalizerKey::ClaimReleased {
                release_item_claim_if_open(world, &snapshot);
            } else if key == FinalizerKey::ArtifactFlushed {
                let seq = world.next_audit_seq;
                world.next_audit_seq = world.next_audit_seq.saturating_add(1);
                world.audit_log.push(WorkflowAuditRecord {
                    seq,
                    timestamp_ms: world.now_ms,
                    item_id: item_id.to_owned(),
                    summary: format!("finalized:{target:?}"),
                });
            }
            if let Ok((next_fin, _)) = step_finalizers(
                &fin,
                FinalizerCommand::Complete {
                    key,
                    now_ms: world.now_ms,
                },
            ) {
                fin = next_fin;
                actions.push(WorkflowAction::DrainFinalizerKey {
                    item_id: item_id.to_owned(),
                    key,
                    force_cleared: false,
                });
            }
        }
    }

    let drained = matches!(fin.phase, AttemptLifecyclePhase::Terminal { .. });
    if let Some(item) = world.items.get_mut(item_id) {
        item.finalizer = fin;
        if drained {
            let terminal_phase = target.into_terminal_phase();
            item.resources_reaped = true;
            item.phase = terminal_phase;
            item.terminal_at_ms = Some(world.now_ms);
            let snap = TerminalSnapshot {
                phase: terminal_phase,
                candidate_sha: item.candidate_sha.clone(),
                candidate_set_id: item.candidate_set_id.clone(),
                terminal_at_ms: world.now_ms,
            };
            world.terminal_snapshots.insert(item_id.to_owned(), snap);
            match target {
                PlannedTerminalOutcome::Landed => {
                    world.metrics.items_landed = world.metrics.items_landed.saturating_add(1);
                }
                PlannedTerminalOutcome::Abandoned => {
                    world.metrics.items_abandoned = world.metrics.items_abandoned.saturating_add(1);
                }
                PlannedTerminalOutcome::Ejected(_) => {
                    world.metrics.items_ejected = world.metrics.items_ejected.saturating_add(1);
                }
            }
            actions.push(WorkflowAction::ReapResources {
                item_id: item_id.to_owned(),
                terminal_phase,
            });
        }
    }
    actions
}

fn release_item_claim_if_open(world: &mut WorkflowSimWorld, item: &WorkflowItem) {
    let (Some(claim_id), Some(fence)) = (&item.claim_id, item.claim_fence) else {
        return;
    };
    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    if let Ok((next_registry, _, _)) = decide_claim(
        &world.claims,
        ClaimCommand::Release {
            identity: claim_id.clone(),
            fence,
            note: format!("finalizer-release-{}", item.item_id),
        },
        &ctx,
    ) {
        world.claims = next_registry;
    }
}

pub(super) fn handle_set_operator_pause(
    world: &mut WorkflowSimWorld,
    paused: bool,
) -> Vec<WorkflowAction> {
    if world.operator_paused == paused {
        return Vec::new();
    }
    world.operator_paused = paused;
    if paused {
        world.metrics.operator_pauses = world.metrics.operator_pauses.saturating_add(1);
    } else {
        world.metrics.operator_resumes = world.metrics.operator_resumes.saturating_add(1);
    }
    vec![WorkflowAction::EmitAuditEvent {
        item_id: String::from("control-plane"),
        summary: if paused {
            String::from("operator_paused")
        } else {
            String::from("operator_resumed")
        },
    }]
}

pub(super) fn handle_sweep_leases_and_freshness(
    world: &mut WorkflowSimWorld,
) -> Vec<WorkflowAction> {
    let mut actions = Vec::new();

    // 1. Sweep expired fleet claims.
    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    if let Ok((next_registry, ClaimOutcome::Swept(swept_ids), _)) =
        decide_claim(&world.claims, ClaimCommand::Sweep, &ctx)
    {
        world.claims = next_registry;
        if !swept_ids.is_empty() {
            let swept_set: BTreeSet<ContentId> = swept_ids.into_iter().collect();
            let item_ids: Vec<String> = world.items.keys().cloned().collect();
            for item_id in item_ids {
                if let Some(item) = world.items.get_mut(&item_id)
                    && let Some(cid) = &item.claim_id
                    && swept_set.contains(cid)
                    && matches!(
                        item.phase,
                        WorkflowPhase::Admitted | WorkflowPhase::Dispatched { .. }
                    )
                {
                    if let Some(attempt_id) = item.active_attempt_id.take() {
                        actions.push(WorkflowAction::CancelBackendAttempt {
                            item_id: item_id.clone(),
                            attempt_id,
                            reason: String::from("claim_lease_expired"),
                        });
                    }
                    item.claim_id = None;
                    item.claim_fence = None;
                    item.lease_expires_ms = None;
                    item.phase = WorkflowPhase::IntakePlanned {
                        cairn_stage: CairnGateStage::ImplementationReady,
                    };
                    world.metrics.lease_expiries = world.metrics.lease_expiries.saturating_add(1);
                }
            }
        }
    }

    // 2. Evict merge-train items whose 8h green CI window expired.
    evict_stale_merge_queue_items(world);
    if let Some(batch) = world.active_batch.clone() {
        let any_stale = batch.member_ids.iter().any(|id| {
            world.items.get(id).is_some_and(|item| {
                item.gate_verdict.as_ref().is_none_or(|v| {
                    !v.passed
                        || world.now_ms.saturating_sub(v.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS
                })
            })
        });
        if any_stale {
            let _ = world.active_batch.take();
            for id in batch.member_ids {
                if let Some(item) = world.items.get_mut(&id) {
                    let is_stale = item.gate_verdict.as_ref().is_none_or(|v| {
                        !v.passed
                            || world.now_ms.saturating_sub(v.verified_at_ms)
                                > GREEN_FRESHNESS_WINDOW_MS
                    });
                    if is_stale {
                        item.phase = WorkflowPhase::GateInvalidated;
                        item.gate_verdict = None;
                        world.metrics.stale_green_ci_rejected =
                            world.metrics.stale_green_ci_rejected.saturating_add(1);
                        world.metrics.gates_invalidated =
                            world.metrics.gates_invalidated.saturating_add(1);
                    } else if item.phase.is_in_merge_train() {
                        item.phase = WorkflowPhase::MergeQueued;
                        if !world.merge_queue.iter().any(|q| q == &id) {
                            world.merge_queue.push(id);
                        }
                    }
                }
            }
        }
    }

    actions
}

pub(super) fn evict_stale_merge_queue_items(world: &mut WorkflowSimWorld) {
    let mut keep = Vec::with_capacity(world.merge_queue.len());
    for id in world.merge_queue.drain(..) {
        let stale = world.items.get(&id).is_some_and(|item| {
            item.gate_verdict.as_ref().is_none_or(|v| {
                !v.passed
                    || world.now_ms.saturating_sub(v.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS
            })
        });
        if stale {
            if let Some(item) = world.items.get_mut(&id) {
                item.phase = WorkflowPhase::GateInvalidated;
                item.gate_verdict = None;
                item.enqueued_seq = None;
                item.fifo_skips = 0;
            }
            world.metrics.stale_green_ci_rejected =
                world.metrics.stale_green_ci_rejected.saturating_add(1);
            world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        } else {
            keep.push(id);
        }
    }
    world.merge_queue = keep;
}
