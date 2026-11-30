//! Pure rolling machine drift and finalizer reconcilers (`no_std + alloc`).
//!
//! Computes deterministic, side-effect-free reconciliation plans from a read-only
//! fleet snapshot and a monotonic millisecond clock (`now_ms`). Shells execute
//! the emitted actions and persist updated state between ticks.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use super::drift::{
    DEFAULT_STATUS_STALE_AFTER_MS, MachineDriftState, MachineObservedStatus, MachineSpec,
    classify_machine_drift,
};
use super::finalizers::{AttemptLifecyclePhase, FinalizerKey, FinalizerState};
use super::scheduling::{CordonState, FleetDisruptionBudget, admit_disruption, can_uncordon};

/// Default maximum number of hosts rolling concurrently across the fleet.
pub const DEFAULT_MAX_CONCURRENT_ROLLOUTS: usize = 1;
/// Default lease duration (30 minutes) for a whole-machine `<host> system` deploy claim.
pub const DEFAULT_ROLLOUT_CLAIM_LEASE_MS: u64 = 1_800_000;
/// Default initial backoff delay (5 seconds) before retrying a failed finalizer cleanup.
pub const DEFAULT_CLEANUP_BASE_BACKOFF_MS: u64 = 5_000;
/// Default maximum capped backoff delay (5 minutes) between finalizer cleanup retries.
pub const DEFAULT_CLEANUP_MAX_BACKOFF_MS: u64 = 300_000;
/// Default maximum cleanup attempts per finalizer obligation before escalating to stuck.
/// Matches [`super::finalizers::MAX_FINALIZER_ATTEMPTS`].
pub const DEFAULT_MAX_CLEANUP_ATTEMPTS: u32 = super::finalizers::MAX_FINALIZER_ATTEMPTS;

const ROLLOUT_CORDON_REASON: &str = "rolling-deploy";
const ROLLOUT_UNCORDON_REASON: &str = "rollout-complete";

/// Per-host read-only snapshot evaluated by [`plan_drift_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HostReconcileInput {
    pub machine: String,
    pub spec: Option<MachineSpec>,
    pub status: Option<MachineObservedStatus>,
    pub cordon: Option<CordonState>,
    pub active_attempts: usize,
    pub system_claim_held: bool,
}

/// Fleet-wide rolling deployment policy governing drift reconciliation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RolloutPolicy {
    pub max_concurrent_rollouts: usize,
    pub stale_status_after_ms: u64,
    pub halt_on_any_degraded: bool,
}

impl Default for RolloutPolicy {
    fn default() -> Self {
        Self {
            max_concurrent_rollouts: DEFAULT_MAX_CONCURRENT_ROLLOUTS,
            stale_status_after_ms: DEFAULT_STATUS_STALE_AFTER_MS,
            halt_on_any_degraded: true,
        }
    }
}

/// Structured reason why rolling machine reconciliation halted without advancing further hosts.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutHaltReason {
    DegradedHosts { hosts: Vec<String> },
    FdbBlocked { host: String, budget: String },
    ConcurrencyCapReached { active_hosts: Vec<String> },
}

/// Pure, ordered action emitted by [`plan_drift_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriftReconcileAction {
    AcquireDeployClaim {
        machine: String,
        target_rev: String,
        spec_generation: u64,
    },
    CordonHost {
        machine: String,
        reason: String,
    },
    WaitDrain {
        machine: String,
        active_attempts: usize,
    },
    RunDeploy {
        machine: String,
        target_rev: String,
        target_flake_ref: String,
        spec_generation: u64,
    },
    UncordonHost {
        machine: String,
        reason: String,
    },
    HaltRollout {
        reason: RolloutHaltReason,
    },
}

/// Deterministic drift classification and rollout plan for the entire fleet snapshot.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DriftReconcilePlan {
    pub actions: Vec<DriftReconcileAction>,
    pub in_sync_hosts: Vec<String>,
    pub drifted_hosts: Vec<String>,
    pub degraded_hosts: Vec<String>,
    pub unknown_hosts: Vec<String>,
}

/// Bounded exponential backoff policy governing [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerBackoffPolicy {
    pub base_backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub max_attempts: u32,
}

