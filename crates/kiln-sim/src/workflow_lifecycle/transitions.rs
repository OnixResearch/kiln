//! Pure transition reducer and item/claim/dispatch/gate/drift event handlers.

use std::collections::BTreeSet;

use kiln_fleet_core::claims::{
    ClaimCommand, ClaimContext, ClaimOutcome, FleetAgent, MIN_CLAIM_LEASE_MS,
    decide as decide_claim, max_lease_for,
};
use kiln_fleet_core::finalizers::{
    FinalizerCommand, FinalizerKey, FinalizerState, step_finalizers,
};
use kiln_fleet_core::scope::parse_scope;

use super::batch::{
    handle_complete_mechanical_regen, handle_evaluate_batch, handle_form_merge_batch,
    handle_rebase_from_kickback, handle_step_bisection,
};
use super::finalizers::{
    begin_finalizing, handle_abandon_item, handle_set_operator_pause, handle_step_finalizer,
    handle_sweep_leases_and_freshness,
};
use super::model::{
    ALLOWED_MERGE_TARGET_BRANCH, CairnGateStage, DEFAULT_PIPELINE_REV, EjectionReason,
    ExecutionBackend, GREEN_FRESHNESS_WINDOW_MS, GateVerdict, PlannedTerminalOutcome,
    SIM_COORDINATOR, WorkflowAction, WorkflowEvent, WorkflowItem, WorkflowPhase, WorkflowSimWorld,
    WorkflowTraceEntry, compute_candidate_set_id, compute_candidate_sha, is_forbidden_merge_target,
};

/// Pure transition reducer applying one [`WorkflowEvent`] to `world` and returning
/// the requested shell [`WorkflowAction`]s.
pub fn apply_workflow_event(
    world: &mut WorkflowSimWorld,
    event: WorkflowEvent,
) -> Vec<WorkflowAction> {
    let actions = match event.clone() {
        WorkflowEvent::CreateItem {
            item_id,
            tenant,
            target_branch,
            scope_path,
            touched_paths,
            holder,
        } => handle_create_item(
            world,
            item_id,
            tenant,
            target_branch,
            scope_path,
            touched_paths,
            holder,
        ),
        WorkflowEvent::AdvanceCairnGate { item_id } => handle_advance_cairn_gate(world, &item_id),
        WorkflowEvent::AdmitAndClaim { item_id, lease_ms } => {
            handle_admit_and_claim(world, &item_id, lease_ms)
        }
        WorkflowEvent::DispatchAttempt { item_id, backend } => {
            handle_dispatch_attempt(world, &item_id, backend)
        }
        WorkflowEvent::RenewLease {
            item_id,
            fence,
            lease_ms,
        } => handle_renew_lease(world, &item_id, fence, lease_ms),
        WorkflowEvent::CompleteAttempt {
            item_id,
            trigger_id,
        } => handle_complete_attempt(world, &item_id, &trigger_id),
        WorkflowEvent::CompleteGate { item_id, passed } => {
            handle_complete_gate(world, &item_id, passed)
        }
        WorkflowEvent::ApproveReview { item_id } => handle_approve_review(world, &item_id),
        WorkflowEvent::DependencyFailed { item_id } => handle_dependency_failed(world, &item_id),
        WorkflowEvent::TargetBranchMoved { new_head_sha } => {
            handle_target_branch_moved(world, new_head_sha)
        }
        WorkflowEvent::PrForcePushSync {
            item_id,
            trigger_id,
        } => handle_pr_force_push_sync(world, &item_id, &trigger_id),
        WorkflowEvent::EnqueueMergeTrain { item_id } => handle_enqueue_merge_train(world, &item_id),
        WorkflowEvent::FormMergeBatch => handle_form_merge_batch(world),
        WorkflowEvent::EvaluateBatch {
            inject_mechanical_conflict,
            inject_logic_conflict,
            inject_ci_failure,
            inject_interacting_pair,
            stale_landing_fence,
        } => handle_evaluate_batch(
            world,
            inject_mechanical_conflict,
            inject_logic_conflict,
            inject_ci_failure,
            inject_interacting_pair,
            stale_landing_fence,
        ),
        WorkflowEvent::CompleteMechanicalRegen { item_id } => {
            handle_complete_mechanical_regen(world, &item_id)
        }
        WorkflowEvent::StepBisection => handle_step_bisection(world),
        WorkflowEvent::RebaseFromKickback {
            item_id,
            trigger_id,
        } => handle_rebase_from_kickback(world, &item_id, &trigger_id),
        WorkflowEvent::AbandonItem { item_id } => handle_abandon_item(world, &item_id),
        WorkflowEvent::StepFinalizer {
            item_id,
            inject_stall,
            force_clear,
        } => handle_step_finalizer(world, &item_id, inject_stall, force_clear),
        WorkflowEvent::SetOperatorPause { paused } => handle_set_operator_pause(world, paused),
        WorkflowEvent::SweepLeasesAndFreshness => handle_sweep_leases_and_freshness(world),
    };

    world.trace.push(WorkflowTraceEntry {
        step: world.steps_executed,
        now_ms: world.now_ms,
        event,
        actions: actions.clone(),
    });
    actions
}

