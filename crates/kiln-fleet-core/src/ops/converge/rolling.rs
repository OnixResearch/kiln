use alloc::string::ToString;

const ROLLOUT_PAUSE_REASON: &str = "rolling-deploy";
const ROLLOUT_RESUME_REASON: &str = "rollout-complete";

fn is_paused(pause: Option<&crate::scheduling::PauseState>) -> bool {
    matches!(pause, Some(crate::scheduling::PauseState::Paused { .. }))
}

fn pause_reason(pause: Option<&crate::scheduling::PauseState>) -> Option<&str> {
    match pause {
        Some(crate::scheduling::PauseState::Paused { reason, .. }) => Some(reason.as_str()),
        Some(crate::scheduling::PauseState::Active) | None => None,
    }
}

fn is_rollout_pause_reason(reason: &str) -> bool {
    reason.starts_with(ROLLOUT_PAUSE_REASON)
        || reason.starts_with("rollout")
        || reason.starts_with("reconciler")
}

fn build_unavailable_set(
    classified: &[(&super::HostReconcileInput, crate::drift::MachineDriftState)],
    candidate_host: &str,
    extra_planned: &alloc::collections::BTreeSet<alloc::string::String>,
) -> alloc::collections::BTreeSet<alloc::string::String> {
    let mut unavailable = extra_planned.clone();
    for (host, drift) in classified {
        if is_paused(host.pause.as_ref())
            || matches!(
                drift,
                crate::drift::MachineDriftState::Degraded { .. }
                    | crate::drift::MachineDriftState::Unknown { .. }
            )
            || (host.system_claim_held && host.machine != candidate_host)
        {
            unavailable.insert(host.machine.clone());
        }
    }
    unavailable
}

struct ClassifiedFleet<'a> {
    classified: alloc::vec::Vec<(
        &'a super::HostReconcileInput,
        crate::drift::MachineDriftState,
    )>,
    in_sync_hosts: alloc::vec::Vec<alloc::string::String>,
    drifted_hosts: alloc::vec::Vec<alloc::string::String>,
    degraded_hosts: alloc::vec::Vec<alloc::string::String>,
    unknown_hosts: alloc::vec::Vec<alloc::string::String>,
}

fn classify_fleet<'a>(
    hosts: &'a [super::HostReconcileInput],
    stale_after_ms: u64,
    now_ms: u64,
) -> ClassifiedFleet<'a> {
    let mut sorted: alloc::vec::Vec<&super::HostReconcileInput> = hosts.iter().collect();
    sorted.sort_by(|a, b| a.machine.cmp(&b.machine));

    let cap = sorted.len();
    let mut in_sync_hosts = alloc::vec::Vec::with_capacity(cap);
    let mut drifted_hosts = alloc::vec::Vec::with_capacity(cap);
    let mut degraded_hosts = alloc::vec::Vec::with_capacity(cap);
    let mut unknown_hosts = alloc::vec::Vec::with_capacity(cap);
    let mut classified = alloc::vec::Vec::with_capacity(cap);

    for host in sorted {
        let state = crate::drift::classify_machine_drift(
            host.spec.as_ref(),
            host.status.as_ref(),
            stale_after_ms,
            now_ms,
        );
        match &state {
            crate::drift::MachineDriftState::InSync { .. } => {
                in_sync_hosts.push(host.machine.clone());
            }
            crate::drift::MachineDriftState::Drifted { .. } => {
                drifted_hosts.push(host.machine.clone());
            }
            crate::drift::MachineDriftState::Degraded { .. } => {
                degraded_hosts.push(host.machine.clone());
            }
            crate::drift::MachineDriftState::Unknown { .. } => {
                unknown_hosts.push(host.machine.clone());
            }
        }
        classified.push((host, state));
    }

    ClassifiedFleet {
        classified,
        in_sync_hosts,
        drifted_hosts,
        degraded_hosts,
        unknown_hosts,
    }
}

fn collect_resume_actions(
    classified: &[(&super::HostReconcileInput, crate::drift::MachineDriftState)],
) -> alloc::vec::Vec<super::DriftReconcileAction> {
    let mut actions = alloc::vec::Vec::with_capacity(classified.len());
    for (host, state) in classified {
        if matches!(state, crate::drift::MachineDriftState::InSync { .. })
            && let Some(reason) = pause_reason(host.pause.as_ref())
            && is_rollout_pause_reason(reason)
            && crate::scheduling::can_resume(false).is_ok()
        {
            actions.push(super::DriftReconcileAction::ResumeHost {
                machine: host.machine.clone(),
                reason: ROLLOUT_RESUME_REASON.to_string(),
            });
        }
    }
    actions
}

fn next_host_action(
    host: &super::HostReconcileInput,
    spec: &crate::drift::MachineSpec,
    is_host_paused: bool,
) -> super::DriftReconcileAction {
    if !host.system_claim_held {
        super::DriftReconcileAction::AcquireDeployClaim {
            machine: host.machine.clone(),
            target_rev: spec.target_rev.clone(),
            spec_generation: spec.spec_generation,
        }
    } else if !is_host_paused {
        super::DriftReconcileAction::PauseHost {
            machine: host.machine.clone(),
            reason: alloc::format!("{ROLLOUT_PAUSE_REASON}: {}", spec.target_rev),
        }
    } else if host.active_attempts > 0 {
        super::DriftReconcileAction::WaitDrain {
            machine: host.machine.clone(),
            active_attempts: host.active_attempts,
        }
    } else {
        super::DriftReconcileAction::RunDeploy {
            machine: host.machine.clone(),
            target_rev: spec.target_rev.clone(),
            target_flake_ref: spec.target_flake_ref.clone(),
            spec_generation: spec.spec_generation,
        }
    }
}