impl Default for FinalizerBackoffPolicy {
    fn default() -> Self {
        Self {
            base_backoff_ms: DEFAULT_CLEANUP_BASE_BACKOFF_MS,
            max_backoff_ms: DEFAULT_CLEANUP_MAX_BACKOFF_MS,
            max_attempts: DEFAULT_MAX_CLEANUP_ATTEMPTS,
        }
    }
}

/// Scheduled or queued finalizer cleanup work item with retry metadata.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerWorkItem {
    pub attempt_id: String,
    pub key: FinalizerKey,
    pub attempt_number: u32,
    pub next_retry_after_ms: u64,
}

/// Pure cleanup or escalation directive emitted by [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinalizerReconcileAction {
    ExecuteCleanup {
        attempt_id: String,
        key: FinalizerKey,
        attempt_number: u32,
    },
    EscalateStuck {
        attempt_id: String,
        key: FinalizerKey,
        reason: String,
    },
    WaitBackoff {
        attempt_id: String,
        key: FinalizerKey,
        retry_at_ms: u64,
    },
}

/// Deterministic cleanup plan and attempt counts produced by [`plan_finalizer_reconcile`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerReconcilePlan {
    pub actions: Vec<FinalizerReconcileAction>,
    pub terminating_attempts: usize,
    pub stuck_attempts: usize,
}

fn is_cordoned(cordon: Option<&CordonState>) -> bool {
    matches!(cordon, Some(CordonState::Cordoned { .. }))
}

fn cordon_reason(cordon: Option<&CordonState>) -> Option<&str> {
    match cordon {
        Some(CordonState::Cordoned { reason, .. }) => Some(reason.as_str()),
        Some(CordonState::Active) | None => None,
    }
}

fn is_rollout_cordon_reason(reason: &str) -> bool {
    reason.starts_with(ROLLOUT_CORDON_REASON)
        || reason.starts_with("rollout")
        || reason.starts_with("reconciler")
}

fn build_unavailable_set(
    classified: &[(&HostReconcileInput, MachineDriftState)],
    candidate_host: &str,
    extra_planned: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut unavailable = extra_planned.clone();
    for (host, drift) in classified {
        if is_cordoned(host.cordon.as_ref())
            || matches!(drift, MachineDriftState::Degraded { .. })
            || (host.system_claim_held && host.machine != candidate_host)
        {
            unavailable.insert(host.machine.clone());
        }
    }
    unavailable
}

