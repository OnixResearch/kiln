//! Snapshot bundle retrieval combining `/v1/snapshot` (fast path) and legacy endpoints.

type SnapshotBundle = (
    kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    std::collections::BTreeMap<String, crate::cockpit::core::model::MachineDriftSummary>,
    crate::cockpit::core::model::TelemetryExtras,
);

fn extras_bundle(
    client: &ureq::Agent,
    base_url: &str,
    prefix: &str,
    snap_raw: Option<&str>,
) -> crate::cockpit::core::model::TelemetryExtras {
    let machine_slots = snap_raw.map_or_else(
        std::collections::BTreeMap::new,
        crate::cockpit::parse::claims::machine_slots,
    );
    let disruption_budgets =
        snap_raw.map_or_else(Vec::new, crate::cockpit::parse::claims::disruption_budgets);
    let projects_raw =
        super::http::fetch_text(client, &format!("{base_url}{prefix}/projects")).ok();
    let changes_raw =
        super::http::fetch_text(client, &format!("{base_url}{prefix}/cairn/changes")).ok();
    let (cairn_projects, cairn_changes) = crate::cockpit::parse::cairn::projects_and_changes(
        projects_raw.as_deref(),
        changes_raw.as_deref(),
    );
    let slurm = super::http::fetch_text(client, &format!("{base_url}{prefix}/slurm/status"))
        .ok()
        .and_then(|raw| crate::cockpit::parse::slurm::status(&raw));
    let merge_queue = snap_raw
        .and_then(crate::cockpit::parse::merge::queue)
        .or_else(|| {
            super::http::fetch_text(client, &format!("{base_url}{prefix}/merge-train/status"))
                .ok()
                .and_then(|raw| crate::cockpit::parse::merge::queue(&raw))
        });
    let fairness = super::http::fetch_text(client, &format!("{base_url}{prefix}/fairness"))
        .ok()
        .and_then(|raw| crate::cockpit::parse::fairness::summary(&raw));
    let mantle = super::http::fetch_text(client, &format!("{base_url}/api/mantle/status"))
        .ok()
        .and_then(|raw| kiln_ui_core::mantle_snapshot::parse_mantle_status_json(&raw));
    crate::cockpit::core::model::TelemetryExtras {
        machine_slots,
        disruption_budgets,
        cairn_projects,
        cairn_changes,
        slurm,
        merge_queue,
        fairness,
        mantle,
    }
}

fn attach_drift_states(
    machines: &mut [kiln_ui_core::fleet_snapshot::MachineSnapshot],
    drift_map: &std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
) {
    for machine in machines {
        if machine.drift_state.is_none()
            && let Some(summary) = drift_map.get(&machine.name)
        {
            machine.drift_state.clone_from(&summary.drift_state);
        }
    }
}

fn collect_machine_panes(
    client: &ureq::Agent,
    base_url: &str,
    prefix: &str,
    machines: &[kiln_ui_core::fleet_snapshot::MachineSnapshot],
) -> Vec<kiln_ui_core::fleet_snapshot::PaneSnapshot> {
    machines
        .iter()
        .filter(|machine| machine.health == "available")
        .flat_map(|machine| {
            let url = format!("{base_url}{prefix}/machines/{}/windows", machine.name);
            super::http::fetch_text(client, &url)
                .ok()
                .map_or_else(Vec::new, |win_raw| {
                    kiln_ui_core::fleet_snapshot::parse_windows_json(&machine.name, &win_raw)
                })
        })
        .collect()
}