fn collect_drifted_actions(
    classified: &[(&super::HostReconcileInput, crate::drift::MachineDriftState)],
    budgets: &[crate::scheduling::FleetDisruptionBudget],
    policy: &super::RolloutPolicy,
    active_hosts: &[alloc::string::String],
) -> alloc::vec::Vec<super::DriftReconcileAction> {
    let mut actions = alloc::vec::Vec::with_capacity(classified.len());
    let mut planned_count: usize = 0;
    let mut planned_unavailable: alloc::collections::BTreeSet<alloc::string::String> =
        alloc::collections::BTreeSet::new();
    let active_set: alloc::collections::BTreeSet<&str> = active_hosts
        .iter()
        .map(alloc::string::String::as_str)
        .collect();
    let remaining_slots = policy
        .max_concurrent_rollouts
        .saturating_sub(active_hosts.len());
    let mut new_starts: usize = 0;

    for (host, state) in classified {
        if !matches!(state, crate::drift::MachineDriftState::Drifted { .. }) {
            continue;
        }
        let Some(spec) = host.spec.as_ref() else {
            continue;
        };
        let is_active = active_set.contains(host.machine.as_str());
        if (!is_active && new_starts >= remaining_slots)
            || (is_active && planned_count >= policy.max_concurrent_rollouts)
        {
            continue;
        }

        let is_host_paused = is_paused(host.pause.as_ref());
        if !is_host_paused {
            let unavailable =
                build_unavailable_set(classified, &host.machine, &planned_unavailable);
            if let Err(violation) =
                crate::scheduling::admit_disruption(budgets, &unavailable, &host.machine)
            {
                if planned_count == 0 {
                    actions.push(super::DriftReconcileAction::HaltRollout {
                        reason: super::RolloutHaltReason::FdbBlocked {
                            host: violation.candidate_host,
                            budget: violation.budget,
                        },
                    });
                }
                break;
            }
        }

        actions.push(next_host_action(host, spec, is_host_paused));
        planned_unavailable.insert(host.machine.clone());
        planned_count = planned_count.saturating_add(1);
        if !is_active {
            new_starts = new_starts.saturating_add(1);
        }
    }
    actions
}

// r[impl kiln.fleet.reconcile.rolling_wave]
// r[impl kiln.fleet.reconcile.wave_order]
// r[impl kiln.fleet.reconcile.halt_on_degraded]
// r[impl kiln.fleet.reconcile.degraded_halts]
/// Purely classify fleet machine drift and plan the next bounded rolling deployment actions.
#[must_use]
pub fn plan_drift_reconcile(
    hosts: &[super::HostReconcileInput],
    budgets: &[crate::scheduling::FleetDisruptionBudget],
    policy: &super::RolloutPolicy,
    now_ms: u64,
) -> super::DriftReconcilePlan {
    let fleet = classify_fleet(hosts, policy.stale_status_after_ms, now_ms);
    if policy.halt_on_any_degraded && !fleet.degraded_hosts.is_empty() {
        return super::DriftReconcilePlan {
            actions: alloc::vec![super::DriftReconcileAction::HaltRollout {
                reason: super::RolloutHaltReason::DegradedHosts {
                    hosts: fleet.degraded_hosts.clone(),
                },
            }],
            in_sync_hosts: fleet.in_sync_hosts,
            drifted_hosts: fleet.drifted_hosts,
            degraded_hosts: fleet.degraded_hosts,
            unknown_hosts: fleet.unknown_hosts,
        };
    }

    let mut actions = collect_resume_actions(&fleet.classified);
    if !fleet.drifted_hosts.is_empty() {
        let active_hosts: alloc::vec::Vec<alloc::string::String> = fleet
            .classified
            .iter()
            .filter(|(host, state)| {
                matches!(state, crate::drift::MachineDriftState::Drifted { .. })
                    && (is_paused(host.pause.as_ref()) || host.system_claim_held)
            })
            .map(|(host, _)| host.machine.clone())
            .collect();

        if policy.max_concurrent_rollouts == 0
            || active_hosts.len() > policy.max_concurrent_rollouts
        {
            actions.push(super::DriftReconcileAction::HaltRollout {
                reason: super::RolloutHaltReason::ConcurrencyCapReached { active_hosts },
            });
        } else {
            actions.extend(collect_drifted_actions(
                &fleet.classified,
                budgets,
                policy,
                &active_hosts,
            ));
        }
    }

    super::DriftReconcilePlan {
        actions,
        in_sync_hosts: fleet.in_sync_hosts,
        drifted_hosts: fleet.drifted_hosts,
        degraded_hosts: fleet.degraded_hosts,
        unknown_hosts: fleet.unknown_hosts,
    }
}