// r[impl kiln.fleet.reconcile.rolling_wave]
// r[impl kiln.fleet.reconcile.wave_order]
// r[impl kiln.fleet.reconcile.halt_on_degraded]
// r[impl kiln.fleet.reconcile.degraded_halts]
/// Purely classify fleet machine drift and plan the next bounded rolling deployment actions.
///
/// Evaluates hosts in deterministic lexicographical order by machine name, halts immediately
/// if any host is `Degraded` (when `policy.halt_on_any_degraded` is set), uncordons completed
/// `InSync` hosts that were cordoned for rollout, enforces `FleetDisruptionBudget` quorum via
/// [`admit_disruption`], and advances at most `policy.max_concurrent_rollouts` `Drifted` hosts
/// through `AcquireDeployClaim -> CordonHost -> WaitDrain -> RunDeploy`.
#[must_use]
pub fn plan_drift_reconcile(
    hosts: &[HostReconcileInput],
    budgets: &[FleetDisruptionBudget],
    policy: &RolloutPolicy,
    now_ms: u64,
) -> DriftReconcilePlan {
    let mut sorted: Vec<&HostReconcileInput> = hosts.iter().collect();
    sorted.sort_by(|a, b| a.machine.cmp(&b.machine));

    let mut in_sync_hosts = Vec::new();
    let mut drifted_hosts = Vec::new();
    let mut degraded_hosts = Vec::new();
    let mut unknown_hosts = Vec::new();
    let mut classified = Vec::with_capacity(sorted.len());

    for host in sorted {
        let state = classify_machine_drift(
            host.spec.as_ref(),
            host.status.as_ref(),
            policy.stale_status_after_ms,
            now_ms,
        );
        match &state {
            MachineDriftState::InSync { .. } => in_sync_hosts.push(host.machine.clone()),
            MachineDriftState::Drifted { .. } => drifted_hosts.push(host.machine.clone()),
            MachineDriftState::Degraded { .. } => degraded_hosts.push(host.machine.clone()),
            MachineDriftState::Unknown { .. } => unknown_hosts.push(host.machine.clone()),
        }
        classified.push((host, state));
    }

    if policy.halt_on_any_degraded && !degraded_hosts.is_empty() {
        return DriftReconcilePlan {
            actions: alloc::vec![DriftReconcileAction::HaltRollout {
                reason: RolloutHaltReason::DegradedHosts {
                    hosts: degraded_hosts.clone(),
                },
            }],
            in_sync_hosts,
            drifted_hosts,
            degraded_hosts,
            unknown_hosts,
        };
    }

    let mut actions = Vec::new();

    for (host, state) in &classified {
        if matches!(state, MachineDriftState::InSync { .. })
            && let Some(reason) = cordon_reason(host.cordon.as_ref())
            && is_rollout_cordon_reason(reason)
            && can_uncordon(false).is_ok()
        {
            actions.push(DriftReconcileAction::UncordonHost {
                machine: host.machine.clone(),
                reason: ROLLOUT_UNCORDON_REASON.to_string(),
            });
        }
    }

    if drifted_hosts.is_empty() {
        return DriftReconcilePlan {
            actions,
            in_sync_hosts,
            drifted_hosts,
            degraded_hosts,
            unknown_hosts,
        };
    }

    let active_hosts: Vec<String> = classified
        .iter()
        .filter(|(host, state)| {
            matches!(state, MachineDriftState::Drifted { .. })
                && (is_cordoned(host.cordon.as_ref()) || host.system_claim_held)
        })
        .map(|(host, _)| host.machine.clone())
        .collect();

    if policy.max_concurrent_rollouts == 0 || active_hosts.len() > policy.max_concurrent_rollouts {
        actions.push(DriftReconcileAction::HaltRollout {
            reason: RolloutHaltReason::ConcurrencyCapReached { active_hosts },
        });
        return DriftReconcilePlan {
            actions,
            in_sync_hosts,
            drifted_hosts,
            degraded_hosts,
            unknown_hosts,
        };
    }

    let mut planned_count: usize = 0;
    let mut planned_unavailable: BTreeSet<String> = BTreeSet::new();
    let active_set: BTreeSet<&str> = active_hosts.iter().map(String::as_str).collect();
    let remaining_slots = policy
        .max_concurrent_rollouts
        .saturating_sub(active_hosts.len());
    let mut new_starts: usize = 0;

    for (host, state) in &classified {
        if !matches!(state, MachineDriftState::Drifted { .. }) {
            continue;
        }
        let Some(spec) = host.spec.as_ref() else {
            continue;
        };

        let is_active = active_set.contains(host.machine.as_str());
        if !is_active {
            if new_starts >= remaining_slots {
                continue;
            }
        } else if planned_count >= policy.max_concurrent_rollouts {
            continue;
        }

        let cordoned = is_cordoned(host.cordon.as_ref());
        if !cordoned {
            let unavailable =
                build_unavailable_set(&classified, &host.machine, &planned_unavailable);
            if let Err(violation) = admit_disruption(budgets, &unavailable, &host.machine) {
                if planned_count == 0 {
                    actions.push(DriftReconcileAction::HaltRollout {
                        reason: RolloutHaltReason::FdbBlocked {
                            host: violation.candidate_host,
                            budget: violation.budget,
                        },
                    });
                }
                break;
            }
        }

        if !host.system_claim_held {
            actions.push(DriftReconcileAction::AcquireDeployClaim {
                machine: host.machine.clone(),
                target_rev: spec.target_rev.clone(),
                spec_generation: spec.spec_generation,
            });
        } else if !cordoned {
            actions.push(DriftReconcileAction::CordonHost {
                machine: host.machine.clone(),
                reason: format!("{ROLLOUT_CORDON_REASON}: {}", spec.target_rev),
            });
        } else if host.active_attempts > 0 {
            actions.push(DriftReconcileAction::WaitDrain {
                machine: host.machine.clone(),
                active_attempts: host.active_attempts,
            });
        } else {
            actions.push(DriftReconcileAction::RunDeploy {
                machine: host.machine.clone(),
                target_rev: spec.target_rev.clone(),
                target_flake_ref: spec.target_flake_ref.clone(),
                spec_generation: spec.spec_generation,
            });
        }

        planned_unavailable.insert(host.machine.clone());
        planned_count = planned_count.saturating_add(1);
        if !is_active {
            new_starts = new_starts.saturating_add(1);
        }
    }

    DriftReconcilePlan {
        actions,
        in_sync_hosts,
        drifted_hosts,
        degraded_hosts,
        unknown_hosts,
    }
}

