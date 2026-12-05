/// Parsed operator action submitted via `POST /cockpit/action`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Action {
    DrainMachine {
        machine: String,
        draining: bool,
    },
    PauseMachine {
        machine: String,
        pause: bool,
    },
    FinalizerForceClear {
        attempt: String,
        key: String,
        reason: String,
    },
    ClaimRenew {
        identity: String,
        fence: u64,
    },
    ClaimRelease {
        identity: String,
        fence: u64,
    },
    DispatchPause,
    DispatchResume,
    MergeTrainPause {
        reason: Option<String>,
    },
    MergeTrainResume,
    MergeTrainFlush,
    MergeTrainDequeue {
        pr_number: u64,
        reason: Option<String>,
    },
    MergeTrainMoveTop {
        pr_number: u64,
    },
    CairnSyncAll,
    SlurmLaunchCairnDag {
        repository: String,
        root_change_id: Option<String>,
        agent_kind: String,
        partition: Option<String>,
        dry_run: bool,
    },
    EgglogVerify {
        payload: String,
    },
    MantleCanary,
    MantleBuild {
        project: String,
    },
}

/// Live fleet & cockpit telemetry bundle passed into [`crate::cockpit::render_html_full`].
#[derive(Debug, Default)]
pub struct RenderData<'a> {
    pub service_label: &'a str,
    pub can_mutate: bool,
    pub observed_ms: u64,
    pub machines_json: Option<&'a serde_json::Value>,
    pub claims_json: Option<&'a serde_json::Value>,
    pub dispatch_json: Option<&'a serde_json::Value>,
    pub drift_json: Option<&'a serde_json::Value>,
    pub scheduling_json: Option<&'a serde_json::Value>,
    pub finalizers_json: Option<&'a serde_json::Value>,
    pub slurm_json: Option<&'a serde_json::Value>,
    pub cairn_json: Option<&'a serde_json::Value>,
    pub work_json: Option<&'a serde_json::Value>,
    pub fairness_json: Option<&'a serde_json::Value>,
    pub merge_train_json: Option<&'a serde_json::Value>,
    pub head_rv: u64,
    pub run_count: usize,
    pub notice: Option<&'a str>,
    pub egglog_payload: Option<&'a str>,
    pub egglog_result: Option<&'a str>,
    pub mantle_snapshot: Option<&'a kiln_ui_core::mantle_snapshot::MantleStatusSnapshot>,
}
