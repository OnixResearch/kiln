//! Deterministic chaos simulation runner over pure `kiln-core` fleet state machines.

use std::collections::BTreeSet;

use kiln_core::fleet::admission::{
    AdmissionContext, AdmissionMutationKind, AdmissionRequest, admit_mutation,
};
use kiln_core::fleet::claims::{
    ClaimCommand, ClaimContext, ClaimOutcome, FleetAgent, MIN_CLAIM_LEASE_MS, decide,
    default_lease_for, max_lease_for,
};
use kiln_core::fleet::drift::{
    ConditionStatus, DEFAULT_STATUS_STALE_AFTER_MS, MachineCondition, MachineConditionKind,
    MachineObservedStatus, SpecUpdateRequest, apply_spec_update, classify_machine_drift,
    upsert_condition,
};
use kiln_core::fleet::finalizers::{
    AttemptLifecyclePhase, FinalizerCommand, FinalizerKey, FinalizerState, TargetOutcome,
    step_finalizers,
};
use kiln_core::fleet::scheduling::{
    CordonState, DEFAULT_CPU_SHED_PCT, DEFAULT_DRAIN_TIMEOUT_MS, DEFAULT_MEMORY_SHED_PCT,
    SchedulingMatch, TaintEffect, TolerationOperator, WorkToleration, evaluate_machine_placement,
    synthesize_pressure_taints,
};
use kiln_core::fleet::scope::{FleetScope, contains_scope, parse_scope};
use kiln_core::fleet::watch::{WatchError, WatchEventKind, WatchResourceKind};

use crate::rng::SimRng;
use crate::world::{
    InvariantViolation, SimConfig, SimFaults, SimReport, SimWorld, check_invariants,
    has_degraded_condition,
};

const SIM_COORDINATOR: &str = "sim-coordinator";
const SIM_ACTOR: &str = "sim-operator";

/// Run a deterministic simulation for `config.steps` using `config.seed` and all
/// fault-injection modes enabled.
///
/// # Errors
/// Returns [`InvariantViolation`] immediately if any post-step safety check fails.
pub fn run_simulation(config: &SimConfig) -> Result<SimReport, InvariantViolation> {
    run_simulation_with_faults(config, &SimFaults::all())
}

/// Run a deterministic simulation with explicit fault-injection toggles.
///
/// # Errors
/// Returns [`InvariantViolation`] immediately if any post-step safety check fails.
pub fn run_simulation_with_faults(
    config: &SimConfig,
    faults: &SimFaults,
) -> Result<SimReport, InvariantViolation> {
    let mut world = SimWorld::new(config);
    let mut rng = SimRng::new(config.seed);
    let mut next_attempt_seq: u64 = 1;

    // Initial check at step 0 before mutating.
    check_invariants(&world)?;
    world.invariants_checked = world.invariants_checked.saturating_add(1);

    for step in 1..=config.steps {
        world.steps_executed = step;
        advance_clock(&mut world, config, faults, &mut rng);
        step_one(&mut world, faults, &mut rng, &mut next_attempt_seq);
        step_watch_followers(&mut world, faults, &mut rng);

        check_invariants(&world)?;
        world.invariants_checked = world.invariants_checked.saturating_add(1);

        // Commit monotonic high-water marks only after `check_invariants` passes.
        for (host, spec) in &world.specs {
            world
                .last_spec_generations
                .insert(host.clone(), spec.spec_generation);
        }
        world.last_watch_head_rv = world.watch.head_rv();
    }

    Ok(world.report())
}

fn advance_clock(world: &mut SimWorld, config: &SimConfig, faults: &SimFaults, rng: &mut SimRng) {
    if config.max_step_advance_ms == 0 {
        return;
    }
    let delta = if faults.clock_jumps_and_expiry && rng.chance(1, 10) {
        config.max_step_advance_ms
    } else {
        rng.next_range_u64(1, config.max_step_advance_ms)
    };
    world.now_ms = world.now_ms.saturating_add(delta);
}

