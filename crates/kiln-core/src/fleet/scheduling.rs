//! Pure cordon/drain, taints/tolerations, and Fleet Disruption Budgets (`no_std + alloc`).

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

/// Default CPU utilization percentage at or above which soft pressure shedding triggers.
pub const DEFAULT_CPU_SHED_PCT: u8 = 90;

/// Default memory utilization percentage at or above which hard pressure shedding triggers.
pub const DEFAULT_MEMORY_SHED_PCT: u8 = 90;

/// Default drain grace window before active attempts exceed deadline, in milliseconds.
pub const DEFAULT_DRAIN_TIMEOUT_MS: u64 = 300_000;

const PRESSURE_TAINT_KEY: &str = "pressure";
const PRESSURE_CPU_VALUE: &str = "cpu";
const PRESSURE_MEMORY_VALUE: &str = "memory";

/// Scheduling availability state for a fleet machine.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum CordonState {
    #[default]
    Active,
    Cordoned {
        reason: String,
        since_ms: u64,
        drain_deadline_ms: u64,
    },
}

/// Enforcement behavior for an untolerated machine taint.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum TaintEffect {
    NoSchedule,
    PreferNoSchedule,
    NoExecute,
}

/// Machine-level scheduling constraint paired with an enforcement effect.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct MachineTaint {
    pub key: String,
    pub value: String,
    pub effect: TaintEffect,
}

/// Matching rule used by a [`WorkToleration`] against a [`MachineTaint`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub enum TolerationOperator {
    Equal,
    Exists,
}

/// Work-item opt-in allowing placement or continued execution on a tainted machine.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct WorkToleration {
    pub key: String,
    pub operator: TolerationOperator,
    pub value: Option<String>,
    pub effect: Option<TaintEffect>,
}

/// Outcome of evaluating a machine's cordon state and taints against work tolerations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SchedulingMatch {
    Admit,
    DeferSoft { taint_key: String },
    RejectHard { reason: String },
}

/// Quorum safety guardrail bounding concurrent unavailability across a host group.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetDisruptionBudget {
    pub name: String,
    pub hosts: Vec<String>,
    pub max_unavailable: usize,
}

/// Refusal details returned when a disruption would breach a [`FleetDisruptionBudget`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DisruptionBudgetViolation {
    pub budget: String,
    pub max_unavailable: usize,
    pub unavailable_hosts: Vec<String>,
    pub candidate_host: String,
}

/// Synthesize deterministic resource-pressure taints from observed utilization percentages.
#[must_use]
pub fn synthesize_pressure_taints(
    cpu_pct: Option<u8>,
    memory_pct: Option<u8>,
    cpu_shed_pct: u8,
    memory_shed_pct: u8,
) -> Vec<MachineTaint> {
    let mut taints = Vec::new();
    if let Some(mem) = memory_pct
        && mem >= memory_shed_pct
    {
        taints.push(MachineTaint {
            key: String::from(PRESSURE_TAINT_KEY),
            value: String::from(PRESSURE_MEMORY_VALUE),
            effect: TaintEffect::NoSchedule,
        });
    }
    if let Some(cpu) = cpu_pct
        && cpu >= cpu_shed_pct
    {
        taints.push(MachineTaint {
            key: String::from(PRESSURE_TAINT_KEY),
            value: String::from(PRESSURE_CPU_VALUE),
            effect: TaintEffect::PreferNoSchedule,
        });
    }
    taints
}

fn toleration_matches(toleration: &WorkToleration, taint: &MachineTaint) -> bool {
    if let Some(effect) = toleration.effect
        && effect != taint.effect
    {
        return false;
    }

    match toleration.operator {
        TolerationOperator::Exists => {
            if toleration.key.is_empty() && toleration.value.is_none() {
                true
            } else {
                toleration.key == taint.key
            }
        }
        TolerationOperator::Equal => {
            toleration.key == taint.key
                && toleration.value.as_deref() == Some(taint.value.as_str())
        }
    }
}

fn is_tolerated(taint: &MachineTaint, tolerations: &[WorkToleration]) -> bool {
    tolerations
        .iter()
        .any(|toleration| toleration_matches(toleration, taint))
}

/// Evaluate whether a machine can accept new work placement given its cordon state,
/// active taints, and the work item's tolerations.
// r[impl kiln.fleet.cordon.no_schedule]
// r[impl kiln.fleet.taints.match]
#[must_use]
pub fn evaluate_machine_placement(
    cordon: &CordonState,
    taints: &[MachineTaint],
    tolerations: &[WorkToleration],
) -> SchedulingMatch {
    if matches!(cordon, CordonState::Cordoned { .. }) {
        return SchedulingMatch::RejectHard {
            reason: String::from("machine_cordoned"),
        };
    }

    let mut first_soft_taint: Option<&str> = None;
    for taint in taints {
        if is_tolerated(taint, tolerations) {
            continue;
        }
        match taint.effect {
            TaintEffect::NoSchedule | TaintEffect::NoExecute => {
                let reason = if taint.value.is_empty() {
                    format!("untolerated_taint:{}", taint.key)
                } else {
                    format!("untolerated_taint:{}={}", taint.key, taint.value)
                };
                return SchedulingMatch::RejectHard { reason };
            }
            TaintEffect::PreferNoSchedule => {
                if first_soft_taint.is_none() {
                    first_soft_taint = Some(taint.key.as_str());
                }
            }
        }
    }

    match first_soft_taint {
        Some(taint_key) => SchedulingMatch::DeferSoft {
            taint_key: String::from(taint_key),
        },
        None => SchedulingMatch::Admit,
    }
}

/// Return the first untolerated `NoExecute` taint key that requires evicting a running attempt.
// r[impl kiln.fleet.taints.match]
#[must_use]
pub fn should_evict_running_attempt(
    taints: &[MachineTaint],
    tolerations: &[WorkToleration],
) -> Option<String> {
    taints
        .iter()
        .find(|taint| taint.effect == TaintEffect::NoExecute && !is_tolerated(taint, tolerations))
        .map(|taint| taint.key.clone())
}

/// Check whether disrupting `candidate_host` satisfies every applicable [`FleetDisruptionBudget`].
///
/// Disrupting a host that is already recorded in `already_unavailable` is idempotent and admitted.
// r[impl kiln.fleet.fdb.admit]
pub fn admit_disruption(
    budgets: &[FleetDisruptionBudget],
    already_unavailable: &BTreeSet<String>,
    candidate_host: &str,
) -> Result<(), DisruptionBudgetViolation> {
    if already_unavailable.contains(candidate_host) {
        return Ok(());
    }

    for budget in budgets {
        if !budget.hosts.iter().any(|host| host == candidate_host) {
            continue;
        }

        let mut seen = BTreeSet::new();
        let mut unavailable_hosts = Vec::new();
        for host in &budget.hosts {
            if already_unavailable.contains(host.as_str()) && seen.insert(host.as_str()) {
                unavailable_hosts.push(host.clone());
            }
        }

        if unavailable_hosts.len() >= budget.max_unavailable {
            return Err(DisruptionBudgetViolation {
                budget: budget.name.clone(),
                max_unavailable: budget.max_unavailable,
                unavailable_hosts,
                candidate_host: String::from(candidate_host),
            });
        }
    }

    Ok(())
}

/// Verify whether a cordoned machine may be uncordoned back into active scheduling.
pub const fn can_uncordon(is_degraded: bool) -> Result<(), &'static str> {
    if is_degraded {
        Err("machine_degraded")
    } else {
        Ok(())
    }
}

#[cfg(test)]
#[path = "scheduling_tests.rs"]
mod scheduling_tests;
