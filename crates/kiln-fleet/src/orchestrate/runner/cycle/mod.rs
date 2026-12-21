//! Dispatcher struct, lifecycle initialization, and bounded tick loop.

pub(crate) mod concurrent;
pub(crate) mod converge;
mod init;
pub(crate) mod molten_coord;
pub(crate) mod occupancy;
pub(crate) mod reconcile_driver;
pub(crate) mod rollout_loop;
pub(crate) mod sessions;
pub(crate) mod swarm;
pub(crate) mod sweep;
pub(crate) mod vcs_watch;

pub use self::reconcile_driver::ReconcileDriverMode;

/// Default cadence (milliseconds) between automatic merge-train driver steps in `tick()`.
const DEFAULT_MERGE_TRAIN_STEP_INTERVAL_MS: u64 = 5_000;

/// What one tick did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TickReport {
    pub free_slots: u32,
    pub planned: Vec<kiln_fleet_core::FleetEffect>,
    pub performed: Vec<kiln_fleet_core::FleetEffect>,
}

/// Bounded queue of deferred items collected during one dispatch tick.
#[derive(Debug, Default)]
pub(crate) struct DeferredQueue {
    items: Vec<crate::controls::DeferredItem>,
}

impl DeferredQueue {
    pub(crate) fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub(crate) fn push(&mut self, item: crate::controls::DeferredItem) {
        self.items.push(item);
    }

    pub(crate) fn into_vec(self) -> Vec<crate::controls::DeferredItem> {
        self.items
    }
}

/// The dispatch thread's state. It owns its own store connection.
#[derive(Debug)]
pub struct Dispatcher {
    pub(crate) service: std::sync::Arc<crate::api::Service>,
    pub(crate) store: kiln_implementer::Implementer,
    pub(crate) store_generation: u64,
    pub(crate) herdr: Option<kiln_adapter_herdr::HerdrClient>,
    pub(crate) capturer: Option<crate::capture::Capturer>,
    pub(crate) pressure_sampler: crate::telemetry::PressureSampler,
    pub(crate) last_deferred: Vec<(String, String)>,
    pub(crate) reconciler: crate::reconcile_exec::ReconcileExecutor,
    pub(crate) reconcile_dry_run: bool,
    pub(crate) reconcile_driver_mode: ReconcileDriverMode,
    pub(crate) reconcile_driver_overridden: bool,
    pub(crate) deploy_binary: std::path::PathBuf,
    pub(crate) deploy_working_dir: std::path::PathBuf,
    pub(crate) last_cairn_import_ms: Option<u64>,
    pub(crate) foreign_cache: Option<sweep::CachedForeignClaims>,
    pub(crate) foreign_stale_ttl_ms: u64,
    pub(crate) allow_local_fence_on_cold_outage: bool,
    pub(crate) foreign_degraded_count: u64,
    pub(crate) tenant_quotas: Vec<kiln_fleet_core::fairness::TenantQuota>,
    pub(crate) last_swarm_watchdog_ms: Option<u64>,
    pub(crate) swarm_watchdog_interval_ms: u64,
    pub(crate) failover_models: Vec<String>,
    pub(crate) swarm_failover_count: u64,
    pub(crate) swarm_exhausted_models: swarm::ExhaustedModelMap,
    pub(crate) merge_train_driver: Option<crate::merge_train::MergeTrainDriver>,
    pub(crate) last_merge_train_step_ms: Option<u64>,
    pub(crate) merge_train_step_interval_ms: u64,
    pub(crate) shutdown_flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) coordination_gate: std::sync::Arc<dyn concurrent::CoordinatorLeaseGate>,
    pub(crate) molten_driver: Option<std::sync::Arc<molten_coord::MoltenCoordinationDriver>>,
    pub(crate) fast_lane_interval_override_ms: Option<u64>,
    pub(crate) rollout_state: rollout_loop::AutonomousRolloutState,
}

