//! ChaosControl-guided adversarial harness for three Kiln pure-core engines:
//!
//! 1. `kiln_fleet_core::guest_move::GuestMoveState` (live VM migration state machine):
//!    strict step ordering, authority gating before `Restore`/`RetireSource`,
//!    absorbing terminal outcomes (`Completed`/`RestoreFailedPaused`/`Aborted`),
//!    and outcome consistency under lost replies, failures, and reconciliation.
//! 2. `kiln_fleet_core::autoscaler::plan_compute_scale`:
//!    min/max worker bounds, `max_scale_step`, budget ceilings, idle-only scale-down,
//!    and clock-edge cooldown enforcement (`u64::MAX` / clock skew).
//! 3. `kiln_fleet_core::fairness::rank_work_fair_share`:
//!    exact conservation, capacity & quota bounds, GPU-zero isolation, and
//!    input-permutation determinism.

use std::collections::BTreeMap;

use chaoscontrol_sdk::prelude::*;
use kiln_fleet_core::autoscaler::{
    AutoscaleDecision, AutoscaleObservation, AutoscalePoolSpec, ComputeProviderKind,
    MAX_COOLDOWN_MS, MAX_HOURLY_BUDGET_CENTS, MAX_POOL_WORKERS, MAX_SCALE_STEP, MIN_COOLDOWN_MS,
    plan_compute_scale,
};
use kiln_fleet_core::fairness::{
    FairWorkCandidate, FairWorkDecision, FleetCapacity, TenantQuota, TenantUsage,
    rank_work_fair_share,
};
use kiln_fleet_core::guest_move::{
    DestinationAdmission, DestinationPlacementGrant, GuestCompatibilityProfile,
    GuestMoveOutcome, GuestMoveReconcileObservation, GuestMoveRequest, GuestMoveSource,
    GuestMoveState, GuestMoveStepKind, GuestMoveStepObservation, GuestMoveStepStatus,
    GuestRunState, GuestSourceKind, ReconnectConfirmation, plan_guest_move,
};
use kiln_fleet_core::types::ContentId;
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

fn cid(byte: u8) -> ContentId {
    let hex = format!("{byte:02x}").repeat(32);
    ContentId::from_blake3_hex(hex).unwrap_or_else(|_| {
        // Unreachable: 64 lowercase hex digits is always valid.
        ContentId::from_blake3_hex("0".repeat(64)).unwrap_or_else(|_| unreachable!())
    })
}

fn fresh_guest_move() -> Option<GuestMoveState> {
    let profile = GuestCompatibilityProfile {
        vmm_version: "ch-42.0".to_owned(),
        vmm_binary: cid(0x11),
        kernel: cid(0x12),
        initrd: cid(0x13),
        cpu_profile: cid(0x14),
        memory_backing: cid(0x15),
        devices: cid(0x16),
        vcpus: 4,
        memory_mib: 4096,
    };
    let source = GuestMoveSource {
        attempt: cid(0x21),
        session: cid(0x22),
        vm: cid(0x23),
        work: cid(0x24),
        work_revision: 7,
        fence: 101,
        placement_version: 3,
        source_host: "britton-desktop".to_owned(),
        kind: GuestSourceKind::Guest,
        state: GuestRunState::Running,
        unresolved_prior_move: false,
        profile: profile.clone(),
    };
    let request = GuestMoveRequest {
        attempt: cid(0x21),
        session: cid(0x22),
        fence: 101,
        placement_version: 3,
        destination: "aspen3".to_owned(),
    };
    let dest = DestinationAdmission {
        host: "aspen3".to_owned(),
        profile,
        disk_ready: true,
        has_free_capacity: true,
        draining: false,
    };
    let plan = plan_guest_move(&source, &request, &dest, &[]).ok()?;
    GuestMoveState::new(plan).ok()
}

fn is_terminal(outcome: GuestMoveOutcome) -> bool {
    matches!(
        outcome,
        GuestMoveOutcome::Completed
            | GuestMoveOutcome::RestoreFailedPaused
            | GuestMoveOutcome::Aborted
    )
}

