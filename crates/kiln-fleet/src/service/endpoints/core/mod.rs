//! Core service state, constants, shared types, and internal error wrapper.

pub(in crate::gateway) mod auth;
pub(in crate::gateway) mod boot;
pub(in crate::gateway) mod catalog;
pub(in crate::gateway) mod diag;
pub(crate) mod mux;
pub(in crate::gateway) mod policy;

pub const API_VERSION: &str = "v1";
pub const MAX_LISTED_WORK: usize = 500;
pub const MAX_LISTED_ATTEMPTS: usize = 256;
pub const MAX_LISTED_DECISIONS: usize = 256;
pub const MS_PER_MINUTE: u64 = 60_000;
/// Handoffs name a full SHA-1 commit, the only form the herdr receipt admits.
pub const HANDOFF_COMMIT_HEX: usize = 40;
/// A probe expires after three dispatch intervals without a new observation.
pub(in crate::gateway) const MACHINE_STALE_TICKS: u64 = 3;
// Core sends heartbeats every fifteen seconds; missing two expires the view.
pub(in crate::gateway) const CORE_STALE_MS: u64 = 30_000;
/// Maximum long-poll wait accepted by `/v1/watch` and `/v1/version`.
pub const MAX_WATCH_WAIT_MS: u64 = 30_000;
/// Maximum wake iterations for long-poll watch/version loops.
pub(in crate::gateway) const MAX_WATCH_WAIT_SPINS: u32 = 1_024;
/// Keep the escaped JSON transcript below the smallest Web bridge response cap.
pub(in crate::gateway) const MAX_WINDOW_TEXT_BYTES: usize = 24 * 1_024;
/// Raw bound for a visible-screen ANSI snapshot sent to the browser viewer.
pub(in crate::gateway) const MAX_WINDOW_ANSI_BYTES: usize = 64 * 1_024;
/// Bounded count of work tenant/owner attribution records cached in memory.
pub(in crate::gateway) const MAX_WORK_META_ENTRIES: usize = 4_096;
/// Maximum byte length of a `POST /v1/presence` view label.
pub(in crate::gateway) const MAX_PRESENCE_VIEW_BYTES: usize = 64;
/// Maximum number of distinct hosts retained in [`WatchdogProbeInbox`], and
/// maximum undrained pending probes buffered between dispatcher ticks.
pub const MAX_INGESTED_WATCHDOG_PROBES: usize = 64;

/// Boxed HTTP error response wrapper to keep `Result` error variants small.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::gateway) struct ReplyErr(pub(in crate::gateway) Box<crate::http::Response>);

impl ReplyErr {
    pub(in crate::gateway) fn into_response(self) -> crate::http::Response {
        *self.0
    }
}

impl From<crate::http::Response> for ReplyErr {
    fn from(response: crate::http::Response) -> Self {
        Self(Box::new(response))
    }
}

pub(in crate::gateway) type Handled = Result<crate::http::Response, ReplyErr>;

pub(in crate::gateway) fn err_reply(
    status: u16,
    code: &str,
    message: impl Into<String>,
) -> ReplyErr {
    ReplyErr(Box::new(crate::http::Response::error(
        status, code, message,
    )))
}

pub(in crate::gateway) fn checked_out(
    pool: &crate::store::PooledImplementer,
) -> Result<&kiln_implementer::Implementer, ReplyErr> {
    pool.implementer()
        .map_err(|error| diag::store_error(&error).into())
}

pub(in crate::gateway) fn checked_out_mut(
    pool: &mut crate::store::PooledImplementer,
) -> Result<&mut kiln_implementer::Implementer, ReplyErr> {
    pool.implementer_mut()
        .map_err(|error| diag::store_error(&error).into())
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::gateway) struct WorkMeta {
    pub(in crate::gateway) tenant: Option<String>,
    pub(in crate::gateway) owner: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::gateway) struct WorkFilter {
    pub(in crate::gateway) repo: Option<String>,
    pub(in crate::gateway) owner: Option<String>,
    pub(in crate::gateway) tenant: Option<String>,
    pub(in crate::gateway) mine_principal: Option<String>,
}

