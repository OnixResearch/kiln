/// Maximum number of hosts accepted in one dependency-ordered rollout wave graph.
pub const MAX_ROLLOUT_WAVE_HOSTS: usize = 256;
/// Maximum number of explicit ordering dependencies accepted for one host.
pub const MAX_ROLLOUT_HOST_DEPS: usize = 32;

/// Host node with explicit prerequisite rollout ordering edges.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RolloutWaveNode {
    pub machine: alloc::string::String,
    #[serde(default = "crate::support::vec")]
    pub depends_on: alloc::vec::Vec<alloc::string::String>,
}

/// Deterministic validation failure for dependency-ordered rollout waves.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutWaveError {
    GraphTooLarge,
    TooManyDependencies {
        machine: alloc::string::String,
    },
    InvalidHost {
        machine: alloc::string::String,
    },
    DuplicateHost {
        machine: alloc::string::String,
    },
    UnknownDependency {
        machine: alloc::string::String,
        dependency: alloc::string::String,
    },
    CyclicDependency {
        hosts: alloc::vec::Vec<alloc::string::String>,
    },
}

impl core::fmt::Display for RolloutWaveError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::GraphTooLarge => write!(
                f,
                "rollout wave graph exceeds {MAX_ROLLOUT_WAVE_HOSTS} hosts"
            ),
            Self::TooManyDependencies { machine } => write!(
                f,
                "rollout host {machine} exceeds {MAX_ROLLOUT_HOST_DEPS} dependencies"
            ),
            Self::InvalidHost { machine } => write!(f, "invalid rollout host label: {machine:?}"),
            Self::DuplicateHost { machine } => write!(f, "duplicate rollout host: {machine}"),
            Self::UnknownDependency {
                machine,
                dependency,
            } => write!(
                f,
                "rollout host {machine} depends on unknown host {dependency}"
            ),
            Self::CyclicDependency { hosts } => {
                write!(f, "cyclic rollout dependency across hosts: {hosts:?}")
            }
        }
    }
}

impl core::error::Error for RolloutWaveError {}

/// Ordered rollout waves plus the next bounded [`super::DriftReconcilePlan`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OrderedRolloutWavePlan {
    pub waves: alloc::vec::Vec<alloc::vec::Vec<alloc::string::String>>,
    pub blocked_hosts: alloc::vec::Vec<alloc::string::String>,
    pub next_plan: super::DriftReconcilePlan,
}

type DepMap = alloc::collections::BTreeMap<
    alloc::string::String,
    alloc::collections::BTreeSet<alloc::string::String>,
>;

fn validate_wave_nodes(nodes: &[RolloutWaveNode]) -> Result<DepMap, RolloutWaveError> {
    if nodes.len() > MAX_ROLLOUT_WAVE_HOSTS {
        return Err(RolloutWaveError::GraphTooLarge);
    }

    let mut deps_by_host: DepMap = alloc::collections::BTreeMap::new();
    for node in nodes {
        if !crate::support::bounded_line(&node.machine, super::step::one::MAX_ROLLOUT_TEXT_BYTES) {
            return Err(RolloutWaveError::InvalidHost {
                machine: node.machine.clone(),
            });
        }
        if node.depends_on.len() > MAX_ROLLOUT_HOST_DEPS {
            return Err(RolloutWaveError::TooManyDependencies {
                machine: node.machine.clone(),
            });
        }
        if deps_by_host.contains_key(&node.machine) {
            return Err(RolloutWaveError::DuplicateHost {
                machine: node.machine.clone(),
            });
        }
        let mut dep_set = alloc::collections::BTreeSet::new();
        for dep in &node.depends_on {
            if !crate::support::bounded_line(dep, super::step::one::MAX_ROLLOUT_TEXT_BYTES) {
                return Err(RolloutWaveError::InvalidHost {
                    machine: dep.clone(),
                });
            }
            if dep_set.len() < MAX_ROLLOUT_HOST_DEPS {
                dep_set.insert(dep.clone());
            }
        }
        if deps_by_host.len() < MAX_ROLLOUT_WAVE_HOSTS {
            deps_by_host.insert(node.machine.clone(), dep_set);
        }
    }
    Ok(deps_by_host)
}

type EdgeMaps = (
    alloc::collections::BTreeMap<alloc::string::String, alloc::vec::Vec<alloc::string::String>>,
    alloc::collections::BTreeMap<alloc::string::String, usize>,
);

