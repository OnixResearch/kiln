//! Multi-tab populated UI state factory for viewport and keybinding tests.

fn build_machines() -> Vec<kiln_ui_core::fleet_snapshot::MachineSnapshot> {
    (0u64..12)
        .map(|idx| kiln_ui_core::fleet_snapshot::MachineSnapshot {
            name: format!("aspen-worker-{idx:02}"),
            health: if idx == 0 {
                "unavailable".to_owned()
            } else {
                "available".to_owned()
            },
            draining: idx == 2,
            cpu_pct: Some(20u64.saturating_add(idx.saturating_mul(7).checked_rem(80).unwrap_or(0))),
            mem_pct: Some(30u64.saturating_add(idx.saturating_mul(5).checked_rem(70).unwrap_or(0))),
            gpu_pct: (idx.checked_rem(2) == Some(0)).then_some(50),
            overloaded: idx == 3,
            drift_state: Some(if idx == 1 { "drifted" } else { "in_sync" }.to_owned()),
            pause_reason: (idx == 2).then(|| "maintenance".to_owned()),
            taint_count: usize::from(idx == 3),
        })
        .collect()
}

fn build_work_and_claims() -> (
    Vec<kiln_ui_core::fleet_snapshot::ClaimSnapshot>,
    Vec<kiln_ui_core::fleet_snapshot::WorkSnapshot>,
) {
    let claims = (0u64..10)
        .map(|idx| kiln_ui_core::fleet_snapshot::ClaimSnapshot {
            identity: format!("clm-{idx}"),
            scope: format!("onixresearch/kiln crates/kiln-cli/sub-{idx}"),
            holder: format!("antigravity@aspen-{idx}"),
            fence: 1900u64.saturating_add(idx),
            purpose: format!("Long purpose string for bombadil viewport testing #{idx}"),
            expires_ms: None,
            state: Some("open".to_owned()),
        })
        .collect();
    let work = (0u64..35)
        .map(|idx| {
            let mut item = super::base::work_item(
                idx.checked_rem(5).unwrap_or(0).saturating_add(1),
                &format!("onixresearch/project-{idx}"),
                &format!("Implement strict viewport clamping for terminal #{idx}"),
            );
            item.blocked = idx == 4;
            item.interactive = idx == 2;
            item.deferral_reason = (idx.checked_rem(3) == Some(0))
                .then(|| "work has no exact git base commit".to_owned());
            item.dispatch_target = "fleet".to_owned();
            item.source_kind = "cairn_artifact".to_owned();
            item
        })
        .collect();
    (claims, work)
}

fn build_snapshot() -> kiln_ui_core::fleet_snapshot::CockpitSnapshot {
    let (claims, work) = build_work_and_claims();
    let panes = (0u64..12)
        .map(|idx| {
            super::base::pane(
                &format!("aspen-{idx}"),
                &format!("pane-{idx:02}"),
                "antigravity",
                &format!("Running test suite in pane #{idx} with long title"),
            )
        })
        .collect();
    let mut snap = crate::cockpit::core::model::empty_snapshot("running".to_owned(), None);
    snap.machines = build_machines();
    snap.claims = claims;
    snap.work = work;
    snap.panes = panes;
    snap.observed_at_ms = 10_000;
    snap.head_rv = 42;
    snap.finalizers = vec![kiln_ui_core::fleet_snapshot::FinalizerSnapshot {
        attempt: "att-1".to_owned(),
        phase: "stuck".to_owned(),
        pending_count: 1,
        stuck_key: Some("worktree_pruned".to_owned()),
        last_error: None,
    }];
    snap
}

fn build_slurm() -> crate::cockpit::core::model::SlurmStatusRow {
    crate::cockpit::core::model::SlurmStatusRow {
        is_configured: true,
        is_enabled: true,
        cluster: "onix-fleet".to_owned(),
        default_partition: "batch".to_owned(),
        allowed_partitions: vec!["batch".to_owned(), "compute".to_owned()],
        active_jobs: 1,
        max_in_flight: 16,
        error: None,
        partitions: vec![
            crate::cockpit::core::model::SlurmPartitionRow {
                name: "batch".to_owned(),
                state: "up".to_owned(),
                nodes_idle: 3,
                nodes_allocated: 0,
                nodes_total: 3,
                cpus_idle: 96,
                cpus_total: 96,
                gpus_idle: 0,
                gpus_total: 0,
            },
            crate::cockpit::core::model::SlurmPartitionRow {
                name: "compute".to_owned(),
                state: "up".to_owned(),
                nodes_idle: 2,
                nodes_allocated: 0,
                nodes_total: 2,
                cpus_idle: 64,
                cpus_total: 64,
                gpus_idle: 0,
                gpus_total: 0,
            },
        ],
        jobs: vec![crate::cockpit::core::model::SlurmJobRow {
            job_id: "4201".to_owned(),
            name: "cairn-dag-kiln".to_owned(),
            partition: "batch".to_owned(),
            state: "RUNNING".to_owned(),
            user: "brittonr".to_owned(),
            elapsed: "00:12:00".to_owned(),
            time_limit: "02:00:00".to_owned(),
        }],
    }
}