fn step_one(
    world: &mut SimWorld,
    faults: &SimFaults,
    rng: &mut SimRng,
    next_attempt_seq: &mut u64,
) {
    let roll = rng.next_usize(100);
    if roll < 20 {
        step_claim_acquire(world, rng);
    } else if roll < 36 {
        step_claim_mutate(world, faults, rng);
    } else if roll < 50 {
        step_spec_update(world, faults, rng);
    } else if roll < 64 {
        step_observed_status(world, faults, rng);
    } else if roll < 80 {
        step_cordon_and_taints(world, faults, rng);
    } else if roll < 94 {
        step_finalizer(world, faults, rng, next_attempt_seq);
    } else {
        step_ring_pressure(world, faults, rng);
    }

    // Periodically evaluate drift classification across all hosts to track
    // staleness transitions into `Unknown` even without a direct status report.
    refresh_drift_transitions(world);
}

fn pick_agent(rng: &mut SimRng) -> FleetAgent {
    let idx = rng.next_usize(3);
    match idx {
        0 => FleetAgent {
            tool: String::from("omp"),
            host: String::from("britton-desktop"),
            session: String::from("sim-sess-1"),
        },
        1 => FleetAgent {
            tool: String::from("codex"),
            host: String::from("aspen1"),
            session: String::from("sim-sess-2"),
        },
        _ => FleetAgent {
            tool: String::from("antigravity"),
            host: String::from("aspen2"),
            session: String::from("sim-sess-3"),
        },
    }
}

fn pick_scope(world: &SimWorld, rng: &mut SimRng) -> Option<FleetScope> {
    let repo_paths = [".", "crates", "crates/kiln-core", "crates/kiln-sim", "docs"];
    let pick_machine = !world.hosts.is_empty() && rng.chance(1, 3);
    if pick_machine {
        let host_idx = rng.next_usize(world.hosts.len());
        let host = world.hosts.get(host_idx)?;
        let path = if rng.chance(1, 2) {
            "system"
        } else {
            "kiln.service"
        };
        parse_scope(host, path).ok()
    } else {
        let path_idx = rng.next_usize(repo_paths.len());
        let path = repo_paths.get(path_idx).copied().unwrap_or(".");
        parse_scope("OnixResearch/kiln", path).ok()
    }
}

fn emit_watch(
    world: &mut SimWorld,
    kind: WatchEventKind,
    resource: WatchResourceKind,
    key: String,
    payload_json: Option<String>,
) {
    if world
        .watch
        .record(kind, resource, key, world.now_ms, payload_json)
        .is_ok()
    {
        world.watch_events_emitted = world.watch_events_emitted.saturating_add(1);
    }
}

fn unavailable_hosts_set(world: &SimWorld) -> BTreeSet<String> {
    world
        .cordons
        .iter()
        .filter_map(|(host, state)| match state {
            CordonState::Cordoned { .. } => Some(host.clone()),
            CordonState::Active => None,
        })
        .collect()
}

fn admission_context(world: &SimWorld) -> AdmissionContext {
    AdmissionContext {
        head_rv: world.watch.head_rv(),
        budgets: world.budgets.clone(),
        unavailable_hosts: unavailable_hosts_set(world),
    }
}

fn step_claim_acquire(world: &mut SimWorld, rng: &mut SimRng) {
    let Some(scope) = pick_scope(world, rng) else {
        return;
    };
    let holder = pick_agent(rng);
    let max_lease = max_lease_for(&scope);
    let default_lease = default_lease_for(&scope);
    let lease_ms = if rng.chance(1, 2) {
        MIN_CLAIM_LEASE_MS
    } else {
        rng.next_range_u64(MIN_CLAIM_LEASE_MS, default_lease.min(max_lease))
    };

    let adm_req = AdmissionRequest {
        kind: AdmissionMutationKind::ClaimAcquire,
        actor: holder.label(),
        expected_resource_version: Some(world.watch.head_rv()),
        require_operator: false,
        actor_is_operator: true,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    if admit_mutation(&adm_req, &admission_context(world)).is_err() {
        world.claims_denied = world.claims_denied.saturating_add(1);
        return;
    }

    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };
    let cmd = ClaimCommand::Acquire {
        scope,
        holder,
        purpose: String::from("sim-chaos-work"),
        lease_ms,
        attempt: None,
    };

    match decide(&world.claims, cmd, &ctx) {
        Ok((next, ClaimOutcome::Granted(claim), _)) => {
            world.claims = next;
            world.claims_granted = world.claims_granted.saturating_add(1);
            emit_watch(
                world,
                WatchEventKind::Added,
                WatchResourceKind::Claim,
                claim.identity.as_str().to_string(),
                None,
            );
        }
        Ok((next, ClaimOutcome::Existing(_), _)) => {
            world.claims = next;
        }
        Ok((_, ClaimOutcome::Conflict(_), _)) | Err(_) => {
            world.claims_denied = world.claims_denied.saturating_add(1);
        }
        Ok((next, _, _)) => {
            world.claims = next;
        }
    }
}