impl Dispatcher {
    /// Load the inventory when dispatch is enabled and open the store.
    ///
    /// # Errors
    /// Returns an inventory, store or cross-configuration diagnostic.
    pub fn new(service: std::sync::Arc<crate::api::Service>) -> Result<Self, String> {
        let config = std::sync::Arc::clone(&service.config);
        let (herdr, capturer) = if config.dispatch.enabled {
            init::load_herdr_and_capturer(&config)?
        } else {
            (None, None)
        };
        let store_generation = service.store.generation();
        let store = service.store.open_coordinator()?;
        if let Some(client) = &herdr {
            service.set_herdr(client.clone());
        }
        let deploy_binary = reconcile_driver::resolve_deploy_binary();
        let deploy_working_dir = reconcile_driver::resolve_deploy_working_dir(&service);
        let reconcile_dry_run = reconcile_driver::default_reconcile_dry_run();
        let initial_policy = service.live_policy_snapshot();
        let is_autonomous = initial_policy.autonomous_reconcile;
        let rollout_state = rollout_loop::AutonomousRolloutState::from_live_policy(&initial_policy);
        let (reconciler, reconcile_driver_mode) = reconcile_driver::build_reconcile_executor(
            &config.machine,
            &deploy_binary,
            &deploy_working_dir,
            is_autonomous,
            reconcile_dry_run,
        );
        let total_slots = super::helpers::fairness::compute_total_attempt_slots(&service)
            .unwrap_or(kiln_fleet_core::fairness::DEFAULT_MAX_ACTIVE_ATTEMPTS);
        let tenant_quotas =
            super::helpers::fairness::build_tenant_quotas(&service, &[], &[], &[], total_slots);
        let merge_train_driver = init_merge_train_driver(&config, &deploy_working_dir);
        let coordination_gate: std::sync::Arc<dyn concurrent::CoordinatorLeaseGate> =
            std::sync::Arc::new(concurrent::SingleHostCoordinatorLease::new(&config.machine));
        Ok(Self {
            store,
            store_generation,
            service,
            herdr,
            capturer,
            pressure_sampler: crate::telemetry::PressureSampler::default(),
            last_deferred: Vec::new(),
            reconciler,
            reconcile_dry_run,
            reconcile_driver_mode,
            reconcile_driver_overridden: false,
            deploy_binary,
            deploy_working_dir,
            last_cairn_import_ms: None,
            foreign_cache: None,
            foreign_stale_ttl_ms: sweep::DEFAULT_FOREIGN_CLAIM_STALE_TTL_MS,
            allow_local_fence_on_cold_outage: true,
            foreign_degraded_count: 0,
            tenant_quotas,
            last_swarm_watchdog_ms: None,
            swarm_watchdog_interval_ms: swarm::DEFAULT_SWARM_WATCHDOG_INTERVAL_MS,
            failover_models: swarm::DEFAULT_FAILOVER_MODELS
                .iter()
                .map(|m| (*m).to_owned())
                .collect(),
            swarm_failover_count: 0,
            swarm_exhausted_models: swarm::ExhaustedModelMap::new(),
            merge_train_driver,
            last_merge_train_step_ms: None,
            merge_train_step_interval_ms: DEFAULT_MERGE_TRAIN_STEP_INTERVAL_MS,
            shutdown_flag: None,
            coordination_gate,
            molten_driver: None,
            fast_lane_interval_override_ms: None,
            rollout_state,
        })
    }

    /// Replace the reconciliation [`crate::reconcile_exec::DeployDriver`].
    pub fn set_reconcile_driver(
        &mut self,
        driver: std::sync::Arc<dyn crate::reconcile_exec::DeployDriver>,
    ) {
        self.reconcile_driver_overridden = true;
        self.reconcile_driver_mode = ReconcileDriverMode::Custom;
        self.reconciler.set_driver(driver);
    }

    /// Configure explicit per-tenant DRF fair-share quotas used during dispatch
    /// candidate ranking.
    pub fn set_tenant_quotas(&mut self, quotas: Vec<kiln_fleet_core::fairness::TenantQuota>) {
        self.tenant_quotas = quotas;
    }