fn try_unified_snapshot(
    client: &ureq::Agent,
    base_url: &str,
    prefix: &str,
    now_ms: u64,
) -> Option<SnapshotBundle> {
    let snap_raw = super::http::fetch_text(client, &format!("{base_url}{prefix}/snapshot")).ok()?;
    let mut snap = kiln_ui_core::fleet_snapshot::parse_unified_snapshot_json(&snap_raw, now_ms)?;
    crate::cockpit::parse::claims::enrich_scopes(&mut snap.claims, &snap_raw);
    let drift_map = crate::cockpit::parse::drift::summaries(&snap_raw);
    attach_drift_states(&mut snap.machines, &drift_map);
    let extra_panes = collect_machine_panes(client, base_url, prefix, &snap.machines);
    snap.panes.extend(extra_panes);
    if let Ok(dispatch_raw) =
        super::http::fetch_text(client, &format!("{base_url}{prefix}/dispatch/status"))
        && let Some(dispatch_state) =
            kiln_ui_core::fleet_snapshot::parse_dispatch_state_json(&dispatch_raw)
    {
        snap.dispatch_state = dispatch_state;
    }
    let extras = extras_bundle(client, base_url, prefix, Some(&snap_raw));
    Some((snap, drift_map, extras))
}

fn fallback_snapshot(
    client: &ureq::Agent,
    base_url: &str,
    prefix: &str,
    now_ms: u64,
) -> SnapshotBundle {
    let machines_res = super::http::fetch_text(client, &format!("{base_url}{prefix}/machines"));
    let claims_res = super::http::fetch_text(client, &format!("{base_url}{prefix}/claims"));
    let work_res = super::http::fetch_text(client, &format!("{base_url}{prefix}/work"));
    let dispatch_res =
        super::http::fetch_text(client, &format!("{base_url}{prefix}/dispatch/status"));
    let drift_map = super::http::fetch_text(client, &format!("{base_url}{prefix}/machines/drift"))
        .ok()
        .map_or_else(std::collections::BTreeMap::new, |raw| {
            crate::cockpit::parse::drift::summaries(&raw)
        });
    match machines_res {
        Ok(machines_raw) => {
            let mut machines = kiln_ui_core::fleet_snapshot::parse_machines_json(&machines_raw);
            attach_drift_states(&mut machines, &drift_map);
            let mut claims = claims_res.as_deref().map_or_else(
                |_| Vec::new(),
                kiln_ui_core::fleet_snapshot::parse_claims_json,
            );
            if let Ok(claims_raw) = claims_res.as_deref() {
                crate::cockpit::parse::claims::enrich_scopes(&mut claims, claims_raw);
            }
            let work = work_res.as_deref().map_or_else(
                |_| Vec::new(),
                kiln_ui_core::fleet_snapshot::parse_work_json,
            );
            let panes = collect_machine_panes(client, base_url, prefix, &machines);
            let dispatch_state = dispatch_res
                .ok()
                .and_then(|raw| kiln_ui_core::fleet_snapshot::parse_dispatch_state_json(&raw))
                .unwrap_or_else(|| "unknown".to_owned());
            let mut extras = extras_bundle(client, base_url, prefix, None);
            extras.machine_slots = crate::cockpit::parse::claims::machine_slots(&machines_raw);
            let snapshot = kiln_ui_core::fleet_snapshot::CockpitSnapshot {
                machines,
                claims,
                work,
                panes,
                dispatch_state,
                error: None,
                observed_at_ms: now_ms,
                head_rv: 0,
                finalizers: Vec::new(),
                work_ready_unclaimed: 0,
                work_total_ranked: 0,
                work_truncated: false,
            };
            (snapshot, drift_map, extras)
        }
        Err(err) => (
            crate::cockpit::core::model::empty_snapshot("unreachable".to_owned(), Some(err)),
            std::collections::BTreeMap::new(),
            crate::cockpit::core::model::TelemetryExtras::empty(),
        ),
    }
}

/// Fetch a complete fleet snapshot, per-machine drift map, and extended telemetry bundle.
#[must_use]
pub(crate) fn snapshot_bundle(
    client: &ureq::Agent,
    base_url: &str,
    clock: crate::runtime::Clock,
) -> (
    kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    std::collections::BTreeMap<String, crate::cockpit::core::model::MachineDriftSummary>,
    crate::cockpit::core::model::TelemetryExtras,
) {
    let prefix = super::http::api_prefix(base_url);
    let now_ms = clock.unix_now_ms();
    if let Some(bundle) = try_unified_snapshot(client, base_url, prefix, now_ms) {
        return bundle;
    }
    fallback_snapshot(client, base_url, prefix, now_ms)
}
