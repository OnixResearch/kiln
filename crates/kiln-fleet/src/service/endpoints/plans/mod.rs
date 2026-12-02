//! Project enrollment, Cairn change lifecycle, and Slurm batch endpoints.

pub(in crate::gateway) mod batch;
pub(in crate::gateway) mod edit;
pub(in crate::gateway) mod intake;
pub(in crate::gateway) mod read;
pub(in crate::gateway) mod ship;
#[cfg(test)]
mod spec;

pub(in crate::gateway) const fn wire_project_mode(
    mode: kiln_fleet_core::wire_types::ProjectMode,
) -> crate::projects::ProjectMode {
    match mode {
        kiln_fleet_core::wire_types::ProjectMode::Observed => {
            crate::projects::ProjectMode::Observed
        }
        kiln_fleet_core::wire_types::ProjectMode::Dispatchable => {
            crate::projects::ProjectMode::Dispatchable
        }
    }
}

pub(in crate::gateway) const fn wire_cairn_artifact_kind(
    kind: kiln_fleet_core::wire_types::CairnArtifactKind,
) -> crate::cairn_lifecycle::CairnArtifactKind {
    match kind {
        kiln_fleet_core::wire_types::CairnArtifactKind::Proposal => {
            crate::cairn_lifecycle::CairnArtifactKind::Proposal
        }
        kiln_fleet_core::wire_types::CairnArtifactKind::Design => {
            crate::cairn_lifecycle::CairnArtifactKind::Design
        }
        kiln_fleet_core::wire_types::CairnArtifactKind::Tasks => {
            crate::cairn_lifecycle::CairnArtifactKind::Tasks
        }
    }
}

pub(in crate::gateway) const fn wire_cairn_depend_action(
    action: kiln_fleet_core::wire_types::CairnDependAction,
) -> crate::cairn_lifecycle::CairnDependAction {
    match action {
        kiln_fleet_core::wire_types::CairnDependAction::Add => {
            crate::cairn_lifecycle::CairnDependAction::Add
        }
        kiln_fleet_core::wire_types::CairnDependAction::Remove => {
            crate::cairn_lifecycle::CairnDependAction::Remove
        }
    }
}