impl WorkFilter {
    pub(in crate::gateway) const fn empty() -> Self {
        Self {
            repo: None,
            owner: None,
            tenant: None,
            mine_principal: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::gateway) struct WorkPayloadOptions {
    pub(in crate::gateway) limit: Option<usize>,
    pub(in crate::gateway) cursor: Option<usize>,
    pub(in crate::gateway) include_cursor: bool,
    pub(in crate::gateway) slim: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(in crate::gateway) struct WorkListQuery {
    pub(in crate::gateway) filter: Option<WorkFilter>,
    pub(in crate::gateway) limit: Option<usize>,
    pub(in crate::gateway) cursor: Option<usize>,
}

/// Verified parameters returned by [`Service::authorize_pane_stream`] for the
/// async SSE PTY streamer in `server.rs`.
#[derive(Clone, Debug)]
pub struct AuthorizedPaneStream {
    pub connection_id: String,
    pub principal: String,
    pub machine: String,
    pub pane_id: String,
    pub attach_spec: Result<crate::pane_hub::PaneAttachSpec, String>,
}

#[derive(Debug)]
pub(in crate::gateway) struct HostObservations {
    pub(in crate::gateway) latest:
        std::collections::BTreeMap<String, crate::core_observer::CoreHost>,
    pub(in crate::gateway) observed_at_ms: Option<u64>,
    pub(in crate::gateway) last_seen: std::collections::BTreeMap<String, u64>,
    pub(in crate::gateway) is_invalidated: bool,
}

impl HostObservations {
    pub(in crate::gateway) const fn empty() -> Self {
        Self {
            latest: std::collections::BTreeMap::new(),
            observed_at_ms: None,
            last_seen: std::collections::BTreeMap::new(),
            is_invalidated: false,
        }
    }

    pub(in crate::gateway) fn update(
        &mut self,
        incoming: Option<std::collections::BTreeMap<String, crate::core_observer::CoreHost>>,
        now: u64,
    ) {
        let Some(incoming) = incoming else {
            self.is_invalidated = true;
            return;
        };
        for (machine, observation) in &incoming {
            if observation.connected {
                self.last_seen.insert(machine.clone(), now);
            }
        }
        self.latest = incoming;
        self.observed_at_ms = Some(now);
        self.is_invalidated = false;
    }

    pub(in crate::gateway) fn project(&self, machine: &str, now: u64) -> serde_json::Value {
        let last_seen = self.last_seen.get(machine).copied();
        let row = self.latest.get(machine);
        let is_fresh = !self.is_invalidated
            && self
                .observed_at_ms
                .and_then(|at| now.checked_sub(at))
                .is_some_and(|age| age < CORE_STALE_MS);
        let state = match (is_fresh, row, last_seen) {
            (true, Some(row), _) if row.connected => "reporting",
            (_, _, Some(_)) => "stale",
            (true, None, _) => "not_reporting",
            _ => "unreachable",
        };
        let reporting = row.filter(|_| state == "reporting");
        serde_json::json!({
            "state": state,
            "observed_at_ms": row.and(self.observed_at_ms).or(last_seen),
            "last_seen_at_ms": last_seen,
            "terminals": reporting.and_then(|row| row.terminals),
            "statuses": reporting.and_then(|row| row.statuses.as_ref()),
        })
    }

    /// Return the live `events.subscribe`-backed Herdr Core pane snapshot for
    /// `machine` when the observer mirror is fresh and connected, together with
    /// the observation timestamp in milliseconds.
    pub(in crate::gateway) fn live_panes(
        &self,
        machine: &str,
        now: u64,
    ) -> Option<(Vec<kiln_fleet_core::wire_types::WireHerdrPane>, u64)> {
        if self.is_invalidated {
            return None;
        }
        let observed_at = self.observed_at_ms?;
        let age = now.checked_sub(observed_at)?;
        if age >= CORE_STALE_MS {
            return None;
        }
        let row = self.latest.get(machine)?;
        if !row.connected {
            return None;
        }
        Some((row.panes.clone(), observed_at))
    }
}

#[derive(Debug)]
pub(in crate::gateway) struct MachineObservation {
    pub(in crate::gateway) has_route: bool,
    pub(in crate::gateway) observed_at_ms: Option<u64>,
    pub(in crate::gateway) last_seen_at_ms: Option<u64>,
    pub(in crate::gateway) sessions: Option<usize>,
    pub(in crate::gateway) load: Option<kiln_adapter_herdr::MachineLoad>,
    pub(in crate::gateway) pressure: Option<kiln_adapter_herdr::HostPressure>,
}

/// One ingested `onix-watchdog` health probe together with its ingestion
/// timestamp and immediate fail-closed gate evaluation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub(crate) struct IngestedWatchdogProbe {
    pub(crate) probe: kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
    pub(crate) ingested_at_ms: u64,
    pub(crate) evaluation: kiln_fleet_core::canary_rollout::WatchdogGateEvaluation,
}

/// Bounded in-memory inbox storing the latest `onix-watchdog` health probe per
/// host (up to [`MAX_INGESTED_WATCHDOG_PROBES`], evicting the oldest host on
/// overflow) plus a bounded pending queue drained by the autonomous rollout
/// dispatcher loop.
#[derive(Debug, Default)]
pub(in crate::gateway) struct WatchdogProbeInbox {
    next_seq: u64,
    latest: std::collections::BTreeMap<String, (u64, IngestedWatchdogProbe)>,
    pending: std::collections::VecDeque<IngestedWatchdogProbe>,
}

impl WatchdogProbeInbox {
    pub(in crate::gateway) const fn empty() -> Self {
        Self {
            next_seq: 0,
            latest: std::collections::BTreeMap::new(),
            pending: std::collections::VecDeque::new(),
        }
    }

    pub(in crate::gateway) fn record(
        &mut self,
        probe: kiln_fleet_core::canary_rollout::WatchdogHealthProbe,
        policy: Option<kiln_fleet_core::canary_rollout::WatchdogGatePolicy>,
        now_ms: u64,
    ) -> kiln_fleet_core::canary_rollout::WatchdogGateEvaluation {
        let effective_policy = policy.as_ref().cloned().unwrap_or_default();
        let evaluation = kiln_fleet_core::canary_rollout::evaluate_watchdog_health_gate(
            &probe,
            &effective_policy,
        );
        let host = probe.host.clone();
        let entry = IngestedWatchdogProbe {
            probe,
            policy,
            ingested_at_ms: now_ms,
            evaluation: evaluation.clone(),
        };
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        if !self.latest.contains_key(&host)
            && self.latest.len() >= MAX_INGESTED_WATCHDOG_PROBES
            && let Some(oldest_host) = self
                .latest
                .iter()
                .min_by_key(|(_, (entry_seq, record))| (record.ingested_at_ms, *entry_seq))
                .map(|(key, _)| key.clone())
        {
            let _ = self.latest.remove(&oldest_host);
        }
        let _ = self.latest.insert(host, (seq, entry.clone()));
        while self.pending.len() >= MAX_INGESTED_WATCHDOG_PROBES {
            let _ = self.pending.pop_front();
        }
        self.pending.push_back(entry);
        evaluation
    }

    pub(in crate::gateway) fn drain_entries(&mut self) -> Vec<IngestedWatchdogProbe> {
        self.pending.drain(..).collect()
    }

    pub(in crate::gateway) fn latest_entries(&self) -> Vec<IngestedWatchdogProbe> {
        self.latest
            .values()
            .map(|(_, entry)| entry.clone())
            .collect()
    }
}

/// Default bounded capacity of the per-`(repo, commit_sha, arch)` speculative
/// work-ticket deduplication ring reported in [`RolloutLoopSnapshot`].
pub const ROLLOUT_DEDUP_RING_CAPACITY: usize = 128;

/// Maximum byte length of `last_observed_head` stored in [`RolloutLoopSnapshot`]
/// and `vcs_head` stored in [`RolloutTransitionEvent`].
pub const MAX_ROLLOUT_OBSERVED_HEAD_BYTES: usize = 128;

/// Bounded capacity of the chronological rollout transition audit ring stored in
/// `AutonomousRolloutState` and projected in [`RolloutLoopSnapshot`].
pub const ROLLOUT_TRANSITION_RING_CAPACITY: usize = 64;

/// Maximum byte length of `host` stored in [`RolloutTransitionEvent`].
pub const MAX_ROLLOUT_TRANSITION_HOST_BYTES: usize = 128;

/// Maximum byte length of `detail` stored in [`RolloutTransitionEvent`].
pub const MAX_ROLLOUT_TRANSITION_DETAIL_BYTES: usize = 256;

/// Strongly typed autonomous rollout state-transition categories recorded in the
/// bounded rollout transition audit ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RolloutTransitionKind {
    VcsHeadObserved,
    SpeculativeTicketsPlanned,
    SpeculativeWorkAdmitted,
    WatchdogCanaryAdvanced,
    WatchdogCanaryRolledBack,
    PolicyModeSynced,
}

/// One bounded, chronologically ordered autonomous rollout transition audit event.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RolloutTransitionEvent {
    /// Monotonically increasing 1-based sequence counter across the lifetime of
    /// the rollout loop (never wraps or resets on ring eviction).
    pub seq: u64,
    /// Observation timestamp in Unix milliseconds.
    pub observed_ms: u64,
    /// Transition category.
    pub kind: RolloutTransitionKind,
    /// Target fleet host, when applicable (bounded to `<= 128` UTF-8 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// Target VCS head revision, when applicable (bounded to `<= 128` UTF-8 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vcs_head: Option<String>,
    /// Concise human/machine summary (bounded to `<= 256` UTF-8 bytes).
    pub detail: String,
}

