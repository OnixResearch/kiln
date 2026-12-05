//! Pure domain telemetry records, confirmation witnesses, and watch delta types.

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum PendingConfirm {
    Drain(kiln_core::fleet::action_witnesses::VerifiedMachineDrain),
    Pause(kiln_core::fleet::action_witnesses::VerifiedMachinePause),
    Resume(kiln_core::fleet::action_witnesses::VerifiedMachineResume),
    DispatchPause(kiln_core::fleet::action_witnesses::VerifiedDispatchToggle),
    RenewClaim {
        witness: kiln_core::fleet::action_witnesses::VerifiedClaimRenew,
        scope: String,
    },
    ReleaseClaim {
        witness: kiln_core::fleet::action_witnesses::VerifiedClaimRelease,
        scope: String,
    },
    CairnSyncAll(kiln_core::fleet::action_witnesses::VerifiedProjectsSyncCairns),
    SlurmCairnDagPlan(kiln_core::fleet::action_witnesses::VerifiedSlurmCairnDagPlan),
    SlurmCairnDagLaunch(kiln_core::fleet::action_witnesses::VerifiedSlurmCairnDagLaunch),
    MergeTrainPause(kiln_core::fleet::action_witnesses::VerifiedMergeTrainPause),
    MergeTrainResume(kiln_core::fleet::action_witnesses::VerifiedMergeTrainResume),
    MergeTrainFlush(kiln_core::fleet::action_witnesses::VerifiedMergeTrainFlush),
}

/// Enrolled Cairn project summary parsed from `/v1/projects` + `/v1/cairn/changes`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CairnProjectRow {
    pub(crate) name: String,
    pub(crate) repository: String,
    pub(crate) checkout: Option<String>,
    pub(crate) mode: String,
    pub(crate) open_changes: usize,
    pub(crate) tasks_done: u64,
    pub(crate) tasks_total: u64,
}

/// Individual open Cairn change parsed from `/v1/cairn/changes`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct CairnChangeRow {
    pub(crate) repository: String,
    pub(crate) change_id: String,
    pub(crate) stage: String,
    pub(crate) task_done: u64,
    pub(crate) task_total: u64,
    pub(crate) depends_on: Vec<String>,
    pub(crate) summary: String,
}

/// Slurm partition row parsed from `/v1/slurm/status`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SlurmPartitionRow {
    pub(crate) name: String,
    pub(crate) state: String,
    pub(crate) nodes_idle: u64,
    pub(crate) nodes_allocated: u64,
    pub(crate) nodes_total: u64,
    pub(crate) cpus_idle: u64,
    pub(crate) cpus_total: u64,
    pub(crate) gpus_idle: u64,
    pub(crate) gpus_total: u64,
}

/// Slurm job row parsed from `/v1/slurm/status`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SlurmJobRow {
    pub(crate) job_id: String,
    pub(crate) name: String,
    pub(crate) partition: String,
    pub(crate) state: String,
    pub(crate) user: String,
    pub(crate) elapsed: String,
    pub(crate) time_limit: String,
}

/// Slurm cluster status parsed from `/v1/slurm/status`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct SlurmStatusRow {
    pub(crate) is_configured: bool,
    pub(crate) is_enabled: bool,
    pub(crate) cluster: String,
    pub(crate) default_partition: String,
    pub(crate) allowed_partitions: Vec<String>,
    pub(crate) active_jobs: u64,
    pub(crate) max_in_flight: u64,
    pub(crate) error: Option<String>,
    pub(crate) partitions: Vec<SlurmPartitionRow>,
    pub(crate) jobs: Vec<SlurmJobRow>,
}

/// One queued or in-flight PR in the Merge Queue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MergeQueueEntryRow {
    pub(crate) state: String,
    pub(crate) position: Option<u64>,
    pub(crate) pr_number: u64,
    pub(crate) author: String,
    pub(crate) fifo_skips: u64,
    pub(crate) paths_summary: String,
}

/// Merge Train status parsed from `/v1/snapshot` `merge_train` or `/v1/merge-train/status`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MergeQueueStatusRow {
    pub(crate) repository: String,
    pub(crate) target_branch: String,
    pub(crate) target_base_sha: String,
    pub(crate) is_paused: bool,
    pub(crate) paused_reason: Option<String>,
    pub(crate) grouping_mode: String,
    pub(crate) active_batch_summary: Option<String>,
    pub(crate) bisect_phase: Option<String>,
    pub(crate) enqueued_total: u64,
    pub(crate) landed_total: u64,
    pub(crate) ci_runs_total: u64,
    pub(crate) reorders_total: u64,
    pub(crate) ejected_total: u64,
    pub(crate) entries: Vec<MergeQueueEntryRow>,
}