    /// Replace the active speculative merge-train driver (e.g., for testing or
    /// custom `jj` + `branchfs` ports).
    pub fn set_merge_train_driver(&mut self, driver: Option<crate::merge_train::MergeTrainDriver>) {
        self.merge_train_driver = driver;
    }

    /// Override the bounded interval (milliseconds) between merge-train driver steps.
    pub fn set_merge_train_step_interval_ms(&mut self, interval_ms: u64) {
        self.merge_train_step_interval_ms = interval_ms;
    }

    /// Enable or disable live host `/proc` and SSH resource pressure sampling.
    /// Enabled by default in production; hermetic dispatch tests disable it so
    /// builder machine load cannot make deterministic tests flaky.
    pub fn set_pressure_sampling_enabled(&mut self, is_enabled: bool) {
        self.pressure_sampler.set_enabled(is_enabled);
    }

    /// Attach an external shutdown flag observed by [`Self::run`] so callers
    /// and tests can stop all concurrent lanes cleanly without waiting for
    /// `MAX_DISPATCH_TICKS`.
    pub fn set_shutdown_flag(&mut self, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.shutdown_flag = Some(stop);
    }

    /// Override the multi-host leadership/fencing-token coordination gate
    /// consulted by every concurrent lane before mutating durable state
    /// (compatible with Aspen/Molten leadership leases).
    pub fn set_leadership_check<F>(&mut self, check: F)
    where
        F: Fn(&str, u64) -> Option<u64> + Send + Sync + 'static,
    {
        self.molten_driver = None;
        self.coordination_gate = std::sync::Arc::new(concurrent::ClosureCoordinatorLease::new(
            &self.service.config.machine,
            std::sync::Arc::new(check),
        ));
    }

    // r[impl kiln.aspen_molten.consensus_coordination]
    // r[impl kiln.fleet.dispatcher_concurrent_tasks]
    /// Attach a real `molten-raft-core` + `molten-coordination-core` consensus
    /// driver covering `voters` (3 or 5 static voters), elect `initial_leader`
    /// through Raft quorum replication, and bind the issued monotonic
    /// `FencingToken` into [`Self::coordination_gate`].
    ///
    /// # Errors
    /// Returns a diagnostic if voter admission, Raft election, or coordination
    /// fencing token binding fails.
    pub fn enable_molten_coordination(
        &mut self,
        voters: Vec<String>,
        initial_leader: &str,
        lease_ttl_ms: u64,
        now_ms: u64,
    ) -> Result<u64, String> {
        let driver = std::sync::Arc::new(molten_coord::MoltenCoordinationDriver::new_cluster(
            &self.service.config.machine,
            voters,
            lease_ttl_ms,
        )?);
        let token = driver.elect_leader(initial_leader, now_ms)?;
        self.coordination_gate =
            std::sync::Arc::clone(&driver) as std::sync::Arc<dyn concurrent::CoordinatorLeaseGate>;
        self.molten_driver = Some(driver);
        Ok(token.token)
    }

    /// Trigger a real Raft term-bumping failover election to `new_leader` on the
    /// attached Molten coordination driver, returning the new strictly higher
    /// `molten-coordination-core` fencing token.
    ///
    /// # Errors
    /// Returns an error if Molten coordination is not enabled or quorum election fails.
    pub fn molten_failover_leader(&self, new_leader: &str, now_ms: u64) -> Result<u64, String> {
        let driver = self
            .molten_driver
            .as_ref()
            .ok_or_else(|| "molten coordination driver is not enabled".to_owned())?;
        let token = driver.elect_leader(new_leader, now_ms)?;
        Ok(token.token)
    }

    /// Mark a Raft voter partitioned or healed on the attached Molten driver.
    ///
    /// # Errors
    /// Returns an error if Molten coordination is not enabled.
    pub fn molten_set_node_partitioned(
        &self,
        node_id: &str,
        partitioned: bool,
    ) -> Result<(), String> {
        let driver = self
            .molten_driver
            .as_ref()
            .ok_or_else(|| "molten coordination driver is not enabled".to_owned())?;
        driver.set_node_partitioned(node_id, partitioned);
        Ok(())
    }

