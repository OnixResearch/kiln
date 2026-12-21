//! Bounded concurrent lane execution for [`super::Dispatcher::run`].
//!
//! Splits the serial phases of [`super::Dispatcher::tick`] into independent,
//! bounded worker lanes so slow host convergence (`DeployDriver`), Cairn
//! auto-import scans, foreign-swarm mirror queries, or speculative merge-train
//! subprocesses never stall claim expiry or ready work dispatch:
//!
//! 1. **Fast Control Lane** (caller thread): expired-attempt recovery, claim
//!    expiry sweeps, `fleet_watch_log` delta publication onto `WatchHub`, and
//!    Herdr session/work dispatch.
//! 2. **Foreign-Swarm Mirror Lane** (`kiln-dispatch-foreign-mirror`): refreshes
//!    `swarm-news` articles into a shared bounded snapshot and posts pending
//!    claim mirror updates using its own SQLite connection.
//! 3. **Autonomous Reconcile Lane** (`kiln-dispatch-reconcile`): runs drift
//!    convergence and finalizer cleanup with its own SQLite connection and the
//!    dispatcher's [`crate::reconcile_exec::ReconcileExecutor`].
//! 4. **Cairn Auto-Import Lane** (`kiln-dispatch-cairn-import`): runs bounded
//!    periodic Cairn spec/task imports on a pooled SQLite connection.
//! 5. **Maintenance Lane** (`kiln-dispatch-maintenance`): runs the autonomous
//!    swarm watchdog/failover pass and the speculative merge-train driver on
//!    its own SQLite connection.
//!
//! Each lane checks a typed [`CoordinatorLeaseGate`] seam before mutating
//! durable state so multi-host deployments can plug in Aspen/Molten leadership
//! leases (`molten-coordination-core` / `molten-raft-core` fencing tokens)
//! while single-host coordinators run directly via
//! [`SingleHostCoordinatorLease`].

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Hard upper bound on concurrent background maintenance threads spawned by
/// [`super::Dispatcher::run`] (excluding the fast control lane on the caller thread).
pub(crate) const MAX_BACKGROUND_DISPATCHER_LANES: usize = 4;

/// Maximum sleep slice when an external `AtomicBool` shutdown flag is attached
/// so test or host-initiated shutdown wakes promptly even under long `tick_ms`.
const EXTERNAL_STOP_POLL_SLICE_MS: u64 = 25;

/// Logical concurrent lane driven by [`super::Dispatcher::run`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum DispatcherLane {
    /// Claim expiry sweep, expired-attempt recovery, watch delta publish, and Herdr work dispatch.
    FastControl,
    /// Asynchronous `swarm-news` foreign-claim refresh and outbound claim mirroring.
    ForeignSwarmMirror,
    /// Autonomous host drift rollout and finalizer cleanup convergence.
    AutonomousReconcile,
    /// Periodic Cairn change/task auto-import across enrolled repositories.
    CairnAutoImport,
    /// Autonomous swarm watchdog/failover and speculative merge-train stepping.
    SwarmAndMergeTrain,
}

impl DispatcherLane {
    /// Stable wire/log identifier for this lane.
    #[must_use]
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::FastControl => "fast_control",
            Self::ForeignSwarmMirror => "foreign_swarm_mirror",
            Self::AutonomousReconcile => "autonomous_reconcile",
            Self::CairnAutoImport => "cairn_auto_import",
            Self::SwarmAndMergeTrain => "swarm_and_merge_train",
        }
    }
}

/// Typed leadership lease granting one coordinator authority to drive a
/// [`DispatcherLane`] under a monotonic fencing token.
///
/// Mirrors the Aspen/Molten coordination lease contract
/// (`molten-coordination-core` / `molten-raft-core`) so multi-host clusters can
/// gate dispatcher mutations behind replicated leader election while keeping
/// `kiln-fleet` free of direct consensus transport coupling.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LeadershipLease {
    pub(crate) leader: String,
    pub(crate) epoch: u64,
    pub(crate) fencing_token: u64,
    pub(crate) expires_at_ms: Option<u64>,
}

/// Coordination seam consulted by each concurrent dispatcher lane before
/// committing durable state transitions.
pub(crate) trait CoordinatorLeaseGate: Send + Sync + std::fmt::Debug {
    /// Acquire or confirm leadership for `lane` at `now_ms`.
    ///
    /// Returning `None` instructs the lane to fail closed and skip mutations
    /// until leadership is acquired.
    fn acquire_lease(&self, lane: DispatcherLane, now_ms: u64) -> Option<LeadershipLease>;

    /// Validate that `lease` still holds active leadership and satisfies
    /// `lease.fencing_token >= last_committed_fence` before committing a durable
    /// mutation (sweep, dispatch, reconcile, mirror, or maintenance).
    ///
    /// Rejects stale-leader or superseded-token mutations fail-closed.
    fn validate_mutation_fence(
        &self,
        lease: &LeadershipLease,
        lane: DispatcherLane,
        now_ms: u64,
    ) -> Result<u64, String>;
}

/// Default single-host [`CoordinatorLeaseGate`] granting an epoch-scoped
/// fencing token to the configured local coordinator machine.
///
/// All concurrent dispatcher lanes share the same active epoch token so fast
/// control ticks never spuriously invalidate slower concurrent lanes
/// (`ForeignSwarmMirror`, `AutonomousReconcile`, etc.) with
/// `stale_fencing_token`. The epoch only advances on a real leadership or term
/// transition via [`Self::advance_epoch`].
#[derive(Debug)]
pub(crate) struct SingleHostCoordinatorLease {
    machine: String,
    epoch: AtomicU64,
    last_committed_fence: AtomicU64,
}