fn handle_create_item(
    world: &mut WorkflowSimWorld,
    item_id: String,
    tenant: String,
    target_branch: String,
    scope_path: String,
    touched_paths: BTreeSet<String>,
    holder: FleetAgent,
) -> Vec<WorkflowAction> {
    if world.items.contains_key(&item_id) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id),
            code: String::from("duplicate_item_id"),
        }];
    }
    let target_base_sha = world.target_head_sha.clone();
    let candidate_sha = compute_candidate_sha(&world.repo, &item_id, 1, &target_base_sha, "intake");
    let candidate_set_id = compute_candidate_set_id(
        &world.repo,
        &target_branch,
        &candidate_sha,
        &target_base_sha,
        DEFAULT_PIPELINE_REV,
    );
    let item = WorkflowItem {
        item_id: item_id.clone(),
        tenant,
        repo: world.repo.clone(),
        target_branch,
        scope_path,
        touched_paths,
        phase: WorkflowPhase::IntakePlanned {
            cairn_stage: CairnGateStage::Proposal,
        },
        revision_seq: 1,
        candidate_sha,
        target_base_sha,
        candidate_set_id,
        holder,
        claim_id: None,
        claim_fence: None,
        high_water_fence: 0,
        lease_expires_ms: None,
        active_attempt_id: None,
        backend: None,
        gate_verdict: None,
        reviewed: false,
        reviewed_sha: None,
        enqueued_seq: None,
        fifo_skips: 0,
        regen_count: 0,
        logic_conflict_count: 0,
        landing_receipt: None,
        finalizer: FinalizerState::new(),
        resources_reaped: false,
        terminal_at_ms: None,
    };
    world.items.insert(item_id.clone(), item);
    world.metrics.items_created = world.metrics.items_created.saturating_add(1);
    vec![WorkflowAction::ValidateCairnPackage {
        item_id,
        stage: CairnGateStage::Proposal,
    }]
}

fn handle_advance_cairn_gate(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    let Some(item) = world.items.get_mut(item_id) else {
        return Vec::new();
    };
    let WorkflowPhase::IntakePlanned { cairn_stage } = item.phase else {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("not_in_intake_planned"),
        }];
    };
    let Some(next_stage) = cairn_stage.next() else {
        return Vec::new();
    };
    item.phase = WorkflowPhase::IntakePlanned {
        cairn_stage: next_stage,
    };
    world.metrics.cairn_gates_advanced = world.metrics.cairn_gates_advanced.saturating_add(1);
    vec![WorkflowAction::ValidateCairnPackage {
        item_id: item_id.to_owned(),
        stage: next_stage,
    }]
}