/// Computes the bounded exponential backoff delay in milliseconds after `failed_attempts`
/// failed cleanup attempts.
///
/// Returns `0` when `failed_attempts == 0` so initial cleanup runs immediately; otherwise returns
/// `min(base_backoff_ms * 2^(failed_attempts - 1), max_backoff_ms)`.
#[must_use]
pub fn finalizer_backoff_ms(policy: &FinalizerBackoffPolicy, failed_attempts: u32) -> u64 {
    if failed_attempts == 0 {
        return 0;
    }
    let shift = failed_attempts.saturating_sub(1).min(31);
    let multiplier = 1_u64.checked_shl(shift).unwrap_or(u64::MAX);
    policy
        .base_backoff_ms
        .saturating_mul(multiplier)
        .min(policy.max_backoff_ms)
}

// r[impl kiln.fleet.reconcile.finalizer_backoff]
// r[impl kiln.fleet.reconcile.stuck_escalation]
/// Purely evaluate all terminating attempts' pending finalizer obligations and plan
/// cleanup executions, backoff waits, or operator stuck escalations.
///
/// Attempts already in [`AttemptLifecyclePhase::FinalizerStuck`] are counted in
/// `stuck_attempts` without being auto-cleared; explicit operator force-clear remains
/// mandatory.
#[must_use]
pub fn plan_finalizer_reconcile(
    finalizers: &BTreeMap<String, FinalizerState>,
    attempt_counts: &BTreeMap<(String, FinalizerKey), (u32, u64)>,
    policy: &FinalizerBackoffPolicy,
    now_ms: u64,
) -> FinalizerReconcilePlan {
    let mut actions = Vec::new();
    let mut terminating_attempts: usize = 0;
    let mut stuck_attempts: usize = 0;

    for (attempt_id, state) in finalizers {
        match &state.phase {
            AttemptLifecyclePhase::Terminating { started_ms, .. } => {
                terminating_attempts = terminating_attempts.saturating_add(1);
                for &key in &state.pending {
                    let (attempts, last_attempt_ms) = attempt_counts
                        .get(&(attempt_id.clone(), key))
                        .copied()
                        .unwrap_or_else(|| {
                            let recorded = state.attempts.get(&key).copied().unwrap_or(0);
                            let fallback_ts = if recorded > 0 { *started_ms } else { 0 };
                            (recorded, fallback_ts)
                        });

                    if attempts >= policy.max_attempts {
                        actions.push(FinalizerReconcileAction::EscalateStuck {
                            attempt_id: attempt_id.clone(),
                            key,
                            reason: format!(
                                "exhausted {attempts}/{} cleanup attempts for {}",
                                policy.max_attempts,
                                key.as_str()
                            ),
                        });
                        continue;
                    }

                    let delay_ms = finalizer_backoff_ms(policy, attempts);
                    let retry_at_ms = last_attempt_ms.saturating_add(delay_ms);
                    if now_ms < retry_at_ms {
                        actions.push(FinalizerReconcileAction::WaitBackoff {
                            attempt_id: attempt_id.clone(),
                            key,
                            retry_at_ms,
                        });
                    } else {
                        let work_item = FinalizerWorkItem {
                            attempt_id: attempt_id.clone(),
                            key,
                            attempt_number: attempts.saturating_add(1),
                            next_retry_after_ms: retry_at_ms,
                        };
                        actions.push(FinalizerReconcileAction::ExecuteCleanup {
                            attempt_id: work_item.attempt_id,
                            key: work_item.key,
                            attempt_number: work_item.attempt_number,
                        });
                    }
                }
            }
            AttemptLifecyclePhase::FinalizerStuck { .. } => {
                stuck_attempts = stuck_attempts.saturating_add(1);
            }
            AttemptLifecyclePhase::Running | AttemptLifecyclePhase::Terminal { .. } => {}
        }
    }

    FinalizerReconcilePlan {
        actions,
        terminating_attempts,
        stuck_attempts,
    }
}

#[cfg(test)]
#[path = "reconciler_tests.rs"]
mod tests;