impl SingleHostCoordinatorLease {
    #[must_use]
    pub(crate) fn new(machine: impl Into<String>) -> Self {
        Self {
            machine: machine.into(),
            epoch: AtomicU64::new(1),
            last_committed_fence: AtomicU64::new(0),
        }
    }

    /// Advance the coordinator epoch on a real leadership/term transition,
    /// fencing out any leases issued under prior epochs.
    #[cfg(test)]
    pub(crate) fn advance_epoch(&self) -> u64 {
        let next = self.epoch.fetch_add(1, Ordering::AcqRel).saturating_add(1);
        self.last_committed_fence.fetch_max(next, Ordering::AcqRel);
        next
    }
}

impl CoordinatorLeaseGate for SingleHostCoordinatorLease {
    fn acquire_lease(&self, _lane: DispatcherLane, _now_ms: u64) -> Option<LeadershipLease> {
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch == 0 {
            return None;
        }
        Some(LeadershipLease {
            leader: self.machine.clone(),
            epoch,
            fencing_token: epoch,
            expires_at_ms: None,
        })
    }

    fn validate_mutation_fence(
        &self,
        lease: &LeadershipLease,
        _lane: DispatcherLane,
        _now_ms: u64,
    ) -> Result<u64, String> {
        if lease.leader != self.machine {
            return Err(format!(
                "stale_leader_fence: lease leader {} does not match local coordinator {}",
                lease.leader, self.machine
            ));
        }
        let current_epoch = self.epoch.load(Ordering::Acquire);
        if lease.epoch < current_epoch || lease.fencing_token < current_epoch {
            return Err(format!(
                "stale_fencing_token: presented epoch/token ({}/{}) is below active epoch {current_epoch}",
                lease.epoch, lease.fencing_token
            ));
        }
        let floor = self.last_committed_fence.load(Ordering::Acquire);
        if lease.fencing_token == 0 || lease.fencing_token < floor {
            return Err(format!(
                "stale_fencing_token: presented token {} is below last committed fence {floor}",
                lease.fencing_token
            ));
        }
        self.last_committed_fence
            .fetch_max(lease.fencing_token, Ordering::AcqRel);
        Ok(lease.fencing_token)
    }
}

/// Predicate returning an optional monotonic fencing token when the local
/// coordinator holds leadership for `(lane_name, now_ms)`.
pub(crate) type LeadershipCheckFn = dyn Fn(&str, u64) -> Option<u64> + Send + Sync;

/// Adapter wrapping an external leadership predicate `(lane_name, now_ms) -> Option<fencing_token>`
/// (for Aspen/Molten host bridges or integration tests).
pub(crate) struct ClosureCoordinatorLease {
    machine: String,
    predicate: Arc<LeadershipCheckFn>,
    last_committed_fence: AtomicU64,
}

impl std::fmt::Debug for ClosureCoordinatorLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClosureCoordinatorLease")
            .field("machine", &self.machine)
            .field(
                "last_committed_fence",
                &self.last_committed_fence.load(Ordering::Acquire),
            )
            .finish_non_exhaustive()
    }
}

impl ClosureCoordinatorLease {
    #[must_use]
    pub(crate) fn new(machine: impl Into<String>, predicate: Arc<LeadershipCheckFn>) -> Self {
        Self {
            machine: machine.into(),
            predicate,
            last_committed_fence: AtomicU64::new(0),
        }
    }
}

impl CoordinatorLeaseGate for ClosureCoordinatorLease {
    fn acquire_lease(&self, lane: DispatcherLane, now_ms: u64) -> Option<LeadershipLease> {
        let token = (self.predicate)(lane.as_str(), now_ms)?;
        let floor = self.last_committed_fence.load(Ordering::Acquire);
        if token == 0 || token < floor {
            return None;
        }
        Some(LeadershipLease {
            leader: self.machine.clone(),
            epoch: token,
            fencing_token: token,
            expires_at_ms: None,
        })
    }

    fn validate_mutation_fence(
        &self,
        lease: &LeadershipLease,
        lane: DispatcherLane,
        now_ms: u64,
    ) -> Result<u64, String> {
        let floor = self.last_committed_fence.load(Ordering::Acquire);
        if lease.fencing_token == 0 || lease.fencing_token < floor {
            return Err(format!(
                "stale_fencing_token: presented token {} is below last committed fence {floor}",
                lease.fencing_token
            ));
        }
        let Some(live_token) = (self.predicate)(lane.as_str(), now_ms) else {
            return Err(format!(
                "stale_leader_fence: leadership lost for lane {} before commit",
                lane.as_str()
            ));
        };
        if lease.fencing_token < live_token {
            return Err(format!(
                "stale_fencing_token: presented token {} superseded by live token {live_token}",
                lease.fencing_token
            ));
        }
        self.last_committed_fence
            .fetch_max(lease.fencing_token, Ordering::AcqRel);
        Ok(lease.fencing_token)
    }
}

/// Interruptible shutdown coordinator shared across all concurrent dispatcher lanes.
#[derive(Clone, Debug)]
pub(crate) struct DispatcherShutdown {
    inner: Arc<(Mutex<bool>, Condvar)>,
    external_stop: Option<Arc<AtomicBool>>,
}