/// Fair-share tenant row parsed from `/v1/fairness`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FairnessTenantRow {
    pub(crate) tenant: String,
    pub(crate) active_attempts: u64,
    pub(crate) max_active_attempts: u64,
    pub(crate) queued_work: u64,
    pub(crate) dominant_share_pct: u64,
}

/// Fair-share cluster summary parsed from `/v1/fairness`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct FairnessSummaryRow {
    pub(crate) total_attempt_slots: u64,
    pub(crate) active_attempts: u64,
    pub(crate) total_gpu_slots: u64,
    pub(crate) active_gpu_slots: u64,
    pub(crate) tenants: Vec<FairnessTenantRow>,
}

/// Extended fleet telemetry fetched alongside [`kiln_ui_core::fleet_snapshot::CockpitSnapshot`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct TelemetryExtras {
    pub(crate) machine_slots: std::collections::BTreeMap<String, String>,
    pub(crate) disruption_budgets: Vec<kiln_core::fleet::scheduling::FleetDisruptionBudget>,
    pub(crate) cairn_projects: Vec<CairnProjectRow>,
    pub(crate) cairn_changes: Vec<CairnChangeRow>,
    pub(crate) slurm: Option<SlurmStatusRow>,
    pub(crate) merge_queue: Option<MergeQueueStatusRow>,
    pub(crate) fairness: Option<FairnessSummaryRow>,
    pub(crate) mantle: Option<kiln_ui_core::mantle_snapshot::MantleStatusSnapshot>,
}

impl TelemetryExtras {
    #[must_use]
    pub(crate) fn empty() -> Self {
        Self {
            machine_slots: std::collections::BTreeMap::new(),
            disruption_budgets: Vec::new(),
            cairn_projects: Vec::new(),
            cairn_changes: Vec::new(),
            slurm: None,
            merge_queue: None,
            fairness: None,
            mantle: None,
        }
    }
}

/// Sub-view mode inside the Cairn tab (`v` toggles).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CairnSubMode {
    Projects,
    Changes,
}

/// One typed machine condition extracted from `/v1/snapshot` or `/v1/machines/drift`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MachineConditionSummary {
    pub(crate) kind: String,
    pub(crate) status: String,
    pub(crate) reason: String,
}

/// Per-machine drift detail and condition summary displayed in the TUI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct MachineDriftSummary {
    pub(crate) drift_state: Option<String>,
    pub(crate) detail: Option<String>,
    pub(crate) conditions: Vec<MachineConditionSummary>,
}

/// One typed watch frame parsed from `GET /v1/watch?since=<rv>`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WatchEventFrame {
    pub(crate) rv: u64,
    pub(crate) kind: String,
    pub(crate) resource: String,
    pub(crate) key: String,
    pub(crate) payload_json: Option<String>,
}

/// Parsed response from `GET /v1/watch?since=<rv>`, preserving `Bookmark` `rv`
/// and `410 Gone` (`is_resync_required`) responses.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WatchPollBatch {
    pub(crate) head_rv: u64,
    pub(crate) bookmark_rv: u64,
    pub(crate) events: Vec<WatchEventFrame>,
    pub(crate) is_resync_required: bool,
}

/// Outcome of applying a [`WatchPollBatch`] incrementally to the local snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DeltaApplyOutcome {
    /// Every event (and any `Bookmark` cursor update) was applied incrementally;
    /// callers should reconnect from `cursor_rv` without a full snapshot refetch.
    Applied {
        cursor_rv: u64,
        deltas_applied: usize,
        was_bookmark_updated: bool,
    },
    /// Watch cursor was evicted (`410 Gone`), regressed, or an event requires a
    /// full `/v1/snapshot` reload.
    FullResyncRequired { reason: String },
}

#[must_use]
pub(crate) fn empty_snapshot(
    dispatch_state: String,
    error: Option<String>,
) -> kiln_ui_core::fleet_snapshot::CockpitSnapshot {
    kiln_ui_core::fleet_snapshot::CockpitSnapshot {
        machines: Vec::new(),
        claims: Vec::new(),
        work: Vec::new(),
        panes: Vec::new(),
        dispatch_state,
        error,
        observed_at_ms: 0,
        head_rv: 0,
        finalizers: Vec::new(),
        work_ready_unclaimed: 0,
        work_total_ranked: 0,
        work_truncated: false,
    }
}