fn build_wave_edges(deps_by_host: &DepMap) -> Result<EdgeMaps, RolloutWaveError> {
    let mut dependents: alloc::collections::BTreeMap<
        alloc::string::String,
        alloc::vec::Vec<alloc::string::String>,
    > = deps_by_host
        .keys()
        .map(|h| (h.clone(), alloc::vec::Vec::new()))
        .collect();
    let in_degree: alloc::collections::BTreeMap<alloc::string::String, usize> = deps_by_host
        .iter()
        .map(|(host, deps)| (host.clone(), deps.len()))
        .collect();

    for (host, deps) in deps_by_host {
        for dep in deps {
            if !deps_by_host.contains_key(dep) {
                return Err(RolloutWaveError::UnknownDependency {
                    machine: host.clone(),
                    dependency: dep.clone(),
                });
            }
            if dep == host {
                return Err(RolloutWaveError::CyclicDependency {
                    hosts: alloc::vec![host.clone()],
                });
            }
            if let Some(children) = dependents.get_mut(dep)
                && children.len() < MAX_ROLLOUT_WAVE_HOSTS
            {
                children.push(host.clone());
            }
        }
    }
    Ok((dependents, in_degree))
}

// r[impl kiln.eco.core.execution_graph.cycle]
/// Compute deterministic topological rollout waves from host ordering edges.
pub fn compute_rollout_waves(
    nodes: &[RolloutWaveNode],
) -> Result<alloc::vec::Vec<alloc::vec::Vec<alloc::string::String>>, RolloutWaveError> {
    let deps_by_host = validate_wave_nodes(nodes)?;
    let (dependents, mut in_degree) = build_wave_edges(&deps_by_host)?;

    let mut waves: alloc::vec::Vec<alloc::vec::Vec<alloc::string::String>> =
        alloc::vec::Vec::with_capacity(deps_by_host.len());
    let mut scheduled: usize = 0;

    loop {
        let ready: alloc::vec::Vec<alloc::string::String> = in_degree
            .iter()
            .filter(|&(_, deg)| *deg == 0)
            .map(|(host, _)| host.clone())
            .collect();
        if ready.is_empty() {
            break;
        }
        for host in &ready {
            in_degree.remove(host);
            if let Some(children) = dependents.get(host) {
                for child in children {
                    if let Some(deg) = in_degree.get_mut(child) {
                        *deg = deg.saturating_sub(1);
                    }
                }
            }
        }
        scheduled = scheduled.saturating_add(ready.len());
        waves.push(ready);
    }

    if scheduled != deps_by_host.len() {
        let cycle_hosts: alloc::vec::Vec<alloc::string::String> =
            in_degree.keys().cloned().collect();
        return Err(RolloutWaveError::CyclicDependency { hosts: cycle_hosts });
    }

    Ok(waves)
}

// r[impl kiln.eco.core.execution_graph.waves]
/// Plan the next bounded rolling deployment wave while enforcing host ordering edges.
pub fn plan_ordered_rollout_waves(
    nodes: &[RolloutWaveNode],
    hosts: &[super::HostReconcileInput],
    budgets: &[crate::scheduling::FleetDisruptionBudget],
    policy: &super::RolloutPolicy,
    now_ms: u64,
) -> Result<OrderedRolloutWavePlan, RolloutWaveError> {
    let waves = compute_rollout_waves(nodes)?;
    let dep_map: alloc::collections::BTreeMap<&str, alloc::vec::Vec<&str>> = nodes
        .iter()
        .map(|node| {
            (
                node.machine.as_str(),
                node.depends_on
                    .iter()
                    .map(alloc::string::String::as_str)
                    .collect(),
            )
        })
        .collect();

    let baseline = super::plan_drift_reconcile(hosts, budgets, policy, now_ms);
    if policy.halt_on_any_degraded && !baseline.degraded_hosts.is_empty() {
        return Ok(OrderedRolloutWavePlan {
            waves,
            blocked_hosts: alloc::vec::Vec::new(),
            next_plan: baseline,
        });
    }

    let in_sync_set: alloc::collections::BTreeSet<&str> = baseline
        .in_sync_hosts
        .iter()
        .map(alloc::string::String::as_str)
        .collect();
    let drifted_set: alloc::collections::BTreeSet<&str> = baseline
        .drifted_hosts
        .iter()
        .map(alloc::string::String::as_str)
        .collect();

    let blocked_set: alloc::collections::BTreeSet<alloc::string::String> = baseline
        .drifted_hosts
        .iter()
        .filter(|host| {
            dep_map
                .get(host.as_str())
                .is_some_and(|deps| deps.iter().any(|dep| !in_sync_set.contains(dep)))
        })
        .cloned()
        .collect();

    let gated_hosts: alloc::vec::Vec<super::HostReconcileInput> = hosts
        .iter()
        .map(|host| {
            if blocked_set.contains(&host.machine) && drifted_set.contains(host.machine.as_str()) {
                let mut masked = host.clone();
                masked.spec = None;
                masked
            } else {
                host.clone()
            }
        })
        .collect();

    let mut next_plan = super::plan_drift_reconcile(&gated_hosts, budgets, policy, now_ms);
    next_plan.in_sync_hosts = baseline.in_sync_hosts;
    next_plan.drifted_hosts = baseline.drifted_hosts;
    next_plan.degraded_hosts = baseline.degraded_hosts;
    next_plan.unknown_hosts = baseline.unknown_hosts;

    Ok(OrderedRolloutWavePlan {
        waves,
        blocked_hosts: blocked_set.into_iter().collect(),
        next_plan,
    })
}
