//! Pure, single-source-of-truth Cairn DAG Slurm launchability evaluation.
//!
//! Shared across the coordinator (`kiln-fleet`), web cockpit (`kiln-web-service`),
//! terminal cockpit (`kiln-cli`), and desktop GUI (`kiln-cockpit-gui`) so no UI
//! surface can offer or dispatch a live Slurm Cairn DAG launch that the
//! coordinator would reject as empty, archived, cyclic, or already completed.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec::Vec;

/// Minimal projection of a Cairn change needed to evaluate live Slurm DAG launchability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CairnLaunchCandidate<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub archived: bool,
    pub task_done: u32,
    pub task_total: u32,
    pub depends_on: &'a [String],
}

/// Deterministic launchability verdict for a live (`dry_run == false`) Slurm Cairn DAG request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CairnDagLaunchability {
    /// At least one active node in the selected DAG subgraph still has incomplete tasks.
    Launchable {
        launchable_nodes: usize,
        total_active_nodes: usize,
    },
    /// No repository was selected.
    RepositoryEmpty,
    /// Repository has no active (non-archived) Cairn changes.
    NoActiveChanges,
    /// Selected `root_change_id` does not match any active or archived change in the repository.
    RootNotFound,
    /// Selected `root_change_id` is already archived.
    RootArchived,
    /// Every active change in the selected DAG subgraph already has 100% completed tasks.
    AllTasksCompleted { active_nodes: usize },
    /// Active dependency graph in the selected subgraph contains a cycle.
    DependencyCycle,
}

impl CairnDagLaunchability {
    /// True only when a live (`dry_run == false`) launch would submit at least one Slurm job.
    #[must_use]
    pub const fn is_launchable(self) -> bool {
        matches!(self, Self::Launchable { .. })
    }

    /// Number of incomplete active nodes that a live launch would submit (`0` when blocked).
    #[must_use]
    pub const fn launchable_nodes(self) -> usize {
        match self {
            Self::Launchable {
                launchable_nodes, ..
            } => launchable_nodes,
            _ => 0,
        }
    }

    /// Human-readable reason explaining why live launch is blocked (`None` when launchable).
    #[must_use]
    pub const fn block_reason(self) -> Option<&'static str> {
        match self {
            Self::Launchable { .. } => None,
            Self::RepositoryEmpty => Some("Select an enrolled repository before launching."),
            Self::NoActiveChanges => Some("Repository has no active Cairn changes to launch."),
            Self::RootNotFound => Some("Selected Cairn change was not found in active changes."),
            Self::RootArchived => Some("Selected Cairn change is archived and cannot be launched."),
            Self::AllTasksCompleted { .. } => Some(
                "All active Cairn tasks in this selection are already complete — archive instead.",
            ),
            Self::DependencyCycle => {
                Some("Active Cairn dependencies form a cycle; break the cycle before launching.")
            }
        }
    }

    /// Compact uppercase badge label for cockpit UI headers and action bars.
    #[must_use]
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Launchable { .. } => "LAUNCHABLE",
            Self::RepositoryEmpty => "NO REPO",
            Self::NoActiveChanges => "NO ACTIVE CHANGES",
            Self::RootNotFound => "ROOT NOT FOUND",
            Self::RootArchived => "ARCHIVED",
            Self::AllTasksCompleted { .. } => "ALL TASKS DONE",
            Self::DependencyCycle => "DEPENDENCY CYCLE",
        }
    }
}

/// True when an active Cairn change has a non-empty task checklist with every
/// task already checked off (`task_total > 0 && task_done >= task_total`).
#[must_use]
pub const fn cairn_change_tasks_complete(task_done: u32, task_total: u32) -> bool {
    task_total > 0 && task_done >= task_total
}