impl DispatcherShutdown {
    #[must_use]
    pub(crate) fn new(external_stop: Option<Arc<AtomicBool>>) -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
            external_stop,
        }
    }

    #[must_use]
    pub(crate) fn is_stopped(&self) -> bool {
        if self
            .external_stop
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
        {
            return true;
        }
        let (lock, _) = &*self.inner;
        lock.lock().map_or(true, |stopped| *stopped)
    }

    pub(crate) fn stop(&self) {
        if let Some(flag) = &self.external_stop {
            flag.store(true, Ordering::Release);
        }
        let (lock, cvar) = &*self.inner;
        if let Ok(mut stopped) = lock.lock() {
            *stopped = true;
            cvar.notify_all();
        }
    }

    /// Sleep up to `duration`, returning `true` immediately if shutdown is
    /// requested before `duration` elapses.
    pub(crate) fn wait_timeout(&self, duration: Duration) -> bool {
        if self.is_stopped() {
            return true;
        }
        if duration.is_zero() {
            return false;
        }
        let (lock, cvar) = &*self.inner;
        if self.external_stop.is_none() {
            let Ok(guard) = lock.lock() else {
                return true;
            };
            let Ok((guard, _)) = cvar.wait_timeout_while(guard, duration, |stopped| !*stopped)
            else {
                return true;
            };
            return *guard;
        }
        let deadline = std::time::Instant::now() + duration;
        let slice = Duration::from_millis(EXTERNAL_STOP_POLL_SLICE_MS);
        loop {
            if self.is_stopped() {
                return true;
            }
            let now = std::time::Instant::now();
            let Some(remaining) = deadline.checked_duration_since(now) else {
                return self.is_stopped();
            };
            if remaining.is_zero() {
                return self.is_stopped();
            }
            let step = remaining.min(slice);
            let Ok(guard) = lock.lock() else {
                return true;
            };
            let Ok((guard, _)) = cvar.wait_timeout_while(guard, step, |stopped| !*stopped) else {
                return true;
            };
            if *guard {
                return true;
            }
        }
    }
}

#[derive(Clone, Debug)]
struct ForeignClaimSnapshot {
    cached: Option<super::sweep::CachedForeignClaims>,
    last_refresh_ok: bool,
}

/// Shared asynchronous snapshot of foreign-swarm claims updated by the
/// [`DispatcherLane::ForeignSwarmMirror`] lane and read without blocking by
/// [`DispatcherLane::FastControl`] and [`DispatcherLane::AutonomousReconcile`].
#[derive(Debug)]
pub(crate) struct SharedForeignClaimState {
    has_swarm: bool,
    stale_ttl_ms: u64,
    snapshot: Mutex<ForeignClaimSnapshot>,
}

impl SharedForeignClaimState {
    #[must_use]
    pub(crate) fn new(
        has_swarm: bool,
        stale_ttl_ms: u64,
        initial_cache: Option<super::sweep::CachedForeignClaims>,
    ) -> Self {
        Self {
            has_swarm,
            stale_ttl_ms,
            snapshot: Mutex::new(ForeignClaimSnapshot {
                cached: initial_cache,
                last_refresh_ok: !has_swarm,
            }),
        }
    }

    pub(crate) fn record_refresh(
        &self,
        now_ms: u64,
        live_claims: Option<Vec<kiln_fleet_core::ForeignClaim>>,
    ) {
        let Ok(mut guard) = self.snapshot.lock() else {
            return;
        };
        match live_claims {
            Some(claims) => {
                guard.cached = Some(super::sweep::CachedForeignClaims {
                    claims,
                    fetched_at_ms: now_ms,
                });
                guard.last_refresh_ok = true;
            }
            None => {
                guard.last_refresh_ok = false;
            }
        }
    }

    /// Snapshot foreign claims for [`DispatcherLane::FastControl`] dispatch,
    /// returning `(live_foreign, last_known_good_cache)` with identical
    /// stale-TTL and cold-outage semantics to serial [`super::Dispatcher::tick`].
    #[must_use]
    pub(crate) fn snapshot_for_dispatch(
        &self,
        now_ms: u64,
    ) -> (
        Option<Vec<kiln_fleet_core::ForeignClaim>>,
        Option<super::sweep::CachedForeignClaims>,
    ) {
        if !self.has_swarm {
            return (Some(Vec::new()), None);
        }
        let Ok(guard) = self.snapshot.lock() else {
            return (None, None);
        };
        let cached = guard.cached.clone();
        if guard.last_refresh_ok
            && let Some(entry) = &guard.cached
            && now_ms.saturating_sub(entry.fetched_at_ms) <= self.stale_ttl_ms
        {
            return (Some(entry.active_claims(now_ms)), cached);
        }
        (None, cached)
    }

    /// Effective foreign claims for claim-expiry sweeps and reconciliation.
    #[must_use]
    pub(crate) fn effective_claims(&self, now_ms: u64) -> Vec<kiln_fleet_core::ForeignClaim> {
        if !self.has_swarm {
            return Vec::new();
        }
        let Ok(guard) = self.snapshot.lock() else {
            return Vec::new();
        };
        if let Some(entry) = &guard.cached
            && now_ms.saturating_sub(entry.fetched_at_ms) <= self.stale_ttl_ms
        {
            return entry.active_claims(now_ms);
        }
        Vec::new()
    }
}

struct ReconcileLaneConfig {
    service: Arc<crate::api::Service>,
    shutdown: DispatcherShutdown,
    foreign_state: Arc<SharedForeignClaimState>,
    coordination_gate: Arc<dyn CoordinatorLeaseGate>,
    reconciler: crate::reconcile_exec::ReconcileExecutor,
    reconcile_dry_run: bool,
    reconcile_driver_mode: super::ReconcileDriverMode,
    reconcile_driver_overridden: bool,
    deploy_binary: std::path::PathBuf,
    deploy_working_dir: std::path::PathBuf,
    rollout_state: super::rollout_loop::AutonomousRolloutState,
}

struct MaintenanceLaneConfig {
    service: Arc<crate::api::Service>,
    shutdown: DispatcherShutdown,
    coordination_gate: Arc<dyn CoordinatorLeaseGate>,
    watchdog: super::swarm::SwarmWatchdogState,
    merge_train_driver: Option<crate::merge_train::MergeTrainDriver>,
    last_merge_train_step_ms: Option<u64>,
    merge_train_step_interval_ms: u64,
}