/// Bounded live telemetry snapshot published by
/// [`crate::orchestrate::runner::cycle::Dispatcher`] into [`Service`] after each
/// autonomous rollout tick or reconciliation step.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RolloutLoopSnapshot {
    pub ticks_total: u64,
    pub last_tick_ms: Option<u64>,
    pub last_observed_head: Option<String>,
    pub speculative_tickets_planned_total: u64,
    pub speculative_tickets_admitted_total: u64,
    pub speculative_tickets_deduped_total: u64,
    pub dedup_ring_len: usize,
    pub dedup_ring_capacity: usize,
    pub watchdog_probes_drained_total: u64,
    pub watchdog_advances_total: u64,
    pub watchdog_rollbacks_total: u64,
    pub last_watchdog_outcome: Option<String>,
    pub transitions_total: u64,
    pub transition_ring_capacity: usize,
    #[serde(default)]
    pub recent_transitions: Vec<RolloutTransitionEvent>,
    /// Echoed incremental transition cursor when `since_seq` was supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filtered_since_seq: Option<u64>,
    /// True when `since_seq` was supplied and one or more transitions between
    /// `since_seq + 1` and the oldest retained ring entry were already evicted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_gap_detected: Option<bool>,
}

impl RolloutLoopSnapshot {
    /// Project a bounded incremental transition view for an optional `since_seq`
    /// cursor while preserving `transitions_total` and `transition_ring_capacity`.
    ///
    /// When `since_seq` is `None`, the snapshot remains 100% backwards-compatible
    /// with `filtered_since_seq` and `cursor_gap_detected` omitted from JSON.
    #[must_use]
    pub fn with_since_seq(mut self, since_seq: Option<u64>) -> Self {
        let Some(cursor) = since_seq else {
            self.filtered_since_seq = None;
            self.cursor_gap_detected = None;
            return self;
        };
        let gap_detected = self.transitions_total > 0
            && self
                .recent_transitions
                .first()
                .is_some_and(|oldest| oldest.seq.saturating_sub(1) > cursor);
        self.recent_transitions.retain(|event| event.seq > cursor);
        self.filtered_since_seq = Some(cursor);
        self.cursor_gap_detected = Some(gap_detected);
        self
    }
}

