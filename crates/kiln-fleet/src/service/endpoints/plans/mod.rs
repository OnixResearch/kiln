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
    mode
}

pub(in crate::gateway) const fn wire_cairn_artifact_kind(
    kind: kiln_fleet_core::wire_types::CairnArtifactKind,
) -> crate::cairn_lifecycle::CairnArtifactKind {
    kind
}

pub(in crate::gateway) const fn wire_cairn_depend_action(
    action: kiln_fleet_core::wire_types::CairnDependAction,
) -> crate::cairn_lifecycle::CairnDependAction {
    action
}