    #[must_use]
    pub fn molten_raft_term(&self) -> u64 {
        self.molten_driver
            .as_ref()
            .map_or(0, |driver| driver.current_raft_term())
    }

    #[must_use]
    pub fn molten_commit_index(&self) -> u64 {
        self.molten_driver
            .as_ref()
            .map_or(0, |driver| driver.current_commit_index())
    }

    #[must_use]
    pub fn molten_active_leader(&self) -> Option<String> {
        self.molten_driver
            .as_ref()
            .and_then(|driver| driver.active_leader())
    }

    #[must_use]
    pub fn molten_active_fencing_token(&self) -> Option<u64> {
        self.molten_driver
            .as_ref()
            .and_then(|driver| driver.active_fencing_token().map(|tok| tok.token))
    }

    #[must_use]
    pub fn molten_last_committed_fence(&self) -> u64 {
        self.molten_driver
            .as_ref()
            .map_or(0, |driver| driver.last_committed_fence())
    }

    // r[impl kiln.fleet.dispatcher_concurrent_tasks]
    /// Execute a single fast-control sweep + dispatch pass bound to an explicit
    /// `(leader, epoch, fencing_token)` lease. Rejects stale-leader or
    /// stale-fencing-token mutations fail-closed before mutating SQLite.
    ///
    /// # Errors
    /// Returns a fence rejection or store diagnostic without committing stale mutations.
    pub fn fenced_fast_control_tick(
        &mut self,
        leader: &str,
        epoch: u64,
        fencing_token: u64,
        now_ms: u64,
    ) -> Result<TickReport, String> {
        let lease = concurrent::LeadershipLease {
            leader: leader.to_owned(),
            epoch,
            fencing_token,
            expires_at_ms: None,
        };
        let foreign_state = concurrent::SharedForeignClaimState::new(
            self.service.swarm.is_some(),
            self.foreign_stale_ttl_ms,
            self.foreign_cache.clone(),
        );
        self.fast_control_tick(now_ms, &foreign_state, &lease)
    }

    // r[impl kiln.aspen_molten.consensus_coordination]
    /// Evaluate the fenced Lattice workflow dispatch hook referencing
    /// `workflows/kiln-distributed-aspen.ncl` and `workflows/kiln-factory-loop.ncl`.
    ///
    /// # Errors
    /// Fails closed when Molten coordination is unavailable or this coordinator
    /// does not currently hold a valid Raft + coordination fencing lease.
    pub fn plan_lattice_workflow_dispatch(
        &self,
        backlog_depth: usize,
        active_workers: usize,
        now_ms: u64,
    ) -> Result<serde_json::Value, String> {
        let driver = self
            .molten_driver
            .as_ref()
            .ok_or_else(|| "molten coordination driver is not enabled".to_owned())?;
        let plan = driver.plan_lattice_dispatch(backlog_depth, active_workers, now_ms)?;
        serde_json::to_value(plan).map_err(|err| err.to_string())
    }

    // r[impl kiln.aspen_molten.consensus_coordination]
    /// Claim an Aspen Wave 3 durable scheduled tick (`cairn-intake`,
    /// `github-poll`, `spec-sync`, `status-reporter`) strictly behind the
    /// active Molten Raft + coordination fencing lease.
    ///
    /// # Errors
    /// Fails closed if `kind_name` is unrecognized, Molten coordination is
    /// disabled, or this coordinator is not the fenced Raft leader.
    pub fn claim_fenced_schedule_tick(
        &self,
        kind_name: &str,
        tick_seq: u64,
        now_ms: u64,
    ) -> Result<serde_json::Value, String> {
        let kind =
            crate::orchestrate::plane::cluster::schedule::ScheduledTickKind::parse(kind_name)
                .ok_or_else(|| format!("unknown Aspen scheduled tick kind: `{kind_name}`"))?;
        let driver = self
            .molten_driver
            .as_ref()
            .ok_or_else(|| "molten coordination driver is not enabled".to_owned())?;
        let claim = driver.claim_fenced_schedule_tick(kind, tick_seq, now_ms)?;
        serde_json::to_value(claim).map_err(|err| err.to_string())
    }