impl Default for RolloutLoopSnapshot {
    fn default() -> Self {
        Self {
            ticks_total: 0,
            last_tick_ms: None,
            last_observed_head: None,
            speculative_tickets_planned_total: 0,
            speculative_tickets_admitted_total: 0,
            speculative_tickets_deduped_total: 0,
            dedup_ring_len: 0,
            dedup_ring_capacity: ROLLOUT_DEDUP_RING_CAPACITY,
            watchdog_probes_drained_total: 0,
            watchdog_advances_total: 0,
            watchdog_rollbacks_total: 0,
            last_watchdog_outcome: None,
            transitions_total: 0,
            transition_ring_capacity: ROLLOUT_TRANSITION_RING_CAPACITY,
            recent_transitions: Vec::new(),
            filtered_since_seq: None,
            cursor_gap_detected: None,
        }
    }
}

/// Shared service state for the API and the dispatch thread.
#[derive(Debug)]
pub struct Service {
    pub config: std::sync::Arc<crate::config::FleetConfig>,
    pub store: crate::store::Store,
    pub identity: crate::identity::PeerIdentity,
    pub swarm: Option<std::sync::Arc<crate::swarm::SwarmLink>>,
    pub linear_mirror: Option<std::sync::Arc<kiln_adapter_linear::mirror::LinearClaimMirror>>,
    pub clock: fn() -> u64,
    pub(in crate::gateway) machine_observations:
        std::sync::Mutex<std::collections::BTreeMap<String, MachineObservation>>,
    pub(in crate::gateway) core_observations: std::sync::Mutex<HostObservations>,
    pub(in crate::gateway) controls: crate::controls::ControlStore,
    pub(in crate::gateway) herdr: std::sync::RwLock<Option<kiln_adapter_herdr::HerdrClient>>,
    pub(in crate::gateway) rex: std::sync::RwLock<Option<kiln_adapter_rex::RexClient>>,
    pub(in crate::gateway) last_tick: std::sync::RwLock<Option<crate::controls::TickSummary>>,
    /// Condvar for synchronous long-poll waiters; the epoch is always bumped
    /// under this mutex together with `watch_epoch_tx`.
    pub(in crate::gateway) watch_notifier:
        std::sync::Arc<(std::sync::Mutex<u64>, std::sync::Condvar)>,
    /// Lock-free epoch view for readers and push-based async subscribers.
    pub(in crate::gateway) watch_epoch_tx: tokio::sync::watch::Sender<u64>,
    /// Unified control-plane readiness; absent outside unified mode.
    pub(in crate::gateway) control_plane:
        std::sync::OnceLock<std::sync::Arc<crate::orchestrate::plane::ControlPlaneStatus>>,
    /// Unified-plane Molten Raft voter; absent outside `--cluster-*` mode.
    /// When present, replicated claim/work commits pass its leader fence.
    pub(in crate::gateway) cluster:
        std::sync::OnceLock<std::sync::Arc<crate::orchestrate::plane::ClusterCoordinator>>,
    /// Ingress to the CI trigger actor; absent unless unified mode runs one.
    pub(in crate::gateway) ci_triggers:
        std::sync::OnceLock<crate::orchestrate::triggers::TriggerHandle>,
    pub(in crate::gateway) watch_hub:
        std::sync::RwLock<kiln_http_shell::watch_hub::WatchHub<String>>,
    pub(in crate::gateway) watch_publish_rv: std::sync::Mutex<u64>,
    pub(in crate::gateway) workload_issuer:
        std::sync::Mutex<crate::workload_identity::WorkloadIdentityIssuer>,
    pub(in crate::gateway) workload_identity_key_path: Option<std::path::PathBuf>,
    pub(in crate::gateway) live_policy:
        std::sync::RwLock<kiln_fleet_core::live_policy::LivePolicyState>,
    pub(in crate::gateway) merge_train: crate::merge_train::MergeTrainStore,
    pub(crate) projects: crate::projects::ProjectRegistry,
    pub(in crate::gateway) pane_leases:
        std::sync::Mutex<kiln_fleet_core::multi_user::PaneLeaseRegistry>,
    pub(in crate::gateway) pane_cache: crate::pane_hub::PaneCache,
    pub(in crate::gateway) pane_stream_broker: std::sync::Arc<crate::pane_hub::PaneStreamBroker>,
    pub(in crate::gateway) hc_connections: crate::hc_connections::HcConnectionStore,
    pub(in crate::gateway) work_meta:
        std::sync::Mutex<std::collections::BTreeMap<String, WorkMeta>>,
    pub(in crate::gateway) slurm: std::sync::Arc<crate::slurm::SlurmClusterBridge>,
    pub(in crate::gateway) slurm_provisioner:
        std::sync::Arc<crate::autoscaler::SlurmComputeProvisioner>,
    pub(in crate::gateway) raft_noop_sweeps_total: std::sync::atomic::AtomicU64,
    pub(in crate::gateway) watchdog_probes: std::sync::Mutex<WatchdogProbeInbox>,
    pub(in crate::gateway) rollout_loop_snapshot: std::sync::RwLock<RolloutLoopSnapshot>,
    pub(crate) schedule_adapter:
        crate::orchestrate::plane::cluster::schedule::AspenDurableScheduleAdapter,
    /// Lazily initialized, service-scoped persistent live Cloud Hypervisor
    /// guest-move provider holding durable Raft placement fence watermarks,
    /// Lattice reconnect monotonic watermarks, and the verified checkpoint ledger.
    pub(crate) live_guest_move_provider: std::sync::Mutex<
        Option<
            std::sync::Arc<
                std::sync::Mutex<crate::orchestrate::migration::CloudHypervisorGuestMoveProvider>,
            >,
        >,
    >,
}
