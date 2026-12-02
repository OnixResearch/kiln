//! Non-interactive (`--once`) plain-text snapshot formatting.

pub(crate) mod core;
pub(crate) mod extras;

#[must_use]
pub(crate) fn machine_badges(machine: &kiln_ui_core::fleet_snapshot::MachineSnapshot) -> String {
    core::machine_badges(machine)
}

#[cfg(test)]
#[must_use]
pub(crate) fn format_snapshot(
    url: &str,
    snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
) -> String {
    core::format_snapshot_with_drift(url, snap, &std::collections::BTreeMap::new())
}

#[cfg(test)]
#[must_use]
pub(crate) fn format_snapshot_with_drift(
    url: &str,
    snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
) -> String {
    core::format_snapshot_with_drift(url, snap, drift_map)
}

#[must_use]
pub(crate) fn format_snapshot_full(
    url: &str,
    snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
    extras: &crate::cockpit::core::model::TelemetryExtras,
) -> String {
    extras::format_snapshot_full(url, snap, drift_map, extras)
}