    /// Override the fast-control lane cadence in milliseconds (clamped to `>= 1` ms)
    /// independently of `policy.tick_ms` so high-responsiveness control loops or
    /// deterministic concurrency tests can sweep claims and dispatch work at sub-second cadence.
    pub fn set_fast_lane_interval_ms(&mut self, interval_ms: u64) {
        self.fast_lane_interval_override_ms = Some(interval_ms.max(1));
    }

    // r[impl kiln.fleet.dispatcher_concurrent_tasks]
    /// Run the dispatcher across bounded concurrent fast-control and
    /// slow-maintenance lanes up to [`super::helpers::constants::MAX_DISPATCH_TICKS`].
    pub fn run(self) {
        let shutdown = concurrent::DispatcherShutdown::new(self.shutdown_flag.clone());
        self.run_concurrent(shutdown);
    }

    // r[impl kiln.fleet.dispatcher_concurrent_tasks]
    /// Run the concurrent dispatcher lanes until `stop` transitions to `true`
    /// or [`super::helpers::constants::MAX_DISPATCH_TICKS`] elapses.
    pub fn run_until(mut self, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.shutdown_flag = Some(std::sync::Arc::clone(&stop));
        let shutdown = concurrent::DispatcherShutdown::new(Some(stop));
        self.run_concurrent(shutdown);
    }

    /// Reopen the dispatcher's dedicated SQLite connection if the underlying
    /// database file was atomically replaced (e.g., by a Raft snapshot install).
    pub(crate) fn refresh_store_if_replaced(&mut self) -> Result<(), String> {
        let current = self.service.store.generation();
        if current != self.store_generation {
            self.store = self.service.store.open_coordinator()?;
            self.store_generation = current;
        }
        Ok(())
    }

    // r[impl kiln.fleet.dispatch]
    /// One tick at `now_ms`.
    ///
    /// # Errors
    /// Returns a store diagnostic that stopped the tick.
    pub fn tick(&mut self, now_ms: u64) -> Result<TickReport, String> {
        self.refresh_store_if_replaced()?;
        if self.service.cluster().is_some() && !self.service.is_commit_authority() {
            return Ok(TickReport::default());
        }
        let config = std::sync::Arc::clone(&self.service.config);
        let live_policy = self.service.live_policy_snapshot();
        if self.herdr.is_some() {
            self.recover_expired(now_ms)?;
        }
        let (window, foreign) = self.read_swarm_foreign(now_ms);
        let effective_foreign = self.effective_foreign_claims(foreign.as_deref(), now_ms);
        self.claim_expiry_pass(now_ms, &config.machine, &effective_foreign)?;
        self.mirror_swarm_claims(window.as_deref())?;
        self.autonomous_swarm_watchdog_step(now_ms);
        if config.dispatch.cairn_auto_import {
            self.cairn_auto_import_step(now_ms);
        }
        self.sync_reconcile_driver(live_policy.autonomous_reconcile);
        if live_policy.autonomous_reconcile {
            self.autonomous_reconcile_step(now_ms, &effective_foreign);
        }
        if self
            .rollout_state
            .sync_from_live_policy(&live_policy, now_ms)
            && !self.rollout_state.enabled
        {
            self.service
                .update_rollout_loop_snapshot(self.rollout_state.snapshot());
        }
        self.autonomous_rollout_step(now_ms, live_policy.autonomous_reconcile);
        self.merge_train_driver_step(now_ms);
        let Some(herdr) = self.herdr.clone() else {
            self.service
                .record_tick_summary(crate::controls::summarize_tick(
                    now_ms,
                    0,
                    0_u64,
                    0_u64,
                    Vec::new(),
                ));
            return Ok(TickReport::default());
        };
        self.dispatch_herdr_tick(&herdr, &config, &live_policy, foreign.as_deref(), now_ms)
    }

