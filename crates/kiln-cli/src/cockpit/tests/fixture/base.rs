//! Minimal deterministic builders for cockpit test records.

fn fixed_system_time() -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
}

pub(super) fn process_context() -> crate::runtime::ProcessContext {
    crate::runtime::ProcessContext {
        arg0: Some("kiln".to_owned()),
        current_exe: None,
        current_dir: Ok(std::path::PathBuf::from(".")),
        path_var: None,
        osc7577_token: None,
        mantle_store: None,
        mantle_state: None,
        clock: crate::runtime::Clock {
            now_instant: std::time::Instant::now,
            now_system: fixed_system_time,
        },
    }
}

pub(super) fn machine(name: &str, health: &str) -> kiln_ui_core::fleet_snapshot::MachineSnapshot {
    kiln_ui_core::fleet_snapshot::MachineSnapshot {
        name: name.to_owned(),
        health: health.to_owned(),
        draining: false,
        cpu_pct: None,
        mem_pct: None,
        gpu_pct: None,
        overloaded: false,
        drift_state: None,
        pause_reason: None,
        taint_count: 0,
    }
}

pub(super) fn work_item(
    priority: u64,
    repository: &str,
    title: &str,
) -> kiln_ui_core::fleet_snapshot::WorkSnapshot {
    kiln_ui_core::fleet_snapshot::WorkSnapshot {
        repository: repository.to_owned(),
        title: title.to_owned(),
        priority,
        blocked: false,
        interactive: false,
        exhausted: false,
        attempt_count: 0,
        dispatch_target: String::new(),
        deferral_reason: None,
        permitted_paths: Vec::new(),
        source_kind: String::new(),
    }
}

pub(super) fn pane(
    host: &str,
    pane_id: &str,
    command: &str,
    title: &str,
) -> kiln_ui_core::fleet_snapshot::PaneSnapshot {
    kiln_ui_core::fleet_snapshot::PaneSnapshot {
        machine: host.to_owned(),
        pane_id: pane_id.to_owned(),
        title: title.to_owned(),
        command: command.to_owned(),
        workspace_id: None,
        tab_id: None,
        agent_status: None,
        agent: None,
        pane_label: None,
        cwd: None,
        focused: false,
        seen: None,
        terminal_title_stripped: None,
        scroll_offset_from_bottom: None,
        scroll_max_offset: None,
        viewport_rows: None,
    }
}

pub(super) fn empty_slurm() -> crate::cockpit::core::model::SlurmStatusRow {
    crate::cockpit::core::model::SlurmStatusRow {
        is_configured: false,
        is_enabled: false,
        cluster: String::new(),
        default_partition: String::new(),
        allowed_partitions: Vec::new(),
        active_jobs: 0,
        max_in_flight: 0,
        error: None,
        partitions: Vec::new(),
        jobs: Vec::new(),
    }
}

pub(super) fn empty_merge_queue(
    repository: &str,
    target_base_sha: &str,
) -> crate::cockpit::core::model::MergeQueueStatusRow {
    crate::cockpit::core::model::MergeQueueStatusRow {
        repository: repository.to_owned(),
        target_branch: String::new(),
        target_base_sha: target_base_sha.to_owned(),
        is_paused: false,
        paused_reason: None,
        grouping_mode: String::new(),
        active_batch_summary: None,
        bisect_phase: None,
        enqueued_total: 0,
        landed_total: 0,
        ci_runs_total: 0,
        reorders_total: 0,
        ejected_total: 0,
        entries: Vec::new(),
    }
}