impl super::Dispatcher {
    // r[impl kiln.fleet.dispatcher_concurrent_tasks]
    // r[impl kiln.aspen_molten.consensus_coordination]
    // r[impl kiln.fleet.watch_log_delta_stream]
    /// Execute [`Self::run`] across concurrent bounded fast-control and
    /// slow-maintenance lanes until `shutdown` fires or
    /// [`super::super::helpers::constants::MAX_DISPATCH_TICKS`] elapses.
    pub(super) fn run_concurrent(mut self, shutdown: DispatcherShutdown) {
        let foreign_state = Arc::new(SharedForeignClaimState::new(
            self.service.swarm.is_some(),
            self.foreign_stale_ttl_ms,
            self.foreign_cache.clone(),
        ));
        let coordination_gate = Arc::clone(&self.coordination_gate);

        let mut handles: Vec<(&'static str, std::thread::JoinHandle<()>)> =
            Vec::with_capacity(MAX_BACKGROUND_DISPATCHER_LANES);

        // Lane 2: Foreign-swarm mirror lane (only when swarm-news is configured).
        if self.service.swarm.is_some()
            && let Some(handle) = spawn_foreign_mirror_lane(
                Arc::clone(&self.service),
                shutdown.clone(),
                Arc::clone(&foreign_state),
                Arc::clone(&coordination_gate),
            )
        {
            handles.push((DispatcherLane::ForeignSwarmMirror.as_str(), handle));
        }

        // Lane 3: Autonomous drift & finalizer reconcile lane.
        let placeholder_reconciler =
            crate::reconcile_exec::ReconcileExecutor::new_dry_run(&self.service.config.machine);
        let moved_reconciler = std::mem::replace(&mut self.reconciler, placeholder_reconciler);
        let moved_rollout_state = std::mem::take(&mut self.rollout_state);
        if let Some(handle) = spawn_reconcile_lane(ReconcileLaneConfig {
            service: Arc::clone(&self.service),
            shutdown: shutdown.clone(),
            foreign_state: Arc::clone(&foreign_state),
            coordination_gate: Arc::clone(&coordination_gate),
            reconciler: moved_reconciler,
            reconcile_dry_run: self.reconcile_dry_run,
            reconcile_driver_mode: self.reconcile_driver_mode,
            reconcile_driver_overridden: self.reconcile_driver_overridden,
            deploy_binary: self.deploy_binary.clone(),
            deploy_working_dir: self.deploy_working_dir.clone(),
            rollout_state: moved_rollout_state,
        }) {
            handles.push((DispatcherLane::AutonomousReconcile.as_str(), handle));
        }

        // Lane 4: Periodic Cairn auto-import lane (when enabled).
        if self.service.config.dispatch.cairn_auto_import
            && let Some(handle) = spawn_cairn_import_lane(
                Arc::clone(&self.service),
                shutdown.clone(),
                Arc::clone(&coordination_gate),
                self.last_cairn_import_ms,
            )
        {
            handles.push((DispatcherLane::CairnAutoImport.as_str(), handle));
        }

        // Lane 5: Swarm watchdog/failover + speculative merge-train maintenance lane.
        let watchdog = super::swarm::SwarmWatchdogState {
            last_ms: self.last_swarm_watchdog_ms,
            interval_ms: self.swarm_watchdog_interval_ms,
            failover_models: std::mem::take(&mut self.failover_models),
            failover_count: self.swarm_failover_count,
            exhausted_models: std::mem::take(&mut self.swarm_exhausted_models),
            exhausted_cooldown_ms: super::swarm::DEFAULT_EXHAUSTED_MODEL_COOLDOWN_MS,
        };
        if let Some(handle) = spawn_maintenance_lane(MaintenanceLaneConfig {
            service: Arc::clone(&self.service),
            shutdown: shutdown.clone(),
            coordination_gate: Arc::clone(&coordination_gate),
            watchdog,
            merge_train_driver: self.merge_train_driver.take(),
            last_merge_train_step_ms: self.last_merge_train_step_ms,
            merge_train_step_interval_ms: self.merge_train_step_interval_ms,
        }) {
            handles.push((DispatcherLane::SwarmAndMergeTrain.as_str(), handle));
        }

        // Lane 1 (caller thread): Fast control & Herdr work dispatch lane.
        for _ in 0..super::super::helpers::constants::MAX_DISPATCH_TICKS {
            if shutdown.is_stopped() {
                break;
            }
            if !is_cluster_follower(&self.service) {
                let now_ms = (self.service.clock)();
                if let Some(lease) =
                    coordination_gate.acquire_lease(DispatcherLane::FastControl, now_ms)
                {
                    match self.fast_control_tick(now_ms, &foreign_state, &lease) {
                        Ok(report) if !report.performed.is_empty() => {
                            crate::log::info(
                                "dispatch.tick",
                                super::super::helpers::format::bounded_tick_log_fields(
                                    report.free_slots,
                                    &report.performed,
                                ),
                            );
                        }
                        Ok(_) => {}
                        Err(error) => crate::log::warn(
                            "dispatch.tick_failed",
                            serde_json::json!({
                                "lane": DispatcherLane::FastControl.as_str(),
                                "fencing_token": lease.fencing_token,
                                "error": super::super::helpers::format::bounded_reason(&error),
                            }),
                        ),
                    }
                }
            }
            let tick_ms = self
                .fast_lane_interval_override_ms
                .unwrap_or_else(|| current_tick_ms(&self.service));
            if shutdown.wait_timeout(Duration::from_millis(tick_ms)) {
                break;
            }
        }

        shutdown.stop();
        for (lane, handle) in handles {
            if handle.join().is_err() {
                crate::log::warn(
                    "dispatch.lane_panicked",
                    serde_json::json!({ "lane": lane }),
                );
            }
        }
    }

    /// One fenced fast-control pass: validates the issued monotonic fencing token
    /// (`fence_token >= last_committed_fence` and active leader) before every
    /// durable mutation (expired-attempt recovery, claim expiry sweep,
    /// `fleet_watch_log` delta publication, and Herdr session/work dispatch).
    ///
    /// Never blocks on `swarm-news` refreshes, Cairn auto-import, autonomous
    /// host reconciliation, or speculative merge-train subprocesses.
    pub(crate) fn fast_control_tick(
        &mut self,
        now_ms: u64,
        foreign_state: &SharedForeignClaimState,
        lease: &LeadershipLease,
    ) -> Result<super::TickReport, String> {
        self.refresh_store_if_replaced()?;
        if is_cluster_follower(&self.service) {
            return Ok(super::TickReport::default());
        }
        let config = Arc::clone(&self.service.config);
        let live_policy = self.service.live_policy_snapshot();
        if self.herdr.is_some() {
            self.coordination_gate.validate_mutation_fence(
                lease,
                DispatcherLane::FastControl,
                now_ms,
            )?;
            self.recover_expired(now_ms)?;
        }
        let (live_foreign, cached_foreign) = foreign_state.snapshot_for_dispatch(now_ms);
        if cached_foreign.is_some() {
            self.foreign_cache = cached_foreign;
        }
        let effective_foreign = self.effective_foreign_claims(live_foreign.as_deref(), now_ms);
        self.coordination_gate.validate_mutation_fence(
            lease,
            DispatcherLane::FastControl,
            now_ms,
        )?;
        self.claim_expiry_pass(now_ms, &config.machine, &effective_foreign)?;
        let Some(herdr) = self.herdr.clone() else {
            self.service
                .record_tick_summary(crate::controls::summarize_tick(
                    now_ms,
                    0,
                    0_u64,
                    0_u64,
                    Vec::new(),
                ));
            return Ok(super::TickReport::default());
        };
        self.coordination_gate.validate_mutation_fence(
            lease,
            DispatcherLane::FastControl,
            now_ms,
        )?;
        self.dispatch_herdr_tick(
            &herdr,
            &config,
            &live_policy,
            live_foreign.as_deref(),
            now_ms,
        )
    }
}

/// True when cluster replication is enabled and this node is currently a Raft
/// follower (not commit authority), matching serial [`super::Dispatcher::tick`].
#[must_use]
pub(crate) fn is_cluster_follower(service: &crate::api::Service) -> bool {
    service.cluster().is_some() && !service.is_commit_authority()
}

fn current_tick_ms(service: &crate::api::Service) -> u64 {
    service
        .live_policy_snapshot()
        .tick_ms
        .unwrap_or(service.config.policy.tick_ms)
}

fn log_fence_rejected(lane: DispatcherLane, lease: &LeadershipLease, error: &str) {
    crate::log::warn(
        "dispatch.fence_rejected",
        serde_json::json!({
            "lane": lane.as_str(),
            "leader": lease.leader,
            "epoch": lease.epoch,
            "fencing_token": lease.fencing_token,
            "error": super::super::helpers::format::bounded_reason(error),
        }),
    );
}

fn spawn_foreign_mirror_lane(
    service: Arc<crate::api::Service>,
    shutdown: DispatcherShutdown,
    foreign_state: Arc<SharedForeignClaimState>,
    coordination_gate: Arc<dyn CoordinatorLeaseGate>,
) -> Option<std::thread::JoinHandle<()>> {
    match std::thread::Builder::new()
        .name("kiln-dispatch-foreign-mirror".into())
        .spawn(move || {
            let mut store: Option<(u64, kiln_implementer::Implementer)> = None;
            for _ in 0..super::super::helpers::constants::MAX_DISPATCH_TICKS {
                if shutdown.is_stopped() {
                    break;
                }
                if !is_cluster_follower(&service) {
                    let now_ms = (service.clock)();
                    if let Some(lease) = coordination_gate
                        .acquire_lease(DispatcherLane::ForeignSwarmMirror, now_ms)
                    {
                        let window = refresh_swarm_snapshot(&service, &foreign_state, now_ms);
                        match coordination_gate.validate_mutation_fence(
                            &lease,
                            DispatcherLane::ForeignSwarmMirror,
                            (service.clock)(),
                        ) {
                            Ok(_) => {
                                if let Some(conn) = ensure_lane_store(
                                    &service,
                                    &mut store,
                                    DispatcherLane::ForeignSwarmMirror,
                                ) && let Err(error) = super::occupancy::run_mirror_swarm_claims(
                                    &service,
                                    conn,
                                    window.as_deref(),
                                ) {
                                    crate::log::warn(
                                        "dispatch.lane_step_failed",
                                        serde_json::json!({
                                            "lane": DispatcherLane::ForeignSwarmMirror.as_str(),
                                            "fencing_token": lease.fencing_token,
                                            "error": super::super::helpers::format::bounded_reason(&error),
                                        }),
                                    );
                                }
                            }
                            Err(error) => {
                                log_fence_rejected(
                                    DispatcherLane::ForeignSwarmMirror,
                                    &lease,
                                    &error,
                                );
                            }
                        }
                    }
                }
                if shutdown.wait_timeout(Duration::from_millis(current_tick_ms(&service))) {
                    break;
                }
            }
        }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            log_lane_spawn_failed(DispatcherLane::ForeignSwarmMirror, &error);
            None
        }
    }
}