fn verify_guest_move_invariants(
    state: &GuestMoveState,
    was_terminal: Option<GuestMoveOutcome>,
    step: usize,
    oracle: &mut AssertionOracle,
) {
    // Invariant 1: Terminal outcomes are strictly absorbing.
    if let Some(prev_term) = was_terminal {
        let stayed_terminal = state.outcome == prev_term;
        cc_assert_always!(
            stayed_terminal,
            "kiln.guest_move.terminal_outcomes_are_absorbing",
            &json!({ "step": step, "prev": format!("{prev_term:?}"), "cur": format!("{:?}", state.outcome) })
        );
        oracle.record(
            "kiln.guest_move.terminal_outcomes_are_absorbing",
            PropertyKind::Always,
            stayed_terminal,
        );
    }

    // Invariant 2: Strict step ordering — no step j > i may leave Pending while step i is Pending.
    let mut order_ok = true;
    for (idx, s) in state.plan.steps.iter().enumerate() {
        if s.status != GuestMoveStepStatus::Pending {
            for prior in state.plan.steps.iter().take(idx) {
                if prior.status == GuestMoveStepStatus::Pending {
                    order_ok = false;
                }
            }
        }
    }
    cc_assert_always!(
        order_ok,
        "kiln.guest_move.strict_step_order",
        &json!({ "step": step })
    );
    oracle.record(
        "kiln.guest_move.strict_step_order",
        PropertyKind::Always,
        order_ok,
    );

    // Invariant 3: RetireSource can never be Requested or Observed without grant + fence + reconnect
    // and all 5 prior steps Observed.
    let retire_status = state
        .step(GuestMoveStepKind::RetireSource)
        .map_or(GuestMoveStepStatus::Pending, |s| s.status);
    let retire_safe = if matches!(
        retire_status,
        GuestMoveStepStatus::Requested | GuestMoveStepStatus::Observed
    ) {
        let priors_observed = state
            .plan
            .steps
            .iter()
            .filter(|s| s.kind != GuestMoveStepKind::RetireSource)
            .all(|s| s.status == GuestMoveStepStatus::Observed);
        state.aspen_grant.is_some()
            && state.source_fence.is_some()
            && state.reconnect.is_some()
            && priors_observed
    } else {
        true
    };
    cc_assert_always!(
        retire_safe,
        "kiln.guest_move.no_retire_without_grant_fence_and_reconnect",
        &json!({ "step": step, "retire_status": format!("{retire_status:?}") })
    );
    oracle.record(
        "kiln.guest_move.no_retire_without_grant_fence_and_reconnect",
        PropertyKind::Always,
        retire_safe,
    );

    // Invariant 4: Outcome consistency — any Uncertain step forces outcome == Uncertain;
    // any Failed step forces outcome in {RestoreFailedPaused, Aborted}.
    let has_failed = state
        .plan
        .steps
        .iter()
        .any(|s| s.status == GuestMoveStepStatus::Failed);
    let has_uncertain = state.has_uncertain_step();
    let outcome_consistent = if has_failed {
        matches!(
            state.outcome,
            GuestMoveOutcome::RestoreFailedPaused | GuestMoveOutcome::Aborted
        )
    } else if has_uncertain {
        state.outcome == GuestMoveOutcome::Uncertain
    } else {
        true
    };
    cc_assert_always!(
        outcome_consistent,
        "kiln.guest_move.outcome_matches_step_statuses",
        &json!({
            "step": step,
            "has_failed": has_failed,
            "has_uncertain": has_uncertain,
            "outcome": format!("{:?}", state.outcome),
        })
    );
    oracle.record(
        "kiln.guest_move.outcome_matches_step_statuses",
        PropertyKind::Always,
        outcome_consistent,
    );
}

