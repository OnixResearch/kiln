//! Pure pause/drain, taints/tolerations, and Fleet Disruption Budgets (`no_std + alloc`).

#[cfg(test)]
mod tests;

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
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum PauseState {
    #[default]
    Active,
    Paused {
        reason: alloc::string::String,
        since_ms: u64,
        drain_deadline_ms: u64,
    },
}

/// Enforcement behavior for an untolerated machine taint.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TaintEffect {
    NoSchedule,
    PreferNoSchedule,
    NoExecute,
}

/// Machine-level scheduling constraint paired with an enforcement effect.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct MachineTaint {
    pub key: alloc::string::String,
    pub value: alloc::string::String,
    pub effect: TaintEffect,
}

/// Matching rule used by a [`WorkToleration`] against a [`MachineTaint`].
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub enum TolerationOperator {
    Equal,
    Exists,
}

/// Work-item opt-in allowing placement or continued execution on a tainted machine.
#[derive(
    Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
pub struct WorkToleration {
    pub key: alloc::string::String,
    pub operator: TolerationOperator,
    pub value: Option<alloc::string::String>,
    pub effect: Option<TaintEffect>,
}

/// Outcome of evaluating a machine's pause state and taints against work tolerations.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SchedulingMatch {
    Admit,
    DeferSoft { taint_key: alloc::string::String },
    RejectHard { reason: alloc::string::String },
}

/// Quorum safety guardrail bounding concurrent unavailability across a host group.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FleetDisruptionBudget {
    pub name: alloc::string::String,
    pub hosts: alloc::vec::Vec<alloc::string::String>,
    pub max_unavailable: usize,
}

/// Refusal details returned when a disruption would breach a [`FleetDisruptionBudget`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DisruptionBudgetViolation {
    pub budget: alloc::string::String,
    pub max_unavailable: usize,
    pub unavailable_hosts: alloc::vec::Vec<alloc::string::String>,
    pub candidate_host: alloc::string::String,
}

/// Synthesize deterministic resource-pressure taints from observed utilization percentages.
#[must_use]
pub fn synthesize_pressure_taints(
    cpu_pct: Option<u8>,
    memory_pct: Option<u8>,
    cpu_shed_pct: u8,
    memory_shed_pct: u8,
) -> alloc::vec::Vec<MachineTaint> {
    let mut taints = alloc::vec::Vec::with_capacity(2);
    if let Some(mem) = memory_pct
        && mem >= memory_shed_pct
    {
        taints.push(MachineTaint {
            key: alloc::string::String::from(PRESSURE_TAINT_KEY),
            value: alloc::string::String::from(PRESSURE_MEMORY_VALUE),
            effect: TaintEffect::NoSchedule,
        });
    }
    if let Some(cpu) = cpu_pct
        && cpu >= cpu_shed_pct
    {
        taints.push(MachineTaint {
            key: alloc::string::String::from(PRESSURE_TAINT_KEY),
            value: alloc::string::String::from(PRESSURE_CPU_VALUE),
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
            toleration.key == taint.key && toleration.value.as_deref() == Some(taint.value.as_str())
        }
    }
}

fn is_tolerated(taint: &MachineTaint, tolerations: &[WorkToleration]) -> bool {
    tolerations
        .iter()
        .any(|toleration| toleration_matches(toleration, taint))
}

/// Evaluate whether a machine can accept new work placement given its pause state,
/// active taints, and the work item's tolerations.
// r[impl kiln.fleet.pause.no_schedule]
// r[impl kiln.fleet.taints.match]
#[must_use]
pub fn evaluate_machine_placement(
    pause: &PauseState,
    taints: &[MachineTaint],
    tolerations: &[WorkToleration],
) -> SchedulingMatch {
    if matches!(pause, PauseState::Paused { .. }) {
        return SchedulingMatch::RejectHard {
            reason: alloc::string::String::from("machine_paused"),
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
                    alloc::format!("untolerated_taint:{}", taint.key)
                } else {
                    alloc::format!("untolerated_taint:{}={}", taint.key, taint.value)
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
            taint_key: alloc::string::String::from(taint_key),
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
) -> Option<alloc::string::String> {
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
    already_unavailable: &alloc::collections::BTreeSet<alloc::string::String>,
    candidate_host: &str,
) -> Result<(), DisruptionBudgetViolation> {
    if already_unavailable.contains(candidate_host) {
        return Ok(());
    }

    for budget in budgets {
        if !budget.hosts.iter().any(|host| host == candidate_host) {
            continue;
        }

        let mut seen = alloc::collections::BTreeSet::new();
        let mut unavailable_hosts = alloc::vec::Vec::with_capacity(budget.hosts.len());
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
                candidate_host: alloc::string::String::from(candidate_host),
            });
        }
    }

    Ok(())
}

/// Verify whether a paused machine may be resumed back into active scheduling.
pub const fn can_resume(is_degraded: bool) -> Result<(), &'static str> {
    if is_degraded {
        Err("machine_degraded")
    } else {
        Ok(())
    }
}