    fn merge_train_driver_step(&mut self, now_ms: u64) {
        run_merge_train_driver_step(
            &self.service,
            self.merge_train_driver.as_mut(),
            &mut self.last_merge_train_step_ms,
            self.merge_train_step_interval_ms,
            now_ms,
        );
    }

    fn dispatch_herdr_tick(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        config: &crate::config::FleetConfig,
        live_policy: &kiln_fleet_core::live_policy::LivePolicyState,
        foreign: Option<&[kiln_fleet_core::ForeignClaim]>,
        now_ms: u64,
    ) -> Result<TickReport, String> {
        self.poll_active_agents(herdr, now_ms)?;
        let controls = self.service.controls_snapshot();
        let is_dispatch_paused = controls.dispatch_pause.paused;
        let snapshot = self.observe_host_load(herdr, config, live_policy, &controls, now_ms);
        let free_slots = if is_dispatch_paused {
            0
        } else {
            snapshot.raw_free_slots
        };
        let policy = config.policy.fleet();
        let planned = self.store.fleet_plan(now_ms, free_slots, &policy)?;
        let mut deferred_items = DeferredQueue::new();
        record_global_deferral(
            &mut deferred_items,
            &controls,
            &snapshot,
            is_dispatch_paused,
        );
        let performed = self.execute_planned_effects(
            herdr,
            &planned,
            is_dispatch_paused,
            &super::effects::EffectContext {
                now_ms,
                occupancy: &snapshot.dispatch_occupancy,
                foreign,
            },
            &mut deferred_items,
        );
        self.store
            .fleet_record_issued_with_policy(now_ms, free_slots, &performed, &policy)?;
        // r[impl kiln.fleet.watch_log_delta_stream]
        if !performed.is_empty() {
            self.service.notify_watch();
        }
        self.service
            .record_tick_summary(crate::controls::summarize_tick(
                now_ms,
                free_slots,
                planned.len(),
                performed.len(),
                deferred_items.into_vec(),
            ));
        Ok(TickReport {
            free_slots,
            planned,
            performed,
        })
    }

    fn execute_planned_effects(
        &mut self,
        herdr: &kiln_adapter_herdr::HerdrClient,
        planned: &[kiln_fleet_core::FleetEffect],
        is_dispatch_paused: bool,
        context: &super::effects::EffectContext<'_>,
        deferred_items: &mut DeferredQueue,
    ) -> Vec<kiln_fleet_core::FleetEffect> {
        let mut performed = Vec::with_capacity(planned.len());
        for effect in planned {
            if is_dispatch_paused
                && matches!(
                    effect,
                    kiln_fleet_core::FleetEffect::ClaimNext
                        | kiln_fleet_core::FleetEffect::Place { .. }
                )
            {
                continue;
            }
            if self.perform(herdr, effect, context, deferred_items) {
                performed.push(effect.clone());
            }
        }
        performed
    }
}

pub(super) fn run_merge_train_driver_step(
    service: &crate::api::Service,
    merge_train_driver: Option<&mut crate::merge_train::MergeTrainDriver>,
    last_step_ms: &mut Option<u64>,
    step_interval_ms: u64,
    now_ms: u64,
) {
    if let Some(last_ms) = *last_step_ms
        && now_ms.saturating_sub(last_ms) < step_interval_ms
    {
        return;
    }
    let Some(driver) = merge_train_driver else {
        return;
    };
    *last_step_ms = Some(now_ms);
    match driver.step(now_ms) {
        Ok(report)
            if !report.landed_prefixes.is_empty()
                || !report.evicted_candidates.is_empty()
                || !report.bisect_probes_scheduled.is_empty() =>
        {
            service.notify_watch();
            crate::log::info(
                "dispatch.merge_train_step",
                serde_json::json!({
                    "observed_ms": now_ms,
                    "synced": report.speculative_synced,
                    "landed_batches": report.landed_prefixes.len(),
                    "evicted": report.evicted_candidates.len(),
                    "bisect_probes": report.bisect_probes_scheduled.len(),
                }),
            );
        }
        Ok(_) => {}
        Err(error) => {
            crate::log::warn(
                "dispatch.merge_train_step_failed",
                serde_json::json!({ "observed_ms": now_ms, "error": error }),
            );
        }
    }
}