fn refresh_swarm_snapshot(
    service: &crate::api::Service,
    foreign_state: &SharedForeignClaimState,
    now_ms: u64,
) -> Option<Arc<[kiln_adapter_swarm::Article]>> {
    let Some(swarm) = service.swarm.as_ref() else {
        foreign_state.record_refresh(now_ms, Some(Vec::new()));
        return None;
    };
    match swarm.refresh(now_ms) {
        Ok(articles) => {
            let claims = swarm.foreign_in(&articles, now_ms);
            foreign_state.record_refresh(now_ms, Some(claims));
            Some(articles)
        }
        Err(error) => {
            crate::log::warn("swarm.read_failed", serde_json::json!({ "error": error }));
            foreign_state.record_refresh(now_ms, None);
            None
        }
    }
}

fn spawn_reconcile_lane(mut cfg: ReconcileLaneConfig) -> Option<std::thread::JoinHandle<()>> {
    match std::thread::Builder::new()
        .name("kiln-dispatch-reconcile".into())
        .spawn(move || {
            let mut store: Option<(u64, kiln_implementer::Implementer)> = None;
            for _ in 0..super::super::helpers::constants::MAX_DISPATCH_TICKS {
                if cfg.shutdown.is_stopped() {
                    break;
                }
                if !is_cluster_follower(&cfg.service) {
                    let now_ms = (cfg.service.clock)();
                    if let Some(lease) = cfg
                        .coordination_gate
                        .acquire_lease(DispatcherLane::AutonomousReconcile, now_ms)
                    {
                        let live_policy = cfg.service.live_policy_snapshot();
                        super::reconcile_driver::sync_reconcile_driver_state(
                            &mut cfg.reconciler,
                            &mut cfg.reconcile_driver_mode,
                            cfg.reconcile_driver_overridden,
                            cfg.reconcile_dry_run,
                            &cfg.deploy_binary,
                            &cfg.deploy_working_dir,
                            live_policy.autonomous_reconcile,
                        );
                        if cfg
                            .rollout_state
                            .sync_from_live_policy(&live_policy, now_ms)
                            && !cfg.rollout_state.enabled
                        {
                            cfg.service
                                .update_rollout_loop_snapshot(cfg.rollout_state.snapshot());
                        }
                        if live_policy.autonomous_reconcile || cfg.rollout_state.enabled {
                            match cfg.coordination_gate.validate_mutation_fence(
                                &lease,
                                DispatcherLane::AutonomousReconcile,
                                now_ms,
                            ) {
                                Ok(_) => {
                                    if let Some(conn) = ensure_lane_store(
                                        &cfg.service,
                                        &mut store,
                                        DispatcherLane::AutonomousReconcile,
                                    ) {
                                        if live_policy.autonomous_reconcile {
                                            let effective_foreign =
                                                cfg.foreign_state.effective_claims(now_ms);
                                            super::converge::run_autonomous_reconcile_step(
                                                &cfg.service,
                                                conn,
                                                &mut cfg.reconciler,
                                                now_ms,
                                                &effective_foreign,
                                            );
                                        }
                                        if cfg.rollout_state.enabled {
                                            super::rollout_loop::run_autonomous_rollout_step(
                                                &cfg.service,
                                                &mut cfg.rollout_state,
                                                conn,
                                                now_ms,
                                                live_policy.autonomous_reconcile,
                                            );
                                        }
                                    }
                                }
                                Err(error) => {
                                    log_fence_rejected(
                                        DispatcherLane::AutonomousReconcile,
                                        &lease,
                                        &error,
                                    );
                                }
                            }
                        }
                    }
                }
                if cfg
                    .shutdown
                    .wait_timeout(Duration::from_millis(current_tick_ms(&cfg.service)))
                {
                    break;
                }
            }
        }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            log_lane_spawn_failed(DispatcherLane::AutonomousReconcile, &error);
            None
        }
    }
}