fn build_fairness() -> crate::cockpit::core::model::FairnessSummaryRow {
    crate::cockpit::core::model::FairnessSummaryRow {
        total_attempt_slots: 4,
        active_attempts: 2,
        total_gpu_slots: 0,
        active_gpu_slots: 0,
        tenants: vec![
            crate::cockpit::core::model::FairnessTenantRow {
                tenant: "onixcomputer/onix-core".to_owned(),
                active_attempts: 0,
                max_active_attempts: 4,
                queued_work: 105,
                dominant_share_pct: 0,
            },
            crate::cockpit::core::model::FairnessTenantRow {
                tenant: "brittonr/kiln-fleet-sandbox".to_owned(),
                active_attempts: 2,
                max_active_attempts: 4,
                queued_work: 1,
                dominant_share_pct: 50,
            },
        ],
    }
}

fn build_extras() -> crate::cockpit::core::model::TelemetryExtras {
    let cairn_projects = (0usize..14)
        .map(|idx| {
            let idx_u64 = u64::try_from(idx).unwrap_or(0);
            crate::cockpit::core::model::CairnProjectRow {
                name: format!("project-{idx}"),
                repository: format!("onixresearch/project-{idx}"),
                checkout: Some(format!("/srv/project-{idx}")),
                mode: "dispatchable".to_owned(),
                open_changes: idx.saturating_add(1),
                tasks_done: idx_u64.saturating_mul(2),
                tasks_total: idx_u64.saturating_mul(3).saturating_add(1),
            }
        })
        .collect();
    let cairn_changes = (0usize..40)
        .map(|idx| crate::cockpit::core::model::CairnChangeRow {
            repository: format!("onixresearch/project-{}", idx.checked_rem(14).unwrap_or(0)),
            change_id: format!("change-wave-{idx:03}"),
            stage: "ready".to_owned(),
            task_done: 3,
            task_total: 5,
            depends_on: vec!["base-change".to_owned()],
            summary: format!("Summary for change #{idx}"),
        })
        .collect();
    let mut merge_queue = super::base::empty_merge_queue("onixresearch/kiln", "abcdef12");
    merge_queue.target_branch = "dev".to_owned();
    merge_queue.grouping_mode = "strict_fifo".to_owned();
    merge_queue.enqueued_total = 2;
    merge_queue.landed_total = 1;
    merge_queue.ci_runs_total = 1;
    merge_queue.entries = vec![crate::cockpit::core::model::MergeQueueEntryRow {
        state: "QUEUED".to_owned(),
        position: Some(1),
        pr_number: 101,
        author: "alice".to_owned(),
        fifo_skips: 0,
        paths_summary: "1 (crates/kiln-cli/src/cockpit.rs)".to_owned(),
    }];
    crate::cockpit::core::model::TelemetryExtras {
        machine_slots: std::collections::BTreeMap::from([(
            "aspen-worker-00".to_owned(),
            "omp 2/2 free".to_owned(),
        )]),
        disruption_budgets: Vec::new(),
        cairn_projects,
        cairn_changes,
        slurm: Some(build_slurm()),
        merge_queue: Some(merge_queue),
        fairness: Some(build_fairness()),
        mantle: Some(kiln_ui_core::mantle_snapshot::MantleStatusSnapshot {
            schema: kiln_ui_core::mantle_snapshot::MANTLE_STATUS_SCHEMA_V1.to_owned(),
            available: true,
            doctor_ok: true,
            mantle_bin: "/run/current-system/sw/bin/mantle".to_owned(),
            bwrap_bin: "/run/current-system/sw/bin/bwrap".to_owned(),
            store_dir: "/var/lib/kiln-mantle/store".to_owned(),
            state_dir: "/var/lib/kiln-mantle/state".to_owned(),
            rust_cache_socket: "/run/mantle-rust-cache/daemon.sock".to_owned(),
            rust_cache_online: true,
            builder_pool: vec![kiln_ui_core::mantle_snapshot::MantleBuilderNode {
                host: "britton-desktop".to_owned(),
                address: "100.110.43.11".to_owned(),
                role: "coordinator+builder".to_owned(),
                online: true,
            }],
            enrolled_projects: vec!["kiln".to_owned(), "bounded-exec".to_owned()],
            cache_hits: 3,
            cache_misses: 1,
            last_build: None,
            ..kiln_ui_core::mantle_snapshot::MantleStatusSnapshot::default()
        }),
    }
}

pub(super) fn ui_state() -> crate::cockpit::core::store::UiState {
    let mut state = crate::cockpit::core::store::UiState::new(
        "http://127.0.0.1:41234".to_owned(),
        crate::cockpit::core::args::Tab::Machines,
        String::new(),
    );
    state.snapshot = build_snapshot();
    state.extras = build_extras();
    state.machine_drift.insert(
        "aspen-worker-00".to_owned(),
        crate::cockpit::core::model::MachineDriftSummary {
            drift_state: Some("drifted".to_owned()),
            detail: Some("rev 11223344->a735b146 gen 11/12".to_owned()),
            conditions: vec![
                crate::cockpit::core::model::MachineConditionSummary {
                    kind: "ready".to_owned(),
                    status: "true".to_owned(),
                    reason: "ok".to_owned(),
                },
                crate::cockpit::core::model::MachineConditionSummary {
                    kind: "synced".to_owned(),
                    status: "false".to_owned(),
                    reason: "rev mismatch".to_owned(),
                },
            ],
        },
    );
    state.pane_osc_summary = Some("OSC 7501: omp:working (Testing cockpit)".to_owned());
    state.pane_preview = Some(
        (0usize..15)
            .map(|idx| format!("output line {idx} with extra details"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    state.egglog_summary = Some(crate::cockpit::core::egglog::local_self_check());
    state.notice = Some("Operator status notice for testing layout bounds.".to_owned());
    state
}