fn handle_admit_and_claim(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    lease_ms: u64,
) -> Vec<WorkflowAction> {
    if world.operator_paused {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("operator_paused"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(
        snapshot.phase,
        WorkflowPhase::IntakePlanned {
            cairn_stage: CairnGateStage::ImplementationReady
        }
    ) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("cairn_not_implementation_ready"),
        }];
    }

    // Fair admission check: enforce per-tenant active cap.
    let active_for_tenant = world
        .items
        .values()
        .filter(|other| {
            other.tenant == snapshot.tenant
                && !other.phase.is_terminal()
                && !matches!(other.phase, WorkflowPhase::IntakePlanned { .. })
        })
        .count();
    if active_for_tenant >= world.tenant_active_cap {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("tenant_fair_admission_capped"),
        }];
    }

    let Ok(scope) = parse_scope(&snapshot.repo, &snapshot.scope_path) else {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("invalid_claim_scope"),
        }];
    };
    let bounded_lease = lease_ms.max(MIN_CLAIM_LEASE_MS).min(max_lease_for(&scope));

    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    let cmd = ClaimCommand::Acquire {
        scope,
        holder: snapshot.holder.clone(),
        purpose: format!("workflow-{item_id}"),
        lease_ms: bounded_lease,
        attempt: None,
    };
    match decide_claim(&world.claims, cmd, &ctx) {
        Ok((next_registry, ClaimOutcome::Granted(claim), _))
        | Ok((next_registry, ClaimOutcome::Existing(claim), _)) => {
            world.claims = next_registry;
            world.high_water_claim_fence = world.high_water_claim_fence.max(claim.fence);
            if let Some(item) = world.items.get_mut(item_id) {
                item.phase = WorkflowPhase::Admitted;
                item.claim_id = Some(claim.identity.clone());
                item.claim_fence = Some(claim.fence);
                item.high_water_fence = item.high_water_fence.max(claim.fence);
                item.lease_expires_ms = Some(claim.expires_ms);
                item.target_base_sha = world.target_head_sha.clone();
                item.candidate_set_id = compute_candidate_set_id(
                    &item.repo,
                    &item.target_branch,
                    &item.candidate_sha,
                    &item.target_base_sha,
                    DEFAULT_PIPELINE_REV,
                );
            }
            world.metrics.items_admitted = world.metrics.items_admitted.saturating_add(1);
            vec![WorkflowAction::AcquireFleetClaim {
                item_id: item_id.to_owned(),
                scope_path: snapshot.scope_path,
                fence: claim.fence,
            }]
        }
        Ok((_, ClaimOutcome::Conflict(_), _)) | Err(_) => {
            world.metrics.claims_overlap_denied =
                world.metrics.claims_overlap_denied.saturating_add(1);
            vec![WorkflowAction::RejectAction {
                item_id: Some(item_id.to_owned()),
                code: String::from("claim_scope_conflict"),
            }]
        }
        Ok((next_registry, _, _)) => {
            world.claims = next_registry;
            Vec::new()
        }
    }
}