#[allow(clippy::too_many_lines)]
fn run_guest_move_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let mut state = match fresh_guest_move() {
        Some(s) => s,
        None => return,
    };
    let mut saw_terminal = false;
    let mut saw_reconcile = false;

    for step in 0..steps {
        let was_terminal = is_terminal(state.outcome).then_some(state.outcome);
        if was_terminal.is_some() && entropy.choose(5) == 0 {
            // Occasionally start a fresh migration after hammering the terminal state.
            if let Some(fresh) = fresh_guest_move() {
                state = fresh;
            }
            continue;
        }

        let kinds = GuestMoveStepKind::ORDERED;
        let kind = kinds
            .get(entropy.choose(kinds.len()))
            .copied()
            .unwrap_or(GuestMoveStepKind::Pause);

        match entropy.choose(8) {
            // 0..=1: begin_step (either next valid step or adversarial out-of-order step)
            0 | 1 => {
                let target_kind = if entropy.choose(2) == 0 {
                    state.next_step().unwrap_or(kind)
                } else {
                    kind
                };
                let fence = if entropy.choose(8) == 0 { 999 } else { 101 };
                let _ = state.begin_step(target_kind, fence, 3);
            }
            // 2: observe_step (Confirmed, LostReply, or Failed)
            2 => {
                let target_kind = state
                    .plan
                    .steps
                    .iter()
                    .find(|s| s.status == GuestMoveStepStatus::Requested)
                    .map_or(kind, |s| s.kind);
                let obs = match entropy.choose(4) {
                    0 | 1 => GuestMoveStepObservation::Confirmed {
                        evidence: cid(0x50 + (step as u8 % 16)),
                    },
                    2 => GuestMoveStepObservation::LostReply {
                        cause: "timeout".to_owned(),
                    },
                    _ => GuestMoveStepObservation::Failed {
                        cause: "io error".to_owned(),
                    },
                };
                let _ = state.observe_step(target_kind, obs);
            }
            // 3: mark_step_uncertain (adversarial — can target ANY step!)
            3 => {
                let _ = state.mark_step_uncertain(kind, "network partition");
            }
            // 4: reconcile_step
            4 => {
                let target_kind = state
                    .plan
                    .steps
                    .iter()
                    .find(|s| {
                        matches!(
                            s.status,
                            GuestMoveStepStatus::Uncertain | GuestMoveStepStatus::Requested
                        )
                    })
                    .map_or(kind, |s| s.kind);
                let obs = match entropy.choose(2) {
                    0 => GuestMoveReconcileObservation::Observed {
                        evidence: cid(0x70 + (step as u8 % 16)),
                    },
                    _ => GuestMoveReconcileObservation::Failed {
                        cause: "reconcile failed".to_owned(),
                    },
                };
                if state.reconcile_step(target_kind, obs).is_ok() {
                    saw_reconcile = true;
                }
            }
            // 5: record_aspen_grant
            5 => {
                let grant = DestinationPlacementGrant {
                    plan: state.plan.identity.clone(),
                    attempt: state.plan.request.attempt.clone(),
                    session: state.plan.request.session.clone(),
                    fence: state.plan.request.fence,
                    source_host: state.plan.source_host.clone(),
                    source_placement_version: state.plan.request.placement_version,
                    destination_host: state.plan.request.destination.clone(),
                    destination_placement_version: state.plan.target_placement_version,
                    grant_id: cid(0x81),
                    source_resources_fenced: cid(0x82),
                };
                let _ = state.record_aspen_grant(grant);
            }
            // 6: record_source_fence
            6 => {
                let _ = state.record_source_fence(cid(0x83));
            }
            // 7: record_reconnect
            _ => {
                let reconnect = ReconnectConfirmation {
                    plan: state.plan.identity.clone(),
                    attempt: state.plan.request.attempt.clone(),
                    session: state.plan.request.session.clone(),
                    epoch: state.plan.target_placement_version,
                    reconnect_id: cid(0x84),
                };
                let _ = state.record_reconnect(reconnect);
            }
        }

        if is_terminal(state.outcome) {
            saw_terminal = true;
        }
        verify_guest_move_invariants(&state, was_terminal, step, oracle);
        hasher.update(format!("{:?}", state.outcome).as_bytes());
    }

    cc_assert_sometimes!(
        saw_terminal,
        "kiln.guest_move.terminal_state_exercised",
        &json!({ "saw_terminal": saw_terminal })
    );
    oracle.record(
        "kiln.guest_move.terminal_state_exercised",
        PropertyKind::Sometimes,
        saw_terminal,
    );

    cc_assert_sometimes!(
        saw_reconcile,
        "kiln.guest_move.reconcile_exercised",
        &json!({ "saw_reconcile": saw_reconcile })
    );
    oracle.record(
        "kiln.guest_move.reconcile_exercised",
        PropertyKind::Sometimes,
        saw_reconcile,
    );
}