fn init_merge_train_driver(
    config: &crate::config::FleetConfig,
    working_dir: &std::path::Path,
) -> Option<crate::merge_train::MergeTrainDriver> {
    let store = match crate::merge_train::MergeTrainStore::open(&config.implementer.database) {
        Ok(store) => std::sync::Arc::new(store),
        Err(error) => {
            crate::log::warn(
                "dispatch.merge_train_init_failed",
                serde_json::json!({ "error": error }),
            );
            return None;
        }
    };
    let state_root = config
        .implementer
        .database
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(
            || std::path::PathBuf::from("kiln-speculative-train"),
            |parent| parent.join("speculative-train"),
        );
    let mut port = crate::merge_train::SubprocessSpeculativePort::new(
        std::path::PathBuf::from("jj"),
        std::path::PathBuf::from(super::helpers::constants::BRANCHFS_FUSE_PROGRAM),
        working_dir.to_path_buf(),
        state_root,
    );
    if let Some(lattice_bin) = crate::runtime::env_var("KILN_MERGE_TRAIN_LATTICE_BINARY")
        .filter(|val| !val.trim().is_empty())
    {
        port = port.with_lattice_binary(std::path::PathBuf::from(lattice_bin.trim()));
    }
    if let Some(gate_mode) = resolve_merge_train_gate_mode(config, working_dir) {
        port = port.with_gate_mode(gate_mode);
    }
    Some(crate::merge_train::MergeTrainDriver::new(
        store,
        std::sync::Arc::new(port),
        config.merge_train_hooks.clone(),
    ))
}

fn resolve_merge_train_gate_mode(
    config: &crate::config::FleetConfig,
    working_dir: &std::path::Path,
) -> Option<crate::merge_train::GateMode> {
    if let Some(workflow) = crate::runtime::env_var("KILN_MERGE_TRAIN_LATTICE_WORKFLOW")
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
    {
        return Some(crate::merge_train::GateMode::LatticeWorkflow {
            workflow_name: workflow,
        });
    }
    if let Some(verify_argv) = config
        .capture
        .as_ref()
        .and_then(|capture| capture.verify_argv.as_ref())
        && let Some((binary, args)) = verify_argv.split_first()
        && !binary.trim().is_empty()
    {
        return Some(crate::merge_train::GateMode::CustomArgv {
            binary: std::path::PathBuf::from(binary),
            args: args.to_vec(),
        });
    }
    if working_dir
        .join(molten_coord::LATTICE_FACTORY_LOOP_WORKFLOW)
        .is_file()
    {
        return Some(crate::merge_train::GateMode::LatticeWorkflow {
            workflow_name: molten_coord::LATTICE_FACTORY_LOOP_NAME.to_owned(),
        });
    }
    None
}

fn record_global_deferral(
    deferred_items: &mut DeferredQueue,
    controls: &crate::controls::FleetControls,
    snapshot: &occupancy::LoadSnapshot,
    is_dispatch_paused: bool,
) {
    if is_dispatch_paused {
        let reason = controls.dispatch_pause.reason.as_deref().map_or_else(
            || "dispatch is paused".to_owned(),
            |reason| format!("dispatch is paused: {reason}"),
        );
        deferred_items.push(crate::controls::DeferredItem { work: None, reason });
    } else if snapshot.raw_free_slots == 0 && snapshot.total_unfiltered_slots > 0 {
        deferred_items.push(crate::controls::DeferredItem {
            work: None,
            reason: "all available machines are draining".to_owned(),
        });
    }
}
