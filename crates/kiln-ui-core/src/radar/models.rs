//! Normalized fleet telemetry, claim, work, watch, finalizer, and combined cockpit models.

/// Normalized machine telemetry row parsed from `/v1/machines` or `/api/fleet/machines`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MachineSnapshot {
    pub name: alloc::string::String,
    pub health: alloc::string::String,
    pub draining: bool,
    pub cpu_pct: Option<u64>,
    pub mem_pct: Option<u64>,
    pub gpu_pct: Option<u64>,
    pub overloaded: bool,
    /// Optional drift state (`in_sync`, `drifted`, `degraded`, `unknown`).
    #[serde(default = "crate::defaults::none")]
    pub drift_state: Option<alloc::string::String>,
    /// Optional pause reason when explicitly paused.
    #[serde(default = "crate::defaults::none")]
    pub pause_reason: Option<alloc::string::String>,
    /// Number of active static taints on this machine.
    #[serde(default = "crate::defaults::zero_usize")]
    pub taint_count: usize,
}

impl MachineSnapshot {
    /// Returns `true` when `filter` matches this machine's name, health, or drift state.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        super::matches_filter(&self.name, filter)
            || super::matches_filter(&self.health, filter)
            || self
                .drift_state
                .as_deref()
                .is_some_and(|drift| super::matches_filter(drift, filter))
    }
}

/// Normalized attempt finalizer row parsed from `/v1/finalizers` or `/v1/snapshot`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FinalizerSnapshot {
    pub attempt: alloc::string::String,
    pub phase: alloc::string::String,
    pub pending_count: usize,
    pub stuck_key: Option<alloc::string::String>,
    pub last_error: Option<alloc::string::String>,
}

/// One typed watch delta frame parsed from `/v1/watch`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WatchDelta {
    pub rv: u64,
    pub kind: alloc::string::String,
    pub resource: alloc::string::String,
    pub key: alloc::string::String,
}

/// Parsed response from `/v1/watch?since=<rv>`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WatchBatch {
    pub head_rv: u64,
    pub events: alloc::vec::Vec<WatchDelta>,
    pub resync_required: bool,
}

/// Normalized lease/claim row parsed from `/v1/claims` or `/api/fleet/claims`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ClaimSnapshot {
    pub identity: alloc::string::String,
    pub scope: alloc::string::String,
    pub holder: alloc::string::String,
    pub fence: u64,
    pub purpose: alloc::string::String,
    #[serde(default = "crate::defaults::none")]
    pub expires_ms: Option<u64>,
    #[serde(default = "crate::defaults::none")]
    pub state: Option<alloc::string::String>,
}

impl ClaimSnapshot {
    /// Returns `true` when `filter` matches this claim's scope, holder, or purpose.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        super::matches_filter(&self.scope, filter)
            || super::matches_filter(&self.holder, filter)
            || super::matches_filter(&self.purpose, filter)
    }
}

/// Normalized queue work item parsed from `/v1/work` or `/api/fleet/work`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct WorkSnapshot {
    pub repository: alloc::string::String,
    pub title: alloc::string::String,
    pub priority: u64,
    pub blocked: bool,
    pub interactive: bool,
    #[serde(default = "crate::defaults::false_flag")]
    pub exhausted: bool,
    #[serde(default = "crate::defaults::zero_u32")]
    pub attempt_count: u32,
    #[serde(default = "crate::defaults::empty_string")]
    pub dispatch_target: alloc::string::String,
    #[serde(default = "crate::defaults::none")]
    pub deferral_reason: Option<alloc::string::String>,
    #[serde(default = "crate::defaults::empty_vec")]
    pub permitted_paths: alloc::vec::Vec<alloc::string::String>,
    #[serde(default = "crate::defaults::empty_string")]
    pub source_kind: alloc::string::String,
}

impl WorkSnapshot {
    /// Returns `true` when `filter` matches this work item's repository, title,
    /// dispatch target, source kind, or deferral reason.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        super::matches_filter(&self.repository, filter)
            || super::matches_filter(&self.title, filter)
            || super::matches_filter(&self.dispatch_target, filter)
            || super::matches_filter(&self.source_kind, filter)
            || self
                .deferral_reason
                .as_deref()
                .is_some_and(|reason| super::matches_filter(reason, filter))
    }
}

/// Combined fleet snapshot displayed by the Steering Cockpit.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CockpitSnapshot {
    pub machines: alloc::vec::Vec<MachineSnapshot>,
    pub claims: alloc::vec::Vec<ClaimSnapshot>,
    pub work: alloc::vec::Vec<WorkSnapshot>,
    pub panes: alloc::vec::Vec<super::PaneSnapshot>,
    pub dispatch_state: alloc::string::String,
    pub error: Option<alloc::string::String>,
    pub observed_at_ms: u64,
    #[serde(default = "crate::defaults::zero_u64")]
    pub head_rv: u64,
    #[serde(default = "crate::defaults::empty_vec")]
    pub finalizers: alloc::vec::Vec<FinalizerSnapshot>,
    #[serde(default = "crate::defaults::zero_u32")]
    pub work_ready_unclaimed: u32,
    #[serde(default = "crate::defaults::zero_u32")]
    pub work_total_ranked: u32,
    #[serde(default = "crate::defaults::false_flag")]
    pub work_truncated: bool,
}

impl CockpitSnapshot {
    /// Return machines matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_machines(&self, filter: &str) -> alloc::vec::Vec<&MachineSnapshot> {
        self.machines.iter().filter(|m| m.matches(filter)).collect()
    }

    /// Return claims matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_claims(&self, filter: &str) -> alloc::vec::Vec<&ClaimSnapshot> {
        self.claims.iter().filter(|c| c.matches(filter)).collect()
    }

    /// Return work items matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_work(&self, filter: &str) -> alloc::vec::Vec<&WorkSnapshot> {
        self.work.iter().filter(|w| w.matches(filter)).collect()
    }

    /// Return panes matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_panes(&self, filter: &str) -> alloc::vec::Vec<&super::PaneSnapshot> {
        self.panes.iter().filter(|p| p.matches(filter)).collect()
    }
}
