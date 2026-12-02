//! Deterministic builders and rich UI state factories for unit tests.

mod base;
mod rich;

pub(super) fn process_context() -> crate::runtime::ProcessContext {
    base::process_context()
}

pub(super) fn machine(name: &str, health: &str) -> kiln_ui_core::fleet_snapshot::MachineSnapshot {
    base::machine(name, health)
}

pub(super) fn work_item(
    priority: u64,
    repository: &str,
    title: &str,
) -> kiln_ui_core::fleet_snapshot::WorkSnapshot {
    base::work_item(priority, repository, title)
}

pub(super) fn empty_slurm() -> crate::cockpit::core::model::SlurmStatusRow {
    base::empty_slurm()
}

pub(super) fn empty_merge_queue(
    repository: &str,
    target_base_sha: &str,
) -> crate::cockpit::core::model::MergeQueueStatusRow {
    base::empty_merge_queue(repository, target_base_sha)
}

pub(super) fn rich_ui_state() -> crate::cockpit::core::store::UiState {
    rich::ui_state()
}