fn spawn_cairn_import_lane(
    service: Arc<crate::api::Service>,
    shutdown: DispatcherShutdown,
    coordination_gate: Arc<dyn CoordinatorLeaseGate>,
    mut last_cairn_import_ms: Option<u64>,
) -> Option<std::thread::JoinHandle<()>> {
    match std::thread::Builder::new()
        .name("kiln-dispatch-cairn-import".into())
        .spawn(move || {
            for _ in 0..super::super::helpers::constants::MAX_DISPATCH_TICKS {
                if shutdown.is_stopped() {
                    break;
                }
                if !is_cluster_follower(&service) {
                    let now_ms = (service.clock)();
                    if let Some(lease) =
                        coordination_gate.acquire_lease(DispatcherLane::CairnAutoImport, now_ms)
                    {
                        match coordination_gate.validate_mutation_fence(
                            &lease,
                            DispatcherLane::CairnAutoImport,
                            now_ms,
                        ) {
                            Ok(_) => {
                                super::sweep::run_cairn_auto_import_step(
                                    &service,
                                    &mut last_cairn_import_ms,
                                    now_ms,
                                );
                            }
                            Err(error) => {
                                log_fence_rejected(DispatcherLane::CairnAutoImport, &lease, &error);
                            }
                        }
                    }
                }
                let interval_ms = service
                    .config
                    .dispatch
                    .cairn_auto_import_interval_ms
                    .max(crate::config::MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS);
                let sleep_ms = current_tick_ms(&service).min(interval_ms);
                if shutdown.wait_timeout(Duration::from_millis(sleep_ms)) {
                    break;
                }
            }
        }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            log_lane_spawn_failed(DispatcherLane::CairnAutoImport, &error);
            None
        }
    }
}

