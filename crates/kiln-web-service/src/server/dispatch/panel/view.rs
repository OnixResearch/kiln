fn fetch_fleet_json(fleet: Option<&crate::fleet::Client>, path: &str) -> Option<serde_json::Value> {
    fleet.and_then(|client| {
        client
            .call("GET", path, None)
            .ok()
            .filter(|reply| (200..300).contains(&reply.status))
            .and_then(|reply| serde_json::from_slice(&reply.body).ok())
    })
}

fn fetch_cairn_projects_json(fleet: Option<&crate::fleet::Client>) -> Option<serde_json::Value> {
    let client = fleet?;
    let reply = client.call("GET", "/v1/cairn/projects", None).ok()?;
    if (200..300).contains(&reply.status) {
        return serde_json::from_slice(&reply.body).ok();
    }
    if reply.status == 404 {
        let projects_val = fetch_fleet_json(Some(client), "/v1/projects")?;
        let changes_val = fetch_fleet_json(Some(client), "/v1/cairn/changes");
        let projects = projects_val
            .get("projects")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        let changes = changes_val
            .and_then(|v| v.get("changes").cloned())
            .unwrap_or_else(|| serde_json::Value::Array(Vec::new()));
        return Some(serde_json::json!({
            "projects": projects,
            "changes": changes,
        }));
    }
    None
}

struct SnapshotTelemetry {
    machines: Option<serde_json::Value>,
    claims: Option<serde_json::Value>,
    drift: Option<serde_json::Value>,
    scheduling: Option<serde_json::Value>,
    finalizers: Option<serde_json::Value>,
    work: Option<serde_json::Value>,
    merge_train: Option<serde_json::Value>,
    head_rv: u64,
    observed_ms: u64,
}

fn load_snapshot_telemetry(fleet: Option<&crate::fleet::Client>, now_ms: u64) -> SnapshotTelemetry {
    if let Some(snap) = fetch_fleet_json(fleet, "/v1/snapshot") {
        let head_rv = snap
            .get("head_rv")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let observed_ms = snap
            .get("observed_ms")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(now_ms);
        return SnapshotTelemetry {
            machines: snap.get("machines").cloned(),
            claims: snap.get("claims").cloned(),
            drift: snap.get("drift").cloned(),
            scheduling: snap.get("scheduling").cloned(),
            finalizers: snap.get("finalizers").cloned(),
            work: snap.get("work").cloned(),
            merge_train: snap.get("merge_train").cloned(),
            head_rv,
            observed_ms,
        };
    }
    SnapshotTelemetry {
        machines: fetch_fleet_json(fleet, "/v1/machines"),
        claims: fetch_fleet_json(fleet, "/v1/claims"),
        drift: None,
        scheduling: None,
        finalizers: None,
        work: None,
        merge_train: None,
        head_rv: 0,
        observed_ms: now_ms,
    }
}

pub(crate) struct CockpitPageInput<'a> {
    pub(crate) modules: &'a crate::cockpit::CockpitModules,
    pub(crate) can_mutate: bool,
    pub(crate) notice: Option<&'a str>,
    pub(crate) egglog_payload: Option<&'a str>,
    pub(crate) egglog_result: Option<&'a str>,
}

struct OptionalSectionData {
    dispatch: Option<serde_json::Value>,
    slurm: Option<serde_json::Value>,
    cairn: Option<serde_json::Value>,
    work: Option<serde_json::Value>,
    fairness: Option<serde_json::Value>,
    merge_train: Option<serde_json::Value>,
}

fn fetch_optional_sections(
    fleet: Option<&crate::fleet::Client>,
    modules: &crate::cockpit::CockpitModules,
    snap_work: Option<serde_json::Value>,
    snap_merge_train: Option<serde_json::Value>,
) -> OptionalSectionData {
    let dispatch = fetch_fleet_json(fleet, "/v1/dispatch/status");
    let slurm = if modules.is_enabled(crate::cockpit::CockpitModule::Slurm)
        || modules.is_enabled(crate::cockpit::CockpitModule::Cairn)
    {
        fetch_fleet_json(fleet, "/v1/slurm/status")
    } else {
        None
    };
    let cairn = if modules.is_enabled(crate::cockpit::CockpitModule::Cairn) {
        fetch_cairn_projects_json(fleet)
    } else {
        None
    };
    let work = if modules.is_enabled(crate::cockpit::CockpitModule::Work) {
        snap_work.or_else(|| fetch_fleet_json(fleet, "/v1/work"))
    } else {
        snap_work
    };
    let fairness = if modules.is_enabled(crate::cockpit::CockpitModule::Work) {
        fetch_fleet_json(fleet, "/v1/fairness")
    } else {
        None
    };
    let merge_train = if modules.is_enabled(crate::cockpit::CockpitModule::MergeQueue) {
        snap_merge_train.or_else(|| fetch_fleet_json(fleet, "/v1/merge-train/status"))
    } else {
        None
    };
    OptionalSectionData {
        dispatch,
        slurm,
        cairn,
        work,
        fairness,
        merge_train,
    }
}

pub(crate) fn render_cockpit_page_with_modules(
    context: &crate::server::boot::runtime::Context<'_>,
    input: CockpitPageInput<'_>,
) -> crate::engine::ApiResponse {
    let now_ms = crate::host::wall_ms();
    let snap = load_snapshot_telemetry(context.fleet, now_ms);
    let extra = fetch_optional_sections(context.fleet, input.modules, snap.work, snap.merge_train);
    let run_count = context
        .engine
        .lock()
        .ok()
        .map_or(0, |engine| engine.code_review_ci().len());
    let mantle_raw = context.mantle.status_snapshot(context.fleet);
    let mantle_snap = serde_json::to_string(&mantle_raw)
        .ok()
        .and_then(|json| kiln_ui_core::mantle_snapshot::parse_mantle_status_json(&json));
    let pulse_snap = crate::pulse::collect_pulse_snapshot(context.fleet, &mantle_raw, now_ms);
    let data = crate::cockpit::RenderData {
        service_label: &context.profile.origin,
        can_mutate: input.can_mutate,
        observed_ms: snap.observed_ms,
        machines_json: snap.machines.as_ref(),
        claims_json: snap.claims.as_ref(),
        dispatch_json: extra.dispatch.as_ref(),
        drift_json: snap.drift.as_ref(),
        scheduling_json: snap.scheduling.as_ref(),
        finalizers_json: snap.finalizers.as_ref(),
        slurm_json: extra.slurm.as_ref(),
        cairn_json: extra.cairn.as_ref(),
        work_json: extra.work.as_ref(),
        fairness_json: extra.fairness.as_ref(),
        merge_train_json: extra.merge_train.as_ref(),
        head_rv: snap.head_rv,
        run_count,
        notice: input.notice,
        egglog_payload: input.egglog_payload,
        egglog_result: input.egglog_result,
        mantle_snapshot: mantle_snap.as_ref(),
    };
    crate::cockpit::render_html_full_with_pulse(
        &data,
        input.modules,
        &crate::cockpit::LiveSsrTelemetry {
            cas_peer_health: &mantle_raw.cas_peer_health,
            pulse: Some(&pulse_snap),
        },
    )
}