fn handle_dispatch_attempt(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    backend: ExecutionBackend,
) -> Vec<WorkflowAction> {
    if world.operator_paused {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("operator_paused"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::Admitted) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("not_admitted"),
        }];
    }
    let claim_is_live = snapshot
        .claim_id
        .as_ref()
        .and_then(|id| world.claims.claims.get(id))
        .is_some_and(|c| c.is_live(world.now_ms));
    if !claim_is_live {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("claim_not_live"),
        }];
    }

    let attempt_seq = world.next_attempt_seq;
    world.next_attempt_seq = world.next_attempt_seq.saturating_add(1);
    let attempt_id = format!("attempt-{attempt_seq:04}");

    let mut finalizer = FinalizerState::new();
    for key in [
        FinalizerKey::ClaimReleased,
        FinalizerKey::WorktreePruned,
        backend.runtime_finalizer_key(),
        FinalizerKey::ArtifactFlushed,
    ] {
        if let Ok((next_fin, _)) = step_finalizers(&finalizer, FinalizerCommand::Attach { key }) {
            finalizer = next_fin;
        }
    }

    if let Some(item) = world.items.get_mut(item_id) {
        item.phase = WorkflowPhase::Dispatched { backend };
        item.backend = Some(backend);
        item.active_attempt_id = Some(attempt_id.clone());
        item.finalizer = finalizer;
        item.target_base_sha = world.target_head_sha.clone();
        item.candidate_set_id = compute_candidate_set_id(
            &item.repo,
            &item.target_branch,
            &item.candidate_sha,
            &item.target_base_sha,
            DEFAULT_PIPELINE_REV,
        );
    }
    world.metrics.attempts_dispatched = world.metrics.attempts_dispatched.saturating_add(1);
    vec![WorkflowAction::LaunchBackendAttempt {
        item_id: item_id.to_owned(),
        attempt_id,
        backend,
    }]
}

fn handle_renew_lease(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    fence: u64,
    lease_ms: u64,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if snapshot.phase.is_terminal() {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("terminal_item_immutable"),
        }];
    }
    let Some(claim_id) = snapshot.claim_id else {
        return Vec::new();
    };
    let bounded_lease = lease_ms.max(MIN_CLAIM_LEASE_MS);
    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    let cmd = ClaimCommand::Renew {
        identity: claim_id,
        fence,
        lease_ms: bounded_lease,
    };
    match decide_claim(&world.claims, cmd, &ctx) {
        Ok((next_registry, ClaimOutcome::Renewed(updated), _)) => {
            world.claims = next_registry;
            world.high_water_claim_fence = world.high_water_claim_fence.max(updated.fence);
            if let Some(item) = world.items.get_mut(item_id) {
                item.claim_fence = Some(updated.fence);
                item.high_water_fence = item.high_water_fence.max(updated.fence);
                item.lease_expires_ms = Some(updated.expires_ms);
            }
            world.metrics.leases_renewed = world.metrics.leases_renewed.saturating_add(1);
            Vec::new()
        }
        Ok((_, _, _)) | Err(_) => {
            world.metrics.stale_fences_rejected =
                world.metrics.stale_fences_rejected.saturating_add(1);
            vec![WorkflowAction::RejectAction {
                item_id: Some(item_id.to_owned()),
                code: String::from("stale_or_expired_fence"),
            }]
        }
    }
}

pub(super) fn reject_if_replayed_trigger(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    trigger_id: &str,
) -> Option<Vec<WorkflowAction>> {
    if !world.seen_triggers.contains(trigger_id) {
        return None;
    }
    world.metrics.replayed_triggers_rejected =
        world.metrics.replayed_triggers_rejected.saturating_add(1);
    Some(vec![WorkflowAction::RejectAction {
        item_id: Some(item_id.to_owned()),
        code: String::from("replayed_trigger_ignored"),
    }])
}