fn spawn_maintenance_lane(mut cfg: MaintenanceLaneConfig) -> Option<std::thread::JoinHandle<()>> {
    match std::thread::Builder::new()
        .name("kiln-dispatch-maintenance".into())
        .spawn(move || {
            let mut store: Option<(u64, kiln_implementer::Implementer)> = None;
            for _ in 0..super::super::helpers::constants::MAX_DISPATCH_TICKS {
                if cfg.shutdown.is_stopped() {
                    break;
                }
                if !is_cluster_follower(&cfg.service) {
                    let now_ms = (cfg.service.clock)();
                    if let Some(lease) = cfg
                        .coordination_gate
                        .acquire_lease(DispatcherLane::SwarmAndMergeTrain, now_ms)
                    {
                        match cfg.coordination_gate.validate_mutation_fence(
                            &lease,
                            DispatcherLane::SwarmAndMergeTrain,
                            now_ms,
                        ) {
                            Ok(_) => {
                                if let Some(conn) = ensure_lane_store(
                                    &cfg.service,
                                    &mut store,
                                    DispatcherLane::SwarmAndMergeTrain,
                                ) {
                                    super::swarm::run_autonomous_swarm_watchdog_step(
                                        &cfg.service,
                                        conn,
                                        &mut cfg.watchdog,
                                        now_ms,
                                    );
                                }
                                super::run_merge_train_driver_step(
                                    &cfg.service,
                                    cfg.merge_train_driver.as_mut(),
                                    &mut cfg.last_merge_train_step_ms,
                                    cfg.merge_train_step_interval_ms,
                                    now_ms,
                                );
                            }
                            Err(error) => {
                                log_fence_rejected(
                                    DispatcherLane::SwarmAndMergeTrain,
                                    &lease,
                                    &error,
                                );
                            }
                        }
                    }
                }
                if cfg
                    .shutdown
                    .wait_timeout(Duration::from_millis(current_tick_ms(&cfg.service)))
                {
                    break;
                }
            }
        }) {
        Ok(handle) => Some(handle),
        Err(error) => {
            log_lane_spawn_failed(DispatcherLane::SwarmAndMergeTrain, &error);
            None
        }
    }
}

fn ensure_lane_store<'a>(
    service: &crate::api::Service,
    slot: &'a mut Option<(u64, kiln_implementer::Implementer)>,
    lane: DispatcherLane,
) -> Option<&'a mut kiln_implementer::Implementer> {
    let current_gen = service.store.generation();
    let needs_reopen = slot
        .as_ref()
        .is_none_or(|(cached_gen, _)| *cached_gen != current_gen);
    if needs_reopen {
        *slot = None;
        match service.store.open_coordinator() {
            Ok(conn) => *slot = Some((current_gen, conn)),
            Err(error) => {
                crate::log::warn(
                    "dispatch.lane_store_open_failed",
                    serde_json::json!({
                        "lane": lane.as_str(),
                        "error": super::super::helpers::format::bounded_reason(&error),
                    }),
                );
                return None;
            }
        }
    }
    slot.as_mut().map(|(_, conn)| conn)
}