fn run_autoscaler_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let mut saw_scale_up = false;
    let mut saw_scale_down = false;
    let mut saw_budget_cap = false;

    for step in 0..steps {
        let min_workers = u32::try_from(entropy.choose(6)).unwrap_or(0);
        let max_workers = (min_workers + u32::try_from(entropy.choose(24)).unwrap_or(1))
            .min(MAX_POOL_WORKERS);
        let unit_cost = match entropy.choose(4) {
            0 => 0,
            1 => 100,
            2 => 500,
            _ => 2_500,
        };
        let budget = match entropy.choose(4) {
            0 => 0,
            1 => 300,
            2 => 2_000,
            _ => MAX_HOURLY_BUDGET_CENTS,
        };
        let spec = AutoscalePoolSpec {
            pool_id: "aspen-pool".to_owned(),
            provider: ComputeProviderKind::MicroVmPool,
            min_workers,
            max_workers,
            target_queue_per_worker: u32::try_from(1 + entropy.choose(4)).unwrap_or(1),
            scale_up_cooldown_ms: MIN_COOLDOWN_MS
                .saturating_add(u64::try_from(entropy.choose(60_000)).unwrap_or(0))
                .min(MAX_COOLDOWN_MS),
            scale_down_cooldown_ms: MIN_COOLDOWN_MS
                .saturating_add(u64::try_from(entropy.choose(60_000)).unwrap_or(0))
                .min(MAX_COOLDOWN_MS),
            max_scale_step: u32::try_from(1 + entropy.choose(MAX_SCALE_STEP as usize)).unwrap_or(1),
            unit_cost_cents_per_hour: unit_cost,
            max_hourly_budget_cents: budget,
        };

        let active_workers = u32::try_from(entropy.choose(12)).unwrap_or(0);
        let idle_workers = u32::try_from(entropy.choose(12)).unwrap_or(0);
        let queue_depth = match entropy.choose(4) {
            0 => 0,
            1 => u32::try_from(entropy.choose(6)).unwrap_or(0),
            2 => u32::try_from(entropy.choose(50)).unwrap_or(0),
            _ => u32::MAX,
        };
        let pressure_permille = match entropy.choose(4) {
            0 => 0,
            1 => 500,
            2 => 900,
            _ => 1_000,
        };
        // Include u64::MAX clock saturation & last_scale_ms == now_ms edge!
        let (now_ms, last_scale_ms) = match entropy.choose(5) {
            0 => (1_000_000, None),
            1 => (1_000_000, Some(995_000)),
            2 => (1_000_000, Some(100_000)),
            3 => (u64::MAX, Some(u64::MAX)),
            _ => (u64::MAX - 5_000, Some(u64::MAX - 5_000)),
        };

        let obs = AutoscaleObservation {
            queue_depth,
            active_workers,
            idle_workers,
            draining_workers: 0,
            pressure_permille,
            now_ms,
            last_scale_ms,
        };

        if let Ok(decision) = plan_compute_scale(&spec, &obs) {
            let current = active_workers.saturating_add(idle_workers);
            let mut valid = true;
            match &decision {
                AutoscaleDecision::ScaleUp {
                    delta,
                    current_workers,
                    target_workers,
                    estimated_hourly_cents,
                    ..
                } => {
                    saw_scale_up = true;
                    if *delta == 0
                        || *delta > spec.max_scale_step
                        || *current_workers != current
                        || *target_workers != current.saturating_add(*delta)
                        || *target_workers > spec.max_workers
                    {
                        valid = false;
                    }
                    if spec.unit_cost_cents_per_hour > 0
                        && *estimated_hourly_cents > spec.max_hourly_budget_cents
                    {
                        valid = false;
                    }
                    // Cooldown must NOT be bypassed at u64::MAX when last_scale_ms == now_ms!
                    if let Some(last) = obs.last_scale_ms
                        && obs.now_ms.saturating_sub(last) < spec.scale_up_cooldown_ms
                    {
                        valid = false;
                    }
                }
                AutoscaleDecision::ScaleDown {
                    delta,
                    current_workers,
                    target_workers,
                    ..
                } => {
                    saw_scale_down = true;
                    if *delta == 0
                        || *delta > spec.max_scale_step
                        || *delta > obs.idle_workers
                        || *current_workers != current
                        || *target_workers != current.saturating_sub(*delta)
                        || *target_workers < spec.min_workers
                        || *target_workers < obs.active_workers
                        || obs.queue_depth > 0
                    {
                        valid = false;
                    }
                    if let Some(last) = obs.last_scale_ms
                        && obs.now_ms.saturating_sub(last) < spec.scale_down_cooldown_ms
                    {
                        valid = false;
                    }
                }
                AutoscaleDecision::CooldownActive { retry_after_ms, .. } => {
                    if *retry_after_ms == 0 {
                        valid = false;
                    }
                }
                AutoscaleDecision::BudgetCapped {
                    max_affordable_workers,
                    ..
                } => {
                    saw_budget_cap = true;
                    if spec.unit_cost_cents_per_hour == 0 || *max_affordable_workers > current {
                        valid = false;
                    }
                }
                AutoscaleDecision::Hold {
                    current_workers, ..
                } => {
                    if *current_workers != current {
                        valid = false;
                    }
                }
            }
            cc_assert_always!(
                valid,
                "kiln.autoscaler.decision_bounds_cooldown_and_budget_safety",
                &json!({
                    "step": step,
                    "now_ms": obs.now_ms,
                    "last_scale_ms": obs.last_scale_ms,
                    "decision": format!("{decision:?}"),
                })
            );
            oracle.record(
                "kiln.autoscaler.decision_bounds_cooldown_and_budget_safety",
                PropertyKind::Always,
                valid,
            );
            hasher.update(format!("{decision:?}").as_bytes());
        }
    }

    cc_assert_sometimes!(
        saw_scale_up && saw_scale_down && saw_budget_cap,
        "kiln.autoscaler.all_actions_exercised",
        &json!({ "up": saw_scale_up, "down": saw_scale_down, "budget": saw_budget_cap })
    );
    oracle.record(
        "kiln.autoscaler.all_actions_exercised",
        PropertyKind::Sometimes,
        saw_scale_up && saw_scale_down && saw_budget_cap,
    );
}