pub(super) fn rebind_item_and_start_gate(
    world: &mut WorkflowSimWorld,
    snapshot: &WorkflowItem,
    item_id: &str,
    trigger_id: &str,
    drifted: bool,
) -> Vec<WorkflowAction> {
    let next_rev = snapshot.revision_seq.saturating_add(1);
    let current_head = world.target_head_sha.clone();
    let new_sha =
        compute_candidate_sha(&snapshot.repo, item_id, next_rev, &current_head, trigger_id);
    let new_set_id = compute_candidate_set_id(
        &snapshot.repo,
        &snapshot.target_branch,
        &new_sha,
        &current_head,
        DEFAULT_PIPELINE_REV,
    );

    if let Some(item) = world.items.get_mut(item_id) {
        item.revision_seq = next_rev;
        item.candidate_sha = new_sha.clone();
        item.target_base_sha = current_head.clone();
        item.candidate_set_id = new_set_id.clone();
        item.gate_verdict = None;
        item.reviewed = false;
        item.reviewed_sha = None;
        item.phase = if drifted {
            WorkflowPhase::GateInvalidated
        } else {
            WorkflowPhase::GateRunning
        };
    }

    if drifted {
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("target_drifted_during_attempt"),
        }];
    }

    world.metrics.gates_started = world.metrics.gates_started.saturating_add(1);
    vec![WorkflowAction::StartExactRevisionGate {
        item_id: item_id.to_owned(),
        candidate_set_id: new_set_id,
        candidate_sha: new_sha,
        target_base_sha: current_head,
    }]
}

fn handle_complete_attempt(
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
    if !matches!(snapshot.phase, WorkflowPhase::Dispatched { .. }) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("not_dispatched"),
        }];
    }

    world.seen_triggers.insert(trigger_id.to_owned());
    // If the target head moved while executing, invalidate immediately and bind fresh base.
    let drifted = snapshot.target_base_sha != world.target_head_sha;
    rebind_item_and_start_gate(world, &snapshot, item_id, trigger_id, drifted)
}

fn handle_complete_gate(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    passed: bool,
) -> Vec<WorkflowAction> {
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::GateRunning) {
        return Vec::new();
    }
    if snapshot.target_base_sha != world.target_head_sha {
        if let Some(item) = world.items.get_mut(item_id) {
            item.phase = WorkflowPhase::GateInvalidated;
            item.gate_verdict = None;
        }
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("gate_stale_base"),
        }];
    }

    let verdict = GateVerdict {
        candidate_set_id: snapshot.candidate_set_id.clone(),
        candidate_sha: snapshot.candidate_sha.clone(),
        target_base_sha: snapshot.target_base_sha.clone(),
        passed,
        verified_at_ms: world.now_ms,
    };

    if let Some(item) = world.items.get_mut(item_id) {
        if passed {
            item.gate_verdict = Some(verdict);
            item.phase = WorkflowPhase::GatePassed;
            world.metrics.gates_passed = world.metrics.gates_passed.saturating_add(1);
        } else {
            item.gate_verdict = Some(verdict);
            item.phase = WorkflowPhase::GateInvalidated;
            world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        }
    }
    Vec::new()
}

fn handle_approve_review(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    let Some(item) = world.items.get_mut(item_id) else {
        return Vec::new();
    };
    if item.phase.is_terminal() {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("terminal_item_immutable"),
        }];
    }
    if matches!(
        item.phase,
        WorkflowPhase::GateRunning | WorkflowPhase::GatePassed
    ) {
        item.reviewed = true;
        item.reviewed_sha = Some(item.candidate_sha.clone());
    }
    Vec::new()
}

fn handle_dependency_failed(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    let Some(item) = world.items.get_mut(item_id) else {
        return Vec::new();
    };
    if matches!(
        item.phase,
        WorkflowPhase::GateRunning | WorkflowPhase::GatePassed
    ) {
        item.phase = WorkflowPhase::GateInvalidated;
        item.gate_verdict = None;
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
    }
    Vec::new()
}

fn handle_target_branch_moved(
    world: &mut WorkflowSimWorld,
    new_head_sha: String,
) -> Vec<WorkflowAction> {
    if new_head_sha == world.target_head_sha {
        return Vec::new();
    }
    let old_head = world.target_head_sha.clone();
    world.head_history.push((old_head, new_head_sha.clone()));
    world.target_head_sha = new_head_sha;
    world.metrics.target_drifts = world.metrics.target_drifts.saturating_add(1);

    let mut actions = Vec::new();
    invalidate_for_target_drift(world, &mut actions);
    actions
}

