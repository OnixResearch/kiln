//! Pure deterministic BLAKE3 identities, agent allowlist validation, and Kahn
//! topological ordering over active Cairn changes.

/// Deterministic BLAKE3 identity seed for an auto-imported Cairn change.
#[must_use]
pub fn deterministic_cairn_auto_import_id(repository: &str, change_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(super::consts::CAIRN_AUTO_IMPORT_DOMAIN.as_bytes());
    hasher.update(b"\0");
    hasher.update(repository.to_ascii_lowercase().as_bytes());
    hasher.update(b"\0");
    hasher.update(change_id.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Deterministic BLAKE3 wave identifier (`"cdw-" + 16 hex chars`) for a Slurm Cairn DAG launch.
#[must_use]
pub fn deterministic_cairn_wave_id(
    repository: &str,
    agent_kind: &str,
    ordered_change_ids: &[String],
    now_ms: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(super::consts::SLURM_CAIRN_WAVE_DOMAIN.as_bytes());
    hasher.update(b"\0");
    hasher.update(repository.to_ascii_lowercase().as_bytes());
    hasher.update(b"\0");
    hasher.update(agent_kind.as_bytes());
    hasher.update(&now_ms.to_be_bytes());
    for id in ordered_change_ids {
        hasher.update(b"\0");
        hasher.update(id.as_bytes());
    }
    let hex = hasher.finalize().to_hex();
    let prefix: String = hex
        .as_str()
        .chars()
        .take(super::consts::WAVE_ID_HEX_CHARS)
        .collect();
    format!("cdw-{prefix}")
}

/// Validate and normalize an allowlisted coding agent kind (`omp`, `claude`, `codex`, `agy`).
///
/// # Errors
/// Returns [`super::fault::CairnDagError::InvalidInput`] for any unknown or arbitrary command name.
pub fn validate_cairn_agent_kind(
    raw: Option<&str>,
) -> Result<&'static str, super::fault::CairnDagError> {
    let candidate = raw
        .unwrap_or(super::consts::DEFAULT_CAIRN_DAG_AGENT_KIND)
        .trim();
    for allowed in super::consts::ALLOWED_CAIRN_AGENT_KINDS {
        if candidate.eq_ignore_ascii_case(allowed) {
            return Ok(allowed);
        }
    }
    Err(super::fault::CairnDagError::InvalidInput {
        code: "cairn_dag_agent_invalid",
        message: format!(
            "agent_kind {candidate:?} is not allowlisted (expected one of: {})",
            super::consts::ALLOWED_CAIRN_AGENT_KINDS.join(", ")
        ),
    })
}

/// Pure deterministic Kahn topological planner over active Cairn changes.
///
/// - Filters out archived changes (`archived == true`).
/// - When `root_change_id` is `Some(root)`, validates `root`, fails cleanly with
///   [`super::fault::CairnDagError::NotFound`] if missing, and restricts the plan to `root`
///   plus its transitive active prerequisites.
/// - Orders nodes deterministically with lexicographical tie-breaking on
///   `change_id` so every prerequisite appears strictly before its dependents.
/// - Rejects dependency cycles fail-closed with [`super::fault::CairnDagError::Conflict`]
///   naming every remaining cycle member.
///
/// # Errors
/// Returns `InvalidInput` for a malformed `root_change_id`, `NotFound` if
/// `root_change_id` is absent from active changes, or `Conflict` on a cycle.
pub fn plan_cairn_dag_order(
    changes: &[crate::cairn_lifecycle::CairnChangeSummary],
    root_change_id: Option<&str>,
) -> Result<Vec<crate::cairn_lifecycle::CairnChangeSummary>, super::fault::CairnDagError> {
    let active = collect_active_changes(changes)?;
    let included = match root_change_id {
        Some(raw_root) => collect_reachable_ids(&active, raw_root)?,
        None => active.keys().cloned().collect(),
    };
    let (in_degree, dependents) = build_in_degree_tables(&active, &included);
    kahn_sort(&active, &included, in_degree, &dependents)
}

fn collect_active_changes(
    changes: &[crate::cairn_lifecycle::CairnChangeSummary],
) -> Result<
    std::collections::BTreeMap<String, &crate::cairn_lifecycle::CairnChangeSummary>,
    super::fault::CairnDagError,
> {
    let mut active = std::collections::BTreeMap::new();
    for change in changes {
        if !change.archived {
            if active.len() >= super::consts::MAX_DAG_NODES {
                return Err(super::fault::CairnDagError::InvalidInput {
                    code: "cairn_dag_limit_exceeded",
                    message: format!(
                        "active cairn changes exceed maximum bound of {}",
                        super::consts::MAX_DAG_NODES
                    ),
                });
            }
            active.insert(change.change_id.clone(), change);
        }
    }
    Ok(active)
}

fn collect_reachable_ids(
    active: &std::collections::BTreeMap<String, &crate::cairn_lifecycle::CairnChangeSummary>,
    raw_root: &str,
) -> Result<std::collections::BTreeSet<String>, super::fault::CairnDagError> {
    let root = crate::cairn_lifecycle::validate_change_id(raw_root).map_err(|msg| {
        super::fault::CairnDagError::InvalidInput {
            code: "cairn_dag_root_invalid",
            message: msg,
        }
    })?;
    if !active.contains_key(&root) {
        return Err(super::fault::CairnDagError::NotFound {
            code: "cairn_dag_root_not_found",
            message: format!("active cairn change `{root}` was not found"),
        });
    }
    let mut reachable = std::collections::BTreeSet::new();
    let mut queue = std::collections::VecDeque::new();
    reachable.insert(root.clone());
    queue.push_back(root);
    while let Some(current) = queue.pop_front() {
        if let Some(summary) = active.get(&current) {
            for dep in &summary.depends_on {
                if reachable.len() >= super::consts::MAX_DAG_NODES {
                    break;
                }
                if active.contains_key(dep) && reachable.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
    }
    Ok(reachable)
}

type DegreeTables = (
    std::collections::BTreeMap<String, usize>,
    std::collections::BTreeMap<String, Vec<String>>,
);

fn build_in_degree_tables(
    active: &std::collections::BTreeMap<String, &crate::cairn_lifecycle::CairnChangeSummary>,
    included: &std::collections::BTreeSet<String>,
) -> DegreeTables {
    let mut in_degree: std::collections::BTreeMap<String, usize> = included
        .iter()
        .take(super::consts::MAX_DAG_NODES)
        .map(|id| (id.clone(), 0))
        .collect();
    let mut dependents: std::collections::BTreeMap<String, Vec<String>> = included
        .iter()
        .take(super::consts::MAX_DAG_NODES)
        .map(|id| (id.clone(), Vec::new()))
        .collect();
    for id in included {
        let Some(summary) = active.get(id) else {
            continue;
        };
        let mut unique_parents = std::collections::BTreeSet::new();
        for dep in &summary.depends_on {
            if unique_parents.len() >= super::consts::MAX_DAG_NODES {
                break;
            }
            if included.contains(dep) {
                unique_parents.insert(dep.clone());
            }
        }
        if let Some(deg) = in_degree.get_mut(id) {
            *deg = unique_parents.len();
        }
        for parent in unique_parents {
            if let Some(children) = dependents.get_mut(&parent)
                && children.len() < super::consts::MAX_DAG_NODES
            {
                children.push(id.clone());
            }
        }
    }
    (in_degree, dependents)
}

fn kahn_sort(
    active: &std::collections::BTreeMap<String, &crate::cairn_lifecycle::CairnChangeSummary>,
    included: &std::collections::BTreeSet<String>,
    mut in_degree: std::collections::BTreeMap<String, usize>,
    dependents: &std::collections::BTreeMap<String, Vec<String>>,
) -> Result<Vec<crate::cairn_lifecycle::CairnChangeSummary>, super::fault::CairnDagError> {
    let mut ready: std::collections::BTreeSet<String> = in_degree
        .iter()
        .filter_map(|(id, deg)| (*deg == 0).then_some(id.clone()))
        .collect();
    let mut ordered = Vec::with_capacity(included.len());
    while let Some(next_id) = ready.pop_first() {
        if ordered.len() >= super::consts::MAX_DAG_NODES {
            break;
        }
        if let Some(summary) = active.get(&next_id) {
            ordered.push((*summary).clone());
        }
        if let Some(children) = dependents.get(&next_id) {
            for child in children {
                if let Some(deg) = in_degree.get_mut(child) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 && ready.len() < super::consts::MAX_DAG_NODES {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }
    if ordered.len() < included.len() {
        let cycle_members: Vec<String> = in_degree
            .into_iter()
            .filter_map(|(id, deg)| (deg > 0).then_some(id))
            .collect();
        return Err(super::fault::CairnDagError::Conflict {
            code: "cairn_dag_cycle",
            message: format!(
                "dependency cycle detected among cairn changes: {}",
                cycle_members.join(", ")
            ),
        });
    }
    Ok(ordered)
}
