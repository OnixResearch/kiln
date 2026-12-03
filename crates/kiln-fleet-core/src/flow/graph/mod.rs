//! Pure, single-source-of-truth Cairn DAG Slurm launchability evaluation.
//!
//! Shared across the coordinator (`kiln-fleet`), web cockpit (`kiln-web-service`),
//! terminal cockpit (`kiln-cli`), and desktop GUI (`kiln-cockpit-gui`) so no UI
//! surface can offer or dispatch a live Slurm Cairn DAG launch that the
//! coordinator would reject as empty, archived, cyclic, or already completed.

mod eval;
#[cfg(test)]
mod tests;

pub use eval::evaluate_cairn_dag_launchability;

/// Minimal projection of a Cairn change needed to evaluate live Slurm DAG launchability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CairnLaunchCandidate<'a> {
    pub repository: &'a str,
    pub change_id: &'a str,
    pub archived: bool,
    pub task_done: u32,
    pub task_total: u32,
    pub depends_on: &'a [alloc::string::String],
}

/// Deterministic launchability verdict for a live (`dry_run == false`) Slurm Cairn DAG request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CairnDagLaunchability {
    /// At least one active node in the selected DAG subgraph still has incomplete tasks
    /// (and when `root_change_id` is selected, the root itself still has incomplete tasks).
    ///
    /// When `root_change_id` is selected, `incomplete_ancestors` counts how many transitive
    /// active prerequisites of the root still have incomplete tasks (`0` means the root
    /// itself is immediately ready without waiting on unfinished prerequisites).
    Launchable {
        launchable_nodes: usize,
        total_active_nodes: usize,
        incomplete_ancestors: usize,
    },
    /// No repository was selected.
    RepositoryEmpty,
    /// Repository has no active (non-archived) Cairn changes.
    NoActiveChanges,
    /// Selected `root_change_id` does not match any active or archived change in the repository.
    RootNotFound,
    /// Selected `root_change_id` is already archived.
    RootArchived,
    /// Selected `root_change_id` already has 100% completed tasks while one or more
    /// transitive active prerequisites still have incomplete tasks.
    RootAlreadyCompleted { incomplete_ancestors: usize },
    /// Every active change in the selected DAG subgraph already has 100% completed tasks.
    AllTasksCompleted { active_nodes: usize },
    /// Active dependency graph in the selected subgraph contains a cycle.
    DependencyCycle,
}

impl CairnDagLaunchability {
    /// True only when a live (`dry_run == false`) launch would submit at least one Slurm job
    /// (and, if a specific root was selected, the root itself still has incomplete tasks).
    #[must_use]
    pub const fn is_launchable(self) -> bool {
        matches!(self, Self::Launchable { .. })
    }

    /// True when the selected root (or wave-0 of a repo-wide selection) is launchable
    /// immediately with zero incomplete transitive active prerequisites.
    #[must_use]
    pub const fn root_ready(self) -> bool {
        matches!(
            self,
            Self::Launchable {
                incomplete_ancestors: 0,
                ..
            }
        )
    }

    /// Number of transitive active prerequisites of the selected root that still have
    /// incomplete tasks (`0` for repo-wide selections or when no prerequisites remain).
    #[must_use]
    pub const fn incomplete_ancestors(self) -> usize {
        match self {
            Self::Launchable {
                incomplete_ancestors,
                ..
            }
            | Self::RootAlreadyCompleted {
                incomplete_ancestors,
            } => incomplete_ancestors,
            Self::RepositoryEmpty
            | Self::NoActiveChanges
            | Self::RootNotFound
            | Self::RootArchived
            | Self::AllTasksCompleted { .. }
            | Self::DependencyCycle => 0,
        }
    }

    /// Number of incomplete active nodes that a live launch would submit (`0` when blocked).
    #[must_use]
    pub const fn launchable_nodes(self) -> u64 {
        match self {
            Self::Launchable {
                launchable_nodes, ..
            } => launchable_nodes as u64,
            Self::RepositoryEmpty
            | Self::NoActiveChanges
            | Self::RootNotFound
            | Self::RootArchived
            | Self::RootAlreadyCompleted { .. }
            | Self::AllTasksCompleted { .. }
            | Self::DependencyCycle => 0,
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
            Self::RootAlreadyCompleted { .. } => Some(
                "Selected Cairn change already has all tasks complete — archive it or launch its incomplete prerequisites directly.",
            ),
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
            Self::Launchable {
                incomplete_ancestors: 0,
                ..
            } => "LAUNCHABLE",
            Self::Launchable { .. } => "DAG WAVE READY",
            Self::RepositoryEmpty => "NO REPO",
            Self::NoActiveChanges => "NO ACTIVE CHANGES",
            Self::RootNotFound => "ROOT NOT FOUND",
            Self::RootArchived => "ARCHIVED",
            Self::RootAlreadyCompleted { .. } => "ROOT TASKS DONE",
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