pub(super) fn invalidate_for_target_drift(
    world: &mut WorkflowSimWorld,
    actions: &mut Vec<WorkflowAction>,
) {
    let current_head = world.target_head_sha.clone();

    // Abort any speculative batch bound to the old base SHA.
    if let Some(batch) = world.active_batch.take()
        && batch.expected_base_sha != current_head
    {
        for member_id in batch.member_ids {
            if let Some(item) = world.items.get_mut(&member_id)
                && !item.phase.is_terminal()
                && !matches!(item.phase, WorkflowPhase::Finalizing { .. })
            {
                let fresh = item.gate_verdict.as_ref().is_some_and(|v| {
                    v.passed
                        && v.candidate_sha == item.candidate_sha
                        && world.now_ms.saturating_sub(v.verified_at_ms)
                            <= GREEN_FRESHNESS_WINDOW_MS
                });
                if fresh
                    && item.reviewed
                    && item.reviewed_sha.as_deref() == Some(item.candidate_sha.as_str())
                    && !is_forbidden_merge_target(&item.target_branch)
                {
                    item.phase = WorkflowPhase::MergeQueued;
                    if !world.merge_queue.iter().any(|id| id == &member_id) {
                        world.merge_queue.push(member_id);
                    }
                } else {
                    item.phase = WorkflowPhase::GateInvalidated;
                    item.gate_verdict = None;
                    world.metrics.gates_invalidated =
                        world.metrics.gates_invalidated.saturating_add(1);
                }
            }
        }
    }

    let item_ids: Vec<String> = world.items.keys().cloned().collect();
    for item_id in item_ids {
        let Some(item) = world.items.get_mut(&item_id) else {
            continue;
        };
        if item.target_base_sha == current_head {
            continue;
        }
        match item.phase {
            WorkflowPhase::Dispatched { .. } => {
                if let Some(attempt_id) = item.active_attempt_id.take() {
                    actions.push(WorkflowAction::CancelBackendAttempt {
                        item_id: item_id.clone(),
                        attempt_id,
                        reason: String::from("target_branch_moved"),
                    });
                }
                item.phase = WorkflowPhase::GateInvalidated;
                item.gate_verdict = None;
                world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
            }
            WorkflowPhase::GateRunning | WorkflowPhase::GatePassed => {
                item.phase = WorkflowPhase::GateInvalidated;
                item.gate_verdict = None;
                world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
            }
            _ => {}
        }
    }
}

fn handle_pr_force_push_sync(
    world: &mut WorkflowSimWorld,
    item_id: &str,
    trigger_id: &str,
) -> Vec<WorkflowAction> {
    if world.seen_triggers.contains(trigger_id) {
        world.metrics.replayed_triggers_rejected =
            world.metrics.replayed_triggers_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("replayed_trigger_ignored"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if snapshot.phase.is_terminal() || matches!(snapshot.phase, WorkflowPhase::Finalizing { .. }) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("terminal_or_finalizing_immutable"),
        }];
    }
    if matches!(
        snapshot.phase,
        WorkflowPhase::IntakePlanned { .. } | WorkflowPhase::Admitted
    ) {
        return Vec::new();
    }

    world.seen_triggers.insert(trigger_id.to_owned());
    world.metrics.pr_force_push_syncs = world.metrics.pr_force_push_syncs.saturating_add(1);

    // Remove from merge queue or abort active batch if this PR changed underneath it.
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
                if !world.merge_queue.iter().any(|id| id == &other_id) {
                    world.merge_queue.push(other_id);
                }
            }
        }
    }

    let next_rev = snapshot.revision_seq.saturating_add(1);
    let current_head = world.target_head_sha.clone();
    let new_sha =
        compute_candidate_sha(&snapshot.repo, item_id, next_rev, &current_head, trigger_id);
    let new_set_id = compute_candidate_set_id(
        &snapshot.repo,
        &snapshot.target_branch,
        &new_sha,
        &current_head,
        DEFAULT_PIPELINE_REV,
    );

    if let Some(item) = world.items.get_mut(item_id) {
        item.revision_seq = next_rev;
        item.candidate_sha = new_sha.clone();
        item.target_base_sha = current_head.clone();
        item.candidate_set_id = new_set_id.clone();
        item.gate_verdict = None;
        item.reviewed = false;
        item.reviewed_sha = None;
        item.enqueued_seq = None;
        item.fifo_skips = 0;
        item.phase = WorkflowPhase::GateRunning;
    }
    world.metrics.gates_started = world.metrics.gates_started.saturating_add(1);
    vec![WorkflowAction::StartExactRevisionGate {
        item_id: item_id.to_owned(),
        candidate_set_id: new_set_id,
        candidate_sha: new_sha,
        target_base_sha: current_head,
    }]
}