fn log_lane_spawn_failed(lane: DispatcherLane, error: &std::io::Error) {
    crate::log::warn(
        "dispatch.lane_spawn_failed",
        serde_json::json!({
            "lane": lane.as_str(),
            "error": error.to_string(),
        }),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_foreign_claim_state_preserves_live_stale_and_outage_semantics() -> Result<(), String>
    {
        let scope = kiln_fleet_core::parse_scope("onixresearch/kiln", "crates/a")
            .map_err(|err| err.message)?;
        let claim = kiln_fleet_core::ForeignClaim {
            scope,
            message_id: "<m1@swarm.local>".to_owned(),
            author: "omp@aspen1".to_owned(),
            date_unix_ms: 10_000,
        };

        // No swarm configured -> always reports live empty claims.
        let no_swarm = SharedForeignClaimState::new(false, 60_000, None);
        let (live, cached) = no_swarm.snapshot_for_dispatch(20_000);
        assert_eq!(live, Some(Vec::new()));
        assert!(cached.is_none());

        // Swarm configured -> cold outage before first refresh.
        let with_swarm = SharedForeignClaimState::new(true, 60_000, None);
        let (live, cached) = with_swarm.snapshot_for_dispatch(20_000);
        assert!(live.is_none());
        assert!(cached.is_none());

        // Successful refresh -> live claims within TTL.
        with_swarm.record_refresh(10_000, Some(vec![claim.clone()]));
        let (live, cached) = with_swarm.snapshot_for_dispatch(20_000);
        assert_eq!(live, Some(vec![claim.clone()]));
        assert!(cached.is_some());
        assert_eq!(with_swarm.effective_claims(20_000), vec![claim.clone()]);

        // Transient refresh failure -> live becomes None while cache stays valid within TTL.
        with_swarm.record_refresh(30_000, None);
        let (live, cached) = with_swarm.snapshot_for_dispatch(35_000);
        assert!(live.is_none());
        assert!(cached.is_some());
        assert_eq!(with_swarm.effective_claims(35_000), vec![claim]);

        // Beyond TTL -> effective claims expire.
        assert!(with_swarm.effective_claims(80_000).is_empty());
        Ok(())
    }

    #[test]
    fn coordination_lease_gate_issues_epoch_tokens_without_lane_self_invalidation()
    -> Result<(), String> {
        let local = SingleHostCoordinatorLease::new("britton-desktop");
        let slow = local
            .acquire_lease(DispatcherLane::AutonomousReconcile, 1_000)
            .ok_or("expected reconcile lease")?;
        let fast = local
            .acquire_lease(DispatcherLane::FastControl, 1_000)
            .ok_or("expected fast-control lease")?;
        assert_eq!(slow.leader, "britton-desktop");
        assert_eq!(fast.leader, "britton-desktop");
        assert_eq!(slow.epoch, fast.epoch);
        assert_eq!(slow.fencing_token, fast.fencing_token);

        // FastControl validating MUST NOT spuriously invalidate a slow lane in the same epoch!
        assert_eq!(
            local.validate_mutation_fence(&fast, DispatcherLane::FastControl, 1_010)?,
            fast.fencing_token
        );
        assert_eq!(
            local.validate_mutation_fence(&slow, DispatcherLane::AutonomousReconcile, 1_020)?,
            slow.fencing_token
        );

        // Real leadership/epoch transition MUST bump the token monotonically and fence old leases.
        let next_epoch = local.advance_epoch();
        assert!(next_epoch > slow.epoch);
        let err = local
            .validate_mutation_fence(&slow, DispatcherLane::AutonomousReconcile, 1_030)
            .err()
            .ok_or("prior epoch lease must be fenced after epoch transition")?;
        assert!(
            err.starts_with("stale_fencing_token:"),
            "unexpected error: {err}"
        );
        let fresh = local
            .acquire_lease(DispatcherLane::FastControl, 1_040)
            .ok_or("expected fresh lease in new epoch")?;
        assert_eq!(fresh.epoch, next_epoch);
        assert_eq!(fresh.fencing_token, next_epoch);
        assert_eq!(
            local.validate_mutation_fence(&fresh, DispatcherLane::FastControl, 1_040)?,
            next_epoch
        );

        let is_leader = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&is_leader);
        let gated = ClosureCoordinatorLease::new(
            "aspen3",
            Arc::new(move |_lane, _now| flag.load(Ordering::Acquire).then_some(42)),
        );
        assert!(
            gated
                .acquire_lease(DispatcherLane::FastControl, 1_000)
                .is_none()
        );
        is_leader.store(true, Ordering::Release);
        let granted = gated.acquire_lease(DispatcherLane::FastControl, 1_000);
        assert_eq!(
            granted,
            Some(LeadershipLease {
                leader: "aspen3".to_owned(),
                epoch: 42,
                fencing_token: 42,
                expires_at_ms: None,
            })
        );
        Ok(())
    }

    #[test]
    fn cluster_follower_skips_all_concurrent_dispatcher_lanes() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|err| err.to_string())?;
        let enrollment = kiln_impl_core::Enrollment {
            repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
            actors: std::collections::BTreeSet::from(["operator".to_owned()]),
        };
        std::fs::write(
            dir.path().join("enrollment.json"),
            serde_json::to_vec(&enrollment).map_err(|err| err.to_string())?,
        )
        .map_err(|err| err.to_string())?;
        let cfg_json = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:0"],
            "peers": {},
            "operators": ["britton-desktop"],
            "tailscale": "/run/current-system/sw/bin/tailscale",
            "implementer": {
                "database": dir.path().join("implementer.sqlite"),
                "enrollment": dir.path().join("enrollment.json"),
            },
            "inventory": dir.path().join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
        });
        let parsed = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&cfg_json).map_err(|err| err.to_string())?,
        )?;
        let service = Arc::new(crate::api::Service::new(parsed)?);

        // Attach a non-bootstrapped Raft follower node (commit authority == false).
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
        let listen_addr = listener.local_addr().map_err(|err| err.to_string())?;
        let peer_b = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|err| err.to_string())?
            .local_addr()
            .map_err(|err| err.to_string())?;
        let peer_c = std::net::TcpListener::bind("127.0.0.1:0")
            .map_err(|err| err.to_string())?
            .local_addr()
            .map_err(|err| err.to_string())?;
        let key = crate::orchestrate::plane::cluster::ClusterKey::derive(
            b"concurrent-follower-gate-test-secret",
        )
        .map_err(|err| format!("derive cluster key: {err}"))?;
        let mut peers = std::collections::BTreeMap::new();
        peers.insert("node-b".to_owned(), peer_b);
        peers.insert("node-c".to_owned(), peer_c);
        let settings = crate::orchestrate::plane::cluster::ClusterSettings::new(
            "node-a",
            listen_addr,
            peers,
            key,
        )
        .with_listener(listener)
        .with_state_dir(dir.path().join("raft-state"))
        .with_bootstrap(false);
        let cluster = Arc::new(
            crate::orchestrate::plane::cluster::ClusterCoordinator::start_with_snapshotter(
                settings,
                service.replica_applier(),
                service.replica_snapshotter(),
            )
            .map_err(|err| format!("start follower cluster coordinator: {err}"))?,
        );
        service.attach_cluster(Arc::clone(&cluster));
        assert!(is_cluster_follower(&service));

        let lease_calls = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&lease_calls);
        let mut dispatcher = super::super::Dispatcher::new(Arc::clone(&service))?;
        dispatcher.set_pressure_sampling_enabled(false);
        dispatcher.set_fast_lane_interval_ms(10);
        dispatcher.set_leadership_check(move |_lane, _now| {
            counter.fetch_add(1, Ordering::AcqRel);
            Some(1)
        });

        let stop = Arc::new(AtomicBool::new(false));
        let stopper = Arc::clone(&stop);
        let timer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            stopper.store(true, Ordering::Release);
        });
        dispatcher.run_until(stop);
        let _ = timer.join();
        assert_eq!(
            lease_calls.load(Ordering::Acquire),
            0,
            "Raft follower must NEVER execute any concurrent dispatcher lane"
        );
        Ok(())
    }

    #[test]
    fn dispatcher_shutdown_wakes_external_flag_promptly() {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let shutdown = DispatcherShutdown::new(Some(Arc::clone(&stop_flag)));
        let flag_writer = Arc::clone(&stop_flag);
        let start = std::time::Instant::now();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            flag_writer.store(true, Ordering::Release);
        });
        assert!(shutdown.wait_timeout(Duration::from_secs(5)));
        assert!(start.elapsed() < Duration::from_millis(500));
        assert!(writer.join().is_ok());
    }
}