fn step_claim_mutate(world: &mut SimWorld, faults: &SimFaults, rng: &mut SimRng) {
    let ctx = ClaimContext {
        now_ms: world.now_ms,
        attempts: &[],
        foreign: &[],
        coordinator: SIM_COORDINATOR,
    };

    if world.claims.claims.is_empty() || rng.chance(1, 5) {
        if let Ok((next, ClaimOutcome::Swept(swept), _)) =
            decide(&world.claims, ClaimCommand::Sweep, &ctx)
        {
            world.claims = next;
            for id in swept {
                emit_watch(
                    world,
                    WatchEventKind::Deleted,
                    WatchResourceKind::Claim,
                    id.as_str().to_string(),
                    None,
                );
            }
        }
        return;
    }

    let live_ids: Vec<_> = world
        .claims
        .live(world.now_ms)
        .map(|claim| claim.identity.clone())
        .collect();
    if live_ids.is_empty() {
        if let Ok((next, ClaimOutcome::Swept(swept), _)) =
            decide(&world.claims, ClaimCommand::Sweep, &ctx)
        {
            world.claims = next;
            for id in swept {
                emit_watch(
                    world,
                    WatchEventKind::Deleted,
                    WatchResourceKind::Claim,
                    id.as_str().to_string(),
                    None,
                );
            }
        }
        return;
    }

    let pick_idx = rng.next_usize(live_ids.len());
    let Some(target_id) = live_ids.get(pick_idx).cloned() else {
        return;
    };
    let Some(claim) = world.claims.claims.get(&target_id).cloned() else {
        return;
    };

    // Fault injection: stale fence attempt must be rejected without mutating state.
    let use_stale_fence = faults.stale_fences && rng.chance(1, 4);
    let fence = if use_stale_fence {
        claim.fence.saturating_add(99)
    } else {
        claim.fence
    };

    let op = rng.next_usize(4);
    let cmd = match op {
        0 => ClaimCommand::Renew {
            identity: target_id.clone(),
            fence,
            lease_ms: default_lease_for(&claim.scope),
        },
        1 => ClaimCommand::Release {
            identity: target_id.clone(),
            fence,
            note: String::from("sim-release"),
        },
        2 => {
            if let Ok(whole_repo) = parse_scope("OnixResearch/kiln", ".") {
                if contains_scope(&whole_repo, &claim.scope) && whole_repo != claim.scope {
                    ClaimCommand::Widen {
                        identity: target_id.clone(),
                        fence,
                        new_scope: whole_repo,
                        lease_ms: default_lease_for(&claim.scope),
                    }
                } else {
                    ClaimCommand::Renew {
                        identity: target_id.clone(),
                        fence,
                        lease_ms: default_lease_for(&claim.scope),
                    }
                }
            } else {
                ClaimCommand::Release {
                    identity: target_id.clone(),
                    fence,
                    note: String::from("sim-release"),
                }
            }
        }
        _ => {
            if let Ok(narrow_scope) = parse_scope("OnixResearch/kiln", "crates/kiln-sim") {
                if contains_scope(&claim.scope, &narrow_scope) && narrow_scope != claim.scope {
                    ClaimCommand::Narrow {
                        identity: target_id.clone(),
                        fence,
                        new_scope: narrow_scope,
                    }
                } else {
                    ClaimCommand::Release {
                        identity: target_id.clone(),
                        fence,
                        note: String::from("sim-release"),
                    }
                }
            } else {
                ClaimCommand::Release {
                    identity: target_id.clone(),
                    fence,
                    note: String::from("sim-release"),
                }
            }
        }
    };

    match decide(&world.claims, cmd, &ctx) {
        Ok((next, ClaimOutcome::Renewed(updated), _)) => {
            world.claims = next;
            emit_watch(
                world,
                WatchEventKind::Modified,
                WatchResourceKind::Claim,
                updated.identity.as_str().to_string(),
                None,
            );
        }
        Ok((next, ClaimOutcome::Released(released), _)) => {
            world.claims = next;
            emit_watch(
                world,
                WatchEventKind::Deleted,
                WatchResourceKind::Claim,
                released.identity.as_str().to_string(),
                None,
            );
        }
        Ok((next, ClaimOutcome::Widened(widened), _))
        | Ok((next, ClaimOutcome::Narrowed(widened), _)) => {
            world.claims = next;
            world.claims_granted = world.claims_granted.saturating_add(1);
            emit_watch(
                world,
                WatchEventKind::Modified,
                WatchResourceKind::Claim,
                widened.identity.as_str().to_string(),
                None,
            );
        }
        Ok((_, ClaimOutcome::Conflict(_), _)) | Err(_) => {
            world.claims_denied = world.claims_denied.saturating_add(1);
        }
        Ok((next, _, _)) => {
            world.claims = next;
        }
    }
}