fn handle_enqueue_merge_train(world: &mut WorkflowSimWorld, item_id: &str) -> Vec<WorkflowAction> {
    if world.operator_paused {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("operator_paused"),
        }];
    }
    let Some(snapshot) = world.items.get(item_id).cloned() else {
        return Vec::new();
    };
    if !matches!(snapshot.phase, WorkflowPhase::GatePassed) {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("gate_not_passed"),
        }];
    }

    // Guard 1: `dev`-only target forbidding `main` / `master`.
    if is_forbidden_merge_target(&snapshot.target_branch)
        || snapshot.target_branch != ALLOWED_MERGE_TARGET_BRANCH
    {
        world.metrics.forbidden_main_targets_rejected = world
            .metrics
            .forbidden_main_targets_rejected
            .saturating_add(1);
        let mut actions = vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("forbidden_main_target"),
        }];
        begin_finalizing(
            world,
            item_id,
            PlannedTerminalOutcome::Ejected(EjectionReason::ForbiddenMainTarget),
            &mut actions,
        );
        return actions;
    }

    // Guard 2: exact-SHA review required.
    if !snapshot.reviewed
        || snapshot.reviewed_sha.as_deref() != Some(snapshot.candidate_sha.as_str())
    {
        world.metrics.unreviewed_merge_rejected =
            world.metrics.unreviewed_merge_rejected.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("review_required"),
        }];
    }

    // Guard 3: exact-revision passing CI within 8h freshness window.
    let Some(verdict) = &snapshot.gate_verdict else {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("missing_gate_verdict"),
        }];
    };
    if !verdict.passed
        || verdict.candidate_sha != snapshot.candidate_sha
        || verdict.target_base_sha != snapshot.target_base_sha
    {
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("candidate_binding_mismatch"),
        }];
    }
    if world.now_ms.saturating_sub(verdict.verified_at_ms) > GREEN_FRESHNESS_WINDOW_MS {
        world.metrics.stale_green_ci_rejected =
            world.metrics.stale_green_ci_rejected.saturating_add(1);
        if let Some(item) = world.items.get_mut(item_id) {
            item.phase = WorkflowPhase::GateInvalidated;
            item.gate_verdict = None;
        }
        world.metrics.gates_invalidated = world.metrics.gates_invalidated.saturating_add(1);
        return vec![WorkflowAction::RejectAction {
            item_id: Some(item_id.to_owned()),
            code: String::from("stale_green_ci"),
        }];
    }

    let seq = world.next_enqueue_seq;
    world.next_enqueue_seq = world.next_enqueue_seq.saturating_add(1);
    if let Some(item) = world.items.get_mut(item_id) {
        item.phase = WorkflowPhase::MergeQueued;
        item.enqueued_seq = Some(seq);
        item.fifo_skips = 0;
    }
    if !world.merge_queue.iter().any(|id| id == item_id) {
        world.merge_queue.push(item_id.to_owned());
    }
    world.metrics.merge_queued = world.metrics.merge_queued.saturating_add(1);
    Vec::new()
}