/// Pure auto-import eligibility predicate for Cairn changes into `WorkLedger`.
///
/// Rejects archived changes, proposal-only drafts, and changes whose task
/// checklist is already 100% completed (`cairn_change_tasks_complete`).
#[must_use]
pub const fn is_cairn_change_eligible_for_import(
    stage: crate::wire_types::CairnStage,
    task_done: u32,
    task_total: u32,
    include_incomplete: bool,
) -> bool {
    if cairn_change_tasks_complete(task_done, task_total) {
        return false;
    }
    match stage {
        crate::wire_types::CairnStage::Ready => true,
        crate::wire_types::CairnStage::Tasks | crate::wire_types::CairnStage::Design => {
            include_incomplete
        }
        crate::wire_types::CairnStage::Proposal | crate::wire_types::CairnStage::Archived => false,
    }
}

/// Evaluate whether a live Slurm Cairn DAG launch for `repository` (optionally
/// scoped to `root_change_id` and its transitive active `depends_on` ancestors)
/// is valid and has at least one incomplete node to submit.
#[must_use]
pub fn evaluate_cairn_dag_launchability(
    candidates: &[CairnLaunchCandidate<'_>],
    repository: &str,
    root_change_id: Option<&str>,
) -> CairnDagLaunchability {
    let repo = repository.trim();
    if repo.is_empty() {
        return CairnDagLaunchability::RepositoryEmpty;
    }

    let mut active: BTreeMap<&str, CairnLaunchCandidate<'_>> = BTreeMap::new();
    let mut archived: BTreeSet<&str> = BTreeSet::new();
    for candidate in candidates {
        if !candidate.repository.trim().eq_ignore_ascii_case(repo) {
            continue;
        }
        if candidate.archived {
            archived.insert(candidate.change_id);
        } else {
            active.insert(candidate.change_id, *candidate);
        }
    }

    let included: BTreeSet<&str> =
        if let Some(root) = root_change_id.map(str::trim).filter(|s| !s.is_empty()) {
            let Some((&root_key, _)) = active.get_key_value(root) else {
                return if archived.contains(root) {
                    CairnDagLaunchability::RootArchived
                } else {
                    CairnDagLaunchability::RootNotFound
                };
            };
            let mut visited = BTreeSet::new();
            let mut queue = VecDeque::new();
            visited.insert(root_key);
            queue.push_back(root_key);
            while let Some(curr) = queue.pop_front() {
                if let Some(node) = active.get(curr) {
                    for dep in node.depends_on {
                        if let Some((&dep_key, _)) = active.get_key_value(dep.as_str())
                            && visited.insert(dep_key)
                        {
                            queue.push_back(dep_key);
                        }
                    }
                }
            }
            visited
        } else {
            if active.is_empty() {
                return CairnDagLaunchability::NoActiveChanges;
            }
            active.keys().copied().collect()
        };

    // Detect dependency cycles via Kahn's algorithm (matching `plan_cairn_dag_order`).
    let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &id in &included {
        in_degree.insert(id, 0);
        dependents.insert(id, Vec::new());
    }
    for &id in &included {
        let Some(node) = active.get(id) else {
            continue;
        };
        let mut unique_parents: BTreeSet<&str> = BTreeSet::new();
        for dep in node.depends_on {
            if let Some(&dep_key) = included.get(dep.as_str()) {
                unique_parents.insert(dep_key);
            }
        }
        if let Some(deg) = in_degree.get_mut(id) {
            *deg = unique_parents.len();
        }
        for parent in unique_parents {
            if let Some(children) = dependents.get_mut(parent) {
                children.push(id);
            }
        }
    }

    let mut ready: BTreeSet<&str> = in_degree
        .iter()
        .filter_map(|(&id, &deg)| (deg == 0).then_some(id))
        .collect();
    let mut processed = 0usize;
    while let Some(next) = ready.pop_first() {
        processed = processed.saturating_add(1);
        if let Some(children) = dependents.get(next) {
            for &child in children {
                if let Some(deg) = in_degree.get_mut(child) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(child);
                    }
                }
            }
        }
    }
    if processed != included.len() {
        return CairnDagLaunchability::DependencyCycle;
    }

    let launchable_nodes = included
        .iter()
        .filter_map(|id| active.get(id))
        .filter(|node| !cairn_change_tasks_complete(node.task_done, node.task_total))
        .count();

    if launchable_nodes == 0 {
        CairnDagLaunchability::AllTasksCompleted {
            active_nodes: included.len(),
        }
    } else {
        CairnDagLaunchability::Launchable {
            launchable_nodes,
            total_active_nodes: included.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;

    #[test]
    fn evaluates_launchable_completed_archived_missing_and_cyclic_dags() {
        let no_deps: Vec<String> = Vec::new();
        let dep_base = vec!["todo-base".to_string()];
        let dep_a = vec!["cyc-a".to_string()];
        let dep_b = vec!["cyc-b".to_string()];

        let candidates = vec![
            CairnLaunchCandidate {
                repository: "onixcomputer/onix-core",
                change_id: "done-standalone",
                archived: false,
                task_done: 60,
                task_total: 60,
                depends_on: &no_deps,
            },
            CairnLaunchCandidate {
                repository: "onixcomputer/onix-core",
                change_id: "todo-base",
                archived: false,
                task_done: 2,
                task_total: 5,
                depends_on: &no_deps,
            },
            CairnLaunchCandidate {
                repository: "onixcomputer/onix-core",
                change_id: "done-with-todo-dep",
                archived: false,
                task_done: 4,
                task_total: 4,
                depends_on: &dep_base,
            },
            CairnLaunchCandidate {
                repository: "onixcomputer/onix-core",
                change_id: "archived-change",
                archived: true,
                task_done: 0,
                task_total: 3,
                depends_on: &no_deps,
            },
            CairnLaunchCandidate {
                repository: "onixresearch/all-done",
                change_id: "only-done",
                archived: false,
                task_done: 5,
                task_total: 5,
                depends_on: &no_deps,
            },
            CairnLaunchCandidate {
                repository: "onixresearch/cyclic",
                change_id: "cyc-a",
                archived: false,
                task_done: 0,
                task_total: 2,
                depends_on: &dep_b,
            },
            CairnLaunchCandidate {
                repository: "onixresearch/cyclic",
                change_id: "cyc-b",
                archived: false,
                task_done: 0,
                task_total: 2,
                depends_on: &dep_a,
            },
        ];

        assert_eq!(
            evaluate_cairn_dag_launchability(&candidates, "", None),
            CairnDagLaunchability::RepositoryEmpty
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(&candidates, "onixresearch/empty", None),
            CairnDagLaunchability::NoActiveChanges
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(
                &candidates,
                "onixcomputer/onix-core",
                Some("done-standalone"),
            ),
            CairnDagLaunchability::AllTasksCompleted { active_nodes: 1 }
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(
                &candidates,
                "onixcomputer/onix-core",
                Some("done-with-todo-dep"),
            ),
            CairnDagLaunchability::Launchable {
                launchable_nodes: 1,
                total_active_nodes: 2,
            }
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(
                &candidates,
                "onixcomputer/onix-core",
                Some("archived-change"),
            ),
            CairnDagLaunchability::RootArchived
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(
                &candidates,
                "onixcomputer/onix-core",
                Some("does-not-exist"),
            ),
            CairnDagLaunchability::RootNotFound
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(&candidates, "onixresearch/all-done", None),
            CairnDagLaunchability::AllTasksCompleted { active_nodes: 1 }
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(&candidates, "onixresearch/cyclic", None),
            CairnDagLaunchability::DependencyCycle
        );
        assert_eq!(
            evaluate_cairn_dag_launchability(&candidates, "onixresearch/cyclic", Some("cyc-a")),
            CairnDagLaunchability::DependencyCycle
        );
    }
}