fn step_spec_update(world: &mut SimWorld, faults: &SimFaults, rng: &mut SimRng) {
    if world.hosts.is_empty() {
        return;
    }
    let idx = rng.next_usize(world.hosts.len());
    let Some(host) = world.hosts.get(idx).cloned() else {
        return;
    };

    let adm_req = AdmissionRequest {
        kind: AdmissionMutationKind::MachineSpecUpdate,
        actor: String::from(SIM_ACTOR),
        expected_resource_version: Some(world.watch.head_rv()),
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    if admit_mutation(&adm_req, &admission_context(world)).is_err() {
        return;
    }

    let current = world.specs.get(&host);
    let actual_gen = current.map_or(0, |spec| spec.spec_generation);
    let expected_generation = if faults.stale_fences && actual_gen > 0 && rng.chance(1, 5) {
        Some(actual_gen.saturating_sub(1))
    } else {
        Some(actual_gen)
    };

    let rev_suffix = rng.next_u64() & 0xffff;
    let req = SpecUpdateRequest {
        machine: host.clone(),
        target_rev: format!("rev-{rev_suffix:04x}"),
        target_flake_ref: format!("github:OnixResearch/onix-core#{host}"),
        expected_generation,
    };

    if let Ok(updated) = apply_spec_update(current, &req, world.now_ms) {
        world.specs.insert(host.clone(), updated);
        refresh_host_drift(world, &host);
        emit_watch(
            world,
            WatchEventKind::Modified,
            WatchResourceKind::MachineDrift,
            host,
            None,
        );
    }
}

fn step_observed_status(world: &mut SimWorld, faults: &SimFaults, rng: &mut SimRng) {
    if world.hosts.is_empty() {
        return;
    }
    let idx = rng.next_usize(world.hosts.len());
    let Some(host) = world.hosts.get(idx).cloned() else {
        return;
    };

    let adm_req = AdmissionRequest {
        kind: AdmissionMutationKind::MachineStatusReport,
        actor: String::from(SIM_ACTOR),
        expected_resource_version: None,
        require_operator: false,
        actor_is_operator: false,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    if admit_mutation(&adm_req, &admission_context(world)).is_err() {
        return;
    }

    let spec = world.specs.get(&host).cloned();
    let (target_rev, spec_gen) = match spec {
        Some(s) => (s.target_rev, s.spec_generation),
        None => (String::from("rev-0000"), 0),
    };

    let inject_degraded = faults.host_degradation && rng.chance(1, 4);
    let report_drifted = !inject_degraded && rng.chance(1, 3);

    let (obs_rev, obs_gen) = if report_drifted {
        (Some(String::from("rev-old")), spec_gen.saturating_sub(1))
    } else {
        (Some(target_rev), spec_gen)
    };

    let mut status = world
        .observed
        .get(&host)
        .cloned()
        .unwrap_or_else(|| MachineObservedStatus {
            machine: host.clone(),
            observed_rev: obs_rev.clone(),
            observed_generation: obs_gen,
            system_path: Some(format!(
                "/nix/store/00000000000000000000000000000000-nixos-{host}"
            )),
            conditions: Vec::new(),
            reported_ms: world.now_ms,
        });

    status.observed_rev = obs_rev;
    status.observed_generation = obs_gen;
    status.reported_ms = world.now_ms;

    let ready_cond = MachineCondition {
        kind: MachineConditionKind::Ready,
        status: if inject_degraded {
            ConditionStatus::False
        } else {
            ConditionStatus::True
        },
        observed_generation: obs_gen,
        reason: String::from(if inject_degraded {
            "unit failed"
        } else {
            "ready"
        }),
        updated_ms: world.now_ms,
    };
    let degraded_cond = MachineCondition {
        kind: MachineConditionKind::Degraded,
        status: if inject_degraded {
            ConditionStatus::True
        } else {
            ConditionStatus::False
        },
        observed_generation: obs_gen,
        reason: String::from(if inject_degraded {
            "smoke check failed"
        } else {
            "healthy"
        }),
        updated_ms: world.now_ms,
    };
    let smoke_cond = MachineCondition {
        kind: MachineConditionKind::SmokePassed,
        status: if inject_degraded && rng.chance(1, 2) {
            ConditionStatus::False
        } else {
            ConditionStatus::True
        },
        observed_generation: obs_gen,
        reason: String::from(if inject_degraded {
            "smoke probe error"
        } else {
            "smoke ok"
        }),
        updated_ms: world.now_ms,
    };

    let _ = upsert_condition(&mut status, ready_cond);
    let _ = upsert_condition(&mut status, degraded_cond);
    let _ = upsert_condition(&mut status, smoke_cond);

    world.observed.insert(host.clone(), status);
    refresh_host_drift(world, &host);

    emit_watch(
        world,
        WatchEventKind::Modified,
        WatchResourceKind::MachineDrift,
        host,
        None,
    );
}

fn step_cordon_and_taints(world: &mut SimWorld, faults: &SimFaults, rng: &mut SimRng) {
    if world.hosts.is_empty() {
        return;
    }
    let idx = rng.next_usize(world.hosts.len());
    let Some(host) = world.hosts.get(idx).cloned() else {
        return;
    };

    // Synthesize pressure taints and exercise placement matching deterministically.
    let cpu_pct = Some(u8::try_from(rng.next_range_u64(50, 99)).unwrap_or(95));
    let mem_pct = Some(u8::try_from(rng.next_range_u64(50, 99)).unwrap_or(95));
    let taints = synthesize_pressure_taints(
        cpu_pct,
        mem_pct,
        DEFAULT_CPU_SHED_PCT,
        DEFAULT_MEMORY_SHED_PCT,
    );
    let tolerations = [WorkToleration {
        key: String::from("pressure"),
        operator: TolerationOperator::Equal,
        value: Some(String::from("cpu")),
        effect: Some(TaintEffect::PreferNoSchedule),
    }];
    let current_cordon = world.cordons.get(&host).cloned().unwrap_or_default();
    let _placement: SchedulingMatch =
        evaluate_machine_placement(&current_cordon, &taints, &tolerations);
    world.taints.insert(host.clone(), taints);

    let is_cordoned = matches!(current_cordon, CordonState::Cordoned { .. });
    // Under FDB saturation testing, bias toward cordoning active hosts so the
    // budget boundary is exercised frequently.
    let should_cordon = !is_cordoned && (!faults.fdb_quorum_saturation || rng.chance(3, 4));

    if should_cordon {
        let adm_req = AdmissionRequest {
            kind: AdmissionMutationKind::MachineCordon,
            actor: String::from(SIM_ACTOR),
            expected_resource_version: Some(world.watch.head_rv()),
            require_operator: true,
            actor_is_operator: true,
            disruption_candidate: Some(host.clone()),
            target_machine_degraded: false,
        };

        match admit_mutation(&adm_req, &admission_context(world)) {
            Ok(_) => {
                world.cordons.insert(
                    host.clone(),
                    CordonState::Cordoned {
                        reason: String::from("sim-rolling-deploy"),
                        since_ms: world.now_ms,
                        drain_deadline_ms: world.now_ms.saturating_add(DEFAULT_DRAIN_TIMEOUT_MS),
                    },
                );
                world.forced_cordons.remove(&host);
                world.cordons_applied = world.cordons_applied.saturating_add(1);
                emit_watch(
                    world,
                    WatchEventKind::Modified,
                    WatchResourceKind::MachineScheduling,
                    host,
                    None,
                );
            }
            Err(rejection) => {
                if rejection.code == "fleet_disruption_budget_exceeded" {
                    world.cordons_denied_fdb = world.cordons_denied_fdb.saturating_add(1);
                    if faults.forced_overrides && rng.chance(1, 6) {
                        world.cordons.insert(
                            host.clone(),
                            CordonState::Cordoned {
                                reason: String::from("sim-forced-override"),
                                since_ms: world.now_ms,
                                drain_deadline_ms: world
                                    .now_ms
                                    .saturating_add(DEFAULT_DRAIN_TIMEOUT_MS),
                            },
                        );
                        world.forced_cordons.insert(host.clone());
                        world.cordons_applied = world.cordons_applied.saturating_add(1);
                        emit_watch(
                            world,
                            WatchEventKind::Modified,
                            WatchResourceKind::MachineScheduling,
                            host,
                            None,
                        );
                    }
                }
            }
        }
    } else if is_cordoned {
        let degraded = world
            .observed
            .get(&host)
            .is_some_and(has_degraded_condition);
        let adm_req = AdmissionRequest {
            kind: AdmissionMutationKind::MachineUncordon,
            actor: String::from(SIM_ACTOR),
            expected_resource_version: Some(world.watch.head_rv()),
            require_operator: true,
            actor_is_operator: true,
            disruption_candidate: None,
            target_machine_degraded: degraded,
        };
        if admit_mutation(&adm_req, &admission_context(world)).is_ok() {
            world.cordons.insert(host.clone(), CordonState::Active);
            world.forced_cordons.remove(&host);
            emit_watch(
                world,
                WatchEventKind::Modified,
                WatchResourceKind::MachineScheduling,
                host,
                None,
            );
        }
    }
}

fn step_finalizer(
    world: &mut SimWorld,
    faults: &SimFaults,
    rng: &mut SimRng,
    next_attempt_seq: &mut u64,
) {
    let active_ids: Vec<String> = world
        .finalizers
        .iter()
        .filter(|(_, state)| !state.phase.is_terminal())
        .map(|(id, _)| id.clone())
        .collect();

    if active_ids.is_empty() || (active_ids.len() < 3 && rng.chance(1, 3)) {
        let seq = *next_attempt_seq;
        *next_attempt_seq = next_attempt_seq.saturating_add(1);
        let attempt_id = format!("attempt-{seq:04}");
        let mut state = FinalizerState::new();
        let key_count = rng.next_usize(3).saturating_add(1);
        for offset in 0..key_count {
            if let Some(&key) = FinalizerKey::ALL.get(offset % FinalizerKey::ALL.len())
                && let Ok((next, _)) = step_finalizers(&state, FinalizerCommand::Attach { key })
            {
                state = next;
            }
        }
        world.finalizers.insert(attempt_id.clone(), state);
        emit_watch(
            world,
            WatchEventKind::Added,
            WatchResourceKind::Finalizer,
            attempt_id,
            None,
        );
        return;
    }

    let pick = rng.next_usize(active_ids.len());
    let Some(attempt_id) = active_ids.get(pick).cloned() else {
        return;
    };
    let Some(state) = world.finalizers.get(&attempt_id).cloned() else {
        return;
    };

    let was_terminal = state.phase.is_terminal();
    let cmd = match &state.phase {
        AttemptLifecyclePhase::Running => {
            if state.pending.is_empty() || rng.chance(3, 4) {
                let target = match rng.next_usize(3) {
                    0 => TargetOutcome::Succeeded,
                    1 => TargetOutcome::Failed,
                    _ => TargetOutcome::Cancelled,
                };
                FinalizerCommand::RequestFinish {
                    target,
                    now_ms: world.now_ms,
                }
            } else {
                let key_idx = rng.next_usize(FinalizerKey::ALL.len());
                let key = FinalizerKey::ALL
                    .get(key_idx)
                    .copied()
                    .unwrap_or(FinalizerKey::ClaimReleased);
                FinalizerCommand::Attach { key }
            }
        }
        AttemptLifecyclePhase::Terminating { .. } => {
            let Some(key) = state.pending.iter().next().copied() else {
                return;
            };
            if faults.finalizer_retries_and_force_clear && rng.chance(2, 5) {
                FinalizerCommand::FailAttempt {
                    key,
                    error: String::from("simulated cleanup timeout"),
                    now_ms: world.now_ms,
                }
            } else if faults.finalizer_retries_and_force_clear && rng.chance(1, 5) {
                FinalizerCommand::OperatorForceClear {
                    key,
                    operator: String::from(SIM_ACTOR),
                    reason: String::from("sim operator force-clear"),
                    now_ms: world.now_ms,
                }
            } else {
                FinalizerCommand::Complete {
                    key,
                    now_ms: world.now_ms,
                }
            }
        }
        AttemptLifecyclePhase::FinalizerStuck { stuck_key, .. } => {
            if faults.finalizer_retries_and_force_clear && rng.chance(3, 4) {
                FinalizerCommand::OperatorForceClear {
                    key: *stuck_key,
                    operator: String::from(SIM_ACTOR),
                    reason: String::from("sim unstuck force-clear"),
                    now_ms: world.now_ms,
                }
            } else {
                FinalizerCommand::Complete {
                    key: *stuck_key,
                    now_ms: world.now_ms,
                }
            }
        }
        AttemptLifecyclePhase::Terminal { .. } => return,
    };

    let is_force_clear = matches!(cmd, FinalizerCommand::OperatorForceClear { .. });
    if let Ok((next, _effects)) = step_finalizers(&state, cmd) {
        if is_force_clear {
            world.finalizers_force_cleared = world.finalizers_force_cleared.saturating_add(1);
        }
        if !was_terminal && next.phase.is_terminal() {
            world.finalizers_completed = world.finalizers_completed.saturating_add(1);
        }
        world.finalizers.insert(attempt_id.clone(), next);
        emit_watch(
            world,
            WatchEventKind::Modified,
            WatchResourceKind::Finalizer,
            attempt_id,
            None,
        );
    }
}

fn step_ring_pressure(world: &mut SimWorld, faults: &SimFaults, rng: &mut SimRng) {
    let burst = if faults.ring_eviction_pressure { 3 } else { 1 };
    for idx in 0..burst {
        let key = format!("sim-burst-{}-{idx}", world.steps_executed);
        let payload = if rng.chance(1, 2) {
            Some(format!(
                "{{\"step\":{},\"idx\":{idx}}}",
                world.steps_executed
            ))
        } else {
            None
        };
        emit_watch(
            world,
            WatchEventKind::Modified,
            WatchResourceKind::Machine,
            key,
            payload,
        );
    }
    let _bookmark = world.watch.bookmark(world.now_ms);
}

fn step_watch_followers(world: &mut SimWorld, faults: &SimFaults, rng: &mut SimRng) {
    // Fast follower catches up every step and expects zero gaps.
    if let Ok(events) = world.watch.watch_since(world.fast_follower_cursor_rv)
        && let Some(last) = events.last()
    {
        world.fast_follower_cursor_rv = last.rv;
    }

    // Slow follower lags behind to trigger `WatchError::TooOld` wrap-around evictions
    // and verify snapshot resync recovery.
    if faults.ring_eviction_pressure {
        if world.slow_follower_cursor_rv == 0 && world.watch.head_rv() >= 1 {
            world.slow_follower_cursor_rv = 1;
        }
        if rng.chance(1, 5)
            && let Err(WatchError::TooOld {
                current_head_rv, ..
            }) = world.watch.watch_since(world.slow_follower_cursor_rv)
        {
            world.watch_too_old_resyncs = world.watch_too_old_resyncs.saturating_add(1);
            world.slow_follower_cursor_rv = current_head_rv;
        }
    }
}

fn refresh_drift_transitions(world: &mut SimWorld) {
    for host in &world.hosts.clone() {
        refresh_host_drift(world, host);
    }
}

fn refresh_host_drift(world: &mut SimWorld, host: &str) {
    let current = classify_machine_drift(
        world.specs.get(host),
        world.observed.get(host),
        DEFAULT_STATUS_STALE_AFTER_MS,
        world.now_ms,
    );
    let changed = world
        .last_drift_states
        .get(host)
        .is_some_and(|prev| prev != &current);
    if changed || !world.last_drift_states.contains_key(host) {
        if changed {
            world.drift_transitions = world.drift_transitions.saturating_add(1);
        }
        world.last_drift_states.insert(host.to_string(), current);
    }
}