fn run_fairness_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
    hasher: &mut blake3::Hasher,
) {
    let tenants = ["alpha", "beta", "gamma", "Alpha"];
    for step in 0..steps {
        let cap = FleetCapacity {
            total_attempt_slots: entropy.choose(12),
            total_gpu_slots: entropy.choose(4),
        };
        let quotas = vec![
            TenantQuota {
                tenant: "alpha".to_owned(),
                weight: u32::try_from(entropy.choose(5)).unwrap_or(0),
                max_active_attempts: entropy.choose(5),
                max_gpu_slots: entropy.choose(3),
                borrow_idle: entropy.choose(2) == 0,
            },
            TenantQuota {
                tenant: "beta".to_owned(),
                weight: u32::try_from(1 + entropy.choose(10)).unwrap_or(1),
                max_active_attempts: entropy.choose(5),
                max_gpu_slots: 0, // Explicitly zero GPU quota!
                borrow_idle: true,
            },
            TenantQuota {
                tenant: "gamma".to_owned(),
                weight: 1,
                max_active_attempts: 2,
                max_gpu_slots: 2,
                borrow_idle: false,
            },
        ];
        let usage = vec![
            TenantUsage {
                tenant: "alpha".to_owned(),
                active_attempts: entropy.choose(3),
                active_gpu_slots: entropy.choose(2),
            },
            TenantUsage {
                tenant: "beta".to_owned(),
                active_attempts: entropy.choose(3),
                active_gpu_slots: 0,
            },
        ];

        let count = 2 + entropy.choose(10);
        let mut candidates = Vec::with_capacity(count);
        for idx in 0..count {
            let tenant = tenants
                .get(entropy.choose(tenants.len()))
                .copied()
                .unwrap_or("alpha");
            candidates.push(FairWorkCandidate {
                work_id: format!("w-{step:03}-{idx:02}"),
                tenant: tenant.to_owned(),
                repository: "onixresearch/kiln".to_owned(),
                priority: u8::try_from(entropy.choose(4)).unwrap_or(0),
                needs_gpu: entropy.choose(2) == 0,
            });
        }

        let plan = rank_work_fair_share(&candidates, &quotas, &usage, cap);

        // Permuted copy must yield byte-identical plan entries (order-independent determinism).
        let mut reversed = candidates.clone();
        reversed.reverse();
        let plan_rev = rank_work_fair_share(&reversed, &quotas, &usage, cap);
        let perm_exact = plan.entries == plan_rev.entries;
        cc_assert_always!(
            perm_exact,
            "kiln.fairness.permutation_invariant",
            &json!({ "step": step, "count": count })
        );
        oracle.record(
            "kiln.fairness.permutation_invariant",
            PropertyKind::Always,
            perm_exact,
        );

        // Check conservation, fleet capacity, and strict quota/borrowing rules.
        let conserved = plan.admitted_count
            + plan.borrowed_count
            + plan.deferred_quota_count
            + plan.deferred_capacity_count
            == plan.entries.len()
            && plan.entries.len() == candidates.len();

        let base_attempts: usize = usage.iter().map(|u| u.active_attempts).sum();
        let base_gpus: usize = usage.iter().map(|u| u.active_gpu_slots).sum();
        let mut added_attempts: usize = 0;
        let mut added_gpus: usize = 0;
        let mut per_tenant_admit: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for u in &usage {
            let e = per_tenant_admit
                .entry(u.tenant.to_ascii_lowercase())
                .or_insert((0, 0));
            e.0 += u.active_attempts;
            e.1 += u.active_gpu_slots;
        }
        let mut quota_ok = true;
        for entry in &plan.entries {
            let key = entry.tenant.to_ascii_lowercase();
            let q = quotas
                .iter()
                .find(|q| q.tenant.to_ascii_lowercase() == key);
            match &entry.decision {
                FairWorkDecision::Admit => {
                    added_attempts += 1;
                    if entry.needs_gpu {
                        added_gpus += 1;
                    }
                    let e = per_tenant_admit.entry(key).or_insert((0, 0));
                    e.0 += 1;
                    if entry.needs_gpu {
                        e.1 += 1;
                    }
                    if let Some(q) = q
                        && (e.0 > q.max_active_attempts
                            || (entry.needs_gpu && e.1 > q.max_gpu_slots))
                    {
                        quota_ok = false;
                    }
                }
                FairWorkDecision::BorrowIdle => {
                    added_attempts += 1;
                    if entry.needs_gpu {
                        added_gpus += 1;
                    }
                    if let Some(q) = q
                        && !q.borrow_idle
                    {
                        quota_ok = false;
                    }
                }
                FairWorkDecision::DeferQuota { .. } | FairWorkDecision::DeferCapacity => {}
            }
        }
        let cap_ok = (base_attempts > cap.total_attempt_slots
            || base_attempts + added_attempts <= cap.total_attempt_slots)
            && (base_gpus > cap.total_gpu_slots || base_gpus + added_gpus <= cap.total_gpu_slots);
        let all_ok = conserved && cap_ok && quota_ok;
        cc_assert_always!(
            all_ok,
            "kiln.fairness.conservation_capacity_and_quota_safety",
            &json!({
                "step": step,
                "conserved": conserved,
                "cap_ok": cap_ok,
                "quota_ok": quota_ok,
            })
        );
        oracle.record(
            "kiln.fairness.conservation_capacity_and_quota_safety",
            PropertyKind::Always,
            all_ok,
        );
        hasher.update(&(plan.admitted_count as u64).to_le_bytes());
        hasher.update(&(plan.borrowed_count as u64).to_le_bytes());
    }
}

pub fn run_scheduler_and_migrate_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let mut hasher = blake3::Hasher::new();
    run_guest_move_chaos(entropy, steps, oracle, &mut hasher);
    run_autoscaler_chaos(entropy, steps / 2, oracle, &mut hasher);
    run_fairness_chaos(entropy, steps / 3, oracle, &mut hasher);

    cc_assert_reachable!(
        "kiln.pass3.scheduler_and_migrate_completed",
        &json!({ "steps": steps })
    );
    oracle.record(
        "kiln.pass3.scheduler_and_migrate_completed",
        PropertyKind::Reachable,
        true,
    );
    (hasher.finalize().to_hex().to_string(), steps)
}
