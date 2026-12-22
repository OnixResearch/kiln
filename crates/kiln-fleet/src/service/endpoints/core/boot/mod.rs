//! Service construction, builder methods, store opening, and Herdr accessors.

pub(in crate::gateway) mod seed;

impl crate::gateway::core::Service {
    /// Build the service from a validated configuration (defaults to rollback
    /// journal unless `config.wal_mode` is explicitly set to `Some(true)`).
    ///
    /// # Errors
    /// Returns the enrollment or swarm diagnostic.
    pub fn new(config: crate::config::FleetConfig) -> Result<Self, String> {
        let is_wal_mode = config.wal_mode.unwrap_or(false);
        Self::new_with_wal(config, is_wal_mode)
    }

    /// Build the service from a validated configuration with an explicit SQLite
    /// WAL journal mode selection.
    ///
    /// When the current process was started as a non-bootstrap cluster follower
    /// (`--cluster-node-id` without `--cluster-bootstrap`), initial static
    /// scheduling rows (`disruption_budgets`, `taints`) are NOT pre-seeded into
    /// local SQLite so Raft genesis follower startup never fails on pre-existing
    /// local state.
    ///
    /// # Errors
    /// Returns the enrollment or swarm diagnostic.
    pub fn new_with_wal(
        config: crate::config::FleetConfig,
        is_wal_mode: bool,
    ) -> Result<Self, String> {
        let seed_initial_state = seed::should_seed_from_process_args();
        Self::new_with_wal_and_seed(config, is_wal_mode, seed_initial_state)
    }

    /// Build the service from a validated configuration with explicit WAL and
    /// initial static scheduling-state seeding controls.
    ///
    /// # Errors
    /// Returns the enrollment or swarm diagnostic.
    pub fn new_with_wal_and_seed(
        config: crate::config::FleetConfig,
        is_wal_mode: bool,
        seed_initial_state: bool,
    ) -> Result<Self, String> {
        if let Some(console_url) = &config.console_url {
            crate::config::validate_console_url(console_url)?;
        }
        let store = crate::store::Store::load(
            &config.implementer.database,
            &config.implementer.enrollment,
            config.authority_operator.as_deref(),
            config.authority_config.as_deref(),
        )?
        .with_wal(is_wal_mode);
        let swarm = match config.active_swarm() {
            Some(swarm) => Some(std::sync::Arc::new(crate::swarm::SwarmLink::new(swarm)?)),
            None => None,
        };
        let linear_mirror = match config.active_linear_mirror() {
            Some(mirror_cfg) => Some(std::sync::Arc::new(
                kiln_adapter_linear::mirror::LinearClaimMirror::from_config(mirror_cfg.clone())
                    .map_err(|error| format!("linear_mirror setup failed: {error:?}"))?,
            )),
            None => None,
        };
        let controls = crate::controls::ControlStore::load(&config.implementer.database)?;
        let merge_train = crate::merge_train::MergeTrainStore::open(&config.implementer.database)?;
        let projects = crate::projects::ProjectRegistry::load(&config, &store.enrollment)?;
        let hc_connections = crate::hc_connections::HcConnectionStore::load(&config)?;
        if seed_initial_state {
            seed::seed_initial_scheduling_state(&config, &store);
        }
        let (workload_identity_key_path, workload_issuer) = seed::build_workload_issuer(&config)?;
        let initial_live_policy = controls
            .snapshot()
            .live_policy
            .unwrap_or_else(|| seed::initial_live_policy(&config));
        let initial_watch_rv = initial_head_rv(&store);
        let slurm =
            std::sync::Arc::new(crate::slurm::SlurmClusterBridge::new(config.slurm.clone()));
        let slurm_provisioner = std::sync::Arc::new(
            crate::autoscaler::SlurmComputeProvisioner::new(std::sync::Arc::clone(&slurm)),
        );
        let schedule_adapter =
            crate::orchestrate::plane::cluster::schedule::AspenDurableScheduleAdapter::new();
        schedule_adapter.configure_tick(
            crate::orchestrate::plane::cluster::schedule::ScheduledTickKind::CairnIntake,
            crate::orchestrate::plane::cluster::schedule::DurableScheduleTickConfig {
                interval_ms: config
                    .dispatch
                    .cairn_auto_import_interval_ms
                    .max(crate::config::MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS),
                lease_ttl_ms:
                    crate::orchestrate::plane::cluster::schedule::DEFAULT_SCHEDULE_LEASE_TTL_MS,
            },
        );
        Ok(Self {
            identity: crate::identity::PeerIdentity::new(&config),
            config: std::sync::Arc::new(config),
            store,
            swarm,
            linear_mirror,
            clock: crate::log::now_ms,
            machine_observations: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            core_observations: std::sync::Mutex::new(
                crate::gateway::core::HostObservations::empty(),
            ),
            controls,
            herdr: std::sync::RwLock::new(None),
            rex: std::sync::RwLock::new(None),
            last_tick: std::sync::RwLock::new(None),
            watch_notifier: std::sync::Arc::new((
                std::sync::Mutex::new(0),
                std::sync::Condvar::new(),
            )),
            watch_epoch_tx: tokio::sync::watch::channel(0).0,
            control_plane: std::sync::OnceLock::new(),
            cluster: std::sync::OnceLock::new(),
            ci_triggers: std::sync::OnceLock::new(),
            watch_hub: std::sync::RwLock::new(kiln_http_shell::watch_hub::WatchHub::with_config(
                crate::service::net::default_watch_config(),
            )),
            watch_publish_rv: std::sync::Mutex::new(initial_watch_rv),
            workload_issuer: std::sync::Mutex::new(workload_issuer),
            workload_identity_key_path,
            live_policy: std::sync::RwLock::new(initial_live_policy),
            merge_train,
            projects,
            pane_leases: std::sync::Mutex::new(
                kiln_fleet_core::multi_user::PaneLeaseRegistry::new(),
            ),
            pane_cache: crate::pane_hub::PaneCache::new(crate::pane_hub::DEFAULT_PANE_CACHE_TTL_MS),
            pane_stream_broker: std::sync::Arc::new(crate::pane_hub::PaneStreamBroker::new()),
            hc_connections,
            work_meta: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            slurm,
            slurm_provisioner,
            raft_noop_sweeps_total: std::sync::atomic::AtomicU64::new(0),
            watchdog_probes: std::sync::Mutex::new(
                crate::gateway::core::WatchdogProbeInbox::empty(),
            ),
            rollout_loop_snapshot: std::sync::RwLock::new(
                crate::gateway::core::RolloutLoopSnapshot::default(),
            ),
            schedule_adapter,
            live_guest_move_provider: std::sync::Mutex::new(None),
        })
    }

    /// Lazily initialize and return the service-scoped persistent live
    /// Cloud Hypervisor guest-move provider when active-move prerequisites
    /// are configured.
    pub fn live_guest_move_provider(
        &self,
    ) -> Result<
        Option<
            std::sync::Arc<std::sync::Mutex<crate::guest_move::CloudHypervisorGuestMoveProvider>>,
        >,
        String,
    > {
        crate::guest_move::live_guest_move_provider(self)
    }

    /// Increment the counter of idle dispatcher sweep passes skipped without
    /// committing a Raft no-op entry.
    pub(crate) fn record_raft_noop_sweep(&self) {
        self.raft_noop_sweeps_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    /// Total idle dispatcher sweep passes skipped without committing a Raft no-op.
    #[must_use]
    pub(crate) fn raft_noop_sweeps_total(&self) -> u64 {
        self.raft_noop_sweeps_total
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Reconfigure SQLite WAL journal mode on the service store.
    #[must_use]
    pub fn with_wal(mut self, is_enabled: bool) -> Self {
        self.store = self.store.with_wal(is_enabled);
        self
    }

    /// Replace the Slurm CLI runner (for deterministic integration tests).
    #[must_use]
    pub fn with_slurm_runner(
        mut self,
        runner: std::sync::Arc<dyn crate::slurm::SlurmCommandRunner>,
    ) -> Self {
        let slurm = std::sync::Arc::new(crate::slurm::SlurmClusterBridge::with_runner(
            self.config.slurm.clone(),
            runner,
        ));
        self.slurm_provisioner = std::sync::Arc::new(
            crate::autoscaler::SlurmComputeProvisioner::new(std::sync::Arc::clone(&slurm)),
        );
        self.slurm = slurm;
        self
    }

    /// Install an explicit Linear live claim mirror (for deterministic integration tests).
    #[must_use]
    pub fn with_linear_mirror(
        mut self,
        mirror: Option<std::sync::Arc<kiln_adapter_linear::mirror::LinearClaimMirror>>,
    ) -> Self {
        self.linear_mirror = mirror;
        self
    }

    /// Shared Slurm cluster bridge.
    #[must_use]
    pub fn slurm_bridge(&self) -> std::sync::Arc<crate::slurm::SlurmClusterBridge> {
        std::sync::Arc::clone(&self.slurm)
    }

    /// Attach the live `HerdrClient` and initialize machine observation slots.
    pub fn set_herdr(&self, client: kiln_adapter_herdr::HerdrClient) {
        self.configure_machine_observations(client.inventory());
        self.projects
            .refresh_from_inventory(client.inventory(), &self.config.machine);
        if let Ok(mut guard) = self.herdr.write() {
            *guard = Some(client);
        }
    }

    pub(crate) fn herdr_client(&self) -> Option<kiln_adapter_herdr::HerdrClient> {
        self.herdr.read().ok().and_then(|guard| guard.clone())
    }

    /// Attach an independent live `RexClient` (by Superlogical) running side-by-side with Herdr.
    pub fn set_rex(&self, client: kiln_adapter_rex::RexClient) {
        if let Ok(mut guard) = self.rex.write() {
            *guard = Some(client);
        }
    }

    pub(crate) fn rex_client(&self) -> Option<kiln_adapter_rex::RexClient> {
        self.rex.read().ok().and_then(|guard| guard.clone())
    }

    #[must_use]
    pub fn controls_snapshot(&self) -> crate::controls::FleetControls {
        self.controls.snapshot()
    }

    #[must_use]
    pub fn is_machine_draining(&self, machine: &str) -> bool {
        self.controls.snapshot().is_draining(machine)
    }

    pub(crate) fn record_tick_summary(&self, summary: crate::controls::TickSummary) {
        if let Ok(mut guard) = self.last_tick.write() {
            *guard = Some(summary);
        }
    }

    /// Attach the unified control-plane status published through `/v1/health`.
    /// A second attach is ignored: the first supervisor owns the status.
    pub fn attach_control_plane(
        &self,
        status: std::sync::Arc<crate::orchestrate::plane::ControlPlaneStatus>,
    ) {
        if self.control_plane.set(status).is_err() {
            crate::log::warn(
                "service.control_plane_already_attached",
                serde_json::json!({}),
            );
        }
    }

    /// Attach the CI trigger actor's ingress, enabling `POST /v1/triggers/*`.
    /// A second attach is ignored: the first supervisor owns the actor.
    pub fn attach_trigger_handle(&self, handle: crate::orchestrate::triggers::TriggerHandle) {
        if self.ci_triggers.set(handle).is_err() {
            crate::log::warn(
                "service.trigger_handle_already_attached",
                serde_json::json!({}),
            );
        }
    }

    pub(in crate::gateway) fn trigger_handle(
        &self,
    ) -> Option<&crate::orchestrate::triggers::TriggerHandle> {
        self.ci_triggers.get()
    }

    /// Attach the running cluster voter; from then on every replicated
    /// claim/work commit must pass its leader fence. A second attach is
    /// ignored: the first supervisor owns the voter.
    pub fn attach_cluster(
        &self,
        node: std::sync::Arc<crate::orchestrate::plane::ClusterCoordinator>,
    ) {
        if self.cluster.set(node).is_err() {
            crate::log::warn("service.cluster_already_attached", serde_json::json!({}));
        }
    }

    pub(crate) fn cluster(&self) -> Option<&crate::orchestrate::plane::ClusterCoordinator> {
        self.cluster.get().map(std::sync::Arc::as_ref)
    }

    /// Whether this plane may originate fleet effects outside the replicated
    /// state machine (CI-start admission, external mirror events): always
    /// single-node, and in cluster mode only while it is the fenced leader.
    pub(crate) fn is_commit_authority(&self) -> bool {
        self.cluster()
            .is_none_or(|cluster| cluster.verify_leader().is_ok())
    }

    /// Structured control-plane readiness, present only in unified mode.
    #[must_use]
    pub fn control_plane_snapshot(&self) -> Option<serde_json::Value> {
        self.control_plane
            .get()
            .map(|status| status.snapshot((self.clock)()))
    }

    /// Subscribe to the watch epoch: the receiver wakes once per committed
    /// mutation, so async consumers never poll `/v1/watch` over localhost.
    #[must_use]
    pub fn subscribe_watch_epoch(&self) -> tokio::sync::watch::Receiver<u64> {
        self.watch_epoch_tx.subscribe()
    }

    /// Open only the holder seeds admitted for this route, merging active dynamic
    /// enrolled repositories into the effective `Enrollment`.
    pub(in crate::gateway) fn open(
        &self,
        route: &str,
    ) -> Result<crate::store::PooledImplementer, crate::gateway::core::ReplyErr> {
        let mut store = self.store.clone();
        store.enrollment = self.projects.effective_enrollment(&self.store.enrollment);
        store
            .open_route(route)
            .map_err(|error| crate::gateway::core::diag::store_error(&error).into())
    }

    pub(in crate::gateway) fn json_store_query<T: serde::Serialize>(
        &self,
        route: &str,
        field: &str,
        query: impl FnOnce(&mut kiln_implementer::Implementer) -> Result<T, String>,
    ) -> crate::gateway::core::Handled {
        let mut pool = self.open(route)?;
        let value = query(crate::gateway::core::checked_out_mut(&mut pool)?)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ field: value }),
        ))
    }

    pub(in crate::gateway) fn foreign(
        &self,
        now_ms: u64,
    ) -> Result<Vec<kiln_fleet_core::ForeignClaim>, crate::gateway::core::ReplyErr> {
        match &self.swarm {
            Some(swarm) => swarm.foreign(now_ms).map_err(|error| {
                crate::gateway::core::err_reply(503, "fleet_swarm_unavailable", error)
            }),
            None => Ok(Vec::new()),
        }
    }
}

fn initial_head_rv(store: &crate::store::Store) -> u64 {
    if !store.database.exists() {
        return 0;
    }
    if let Some(rv) = store.fleet_head_rv_read_only() {
        return rv;
    }
    store
        .open_route("GET /v1/watch")
        .ok()
        .and_then(|mut pool| {
            pool.implementer_mut()
                .ok()
                .and_then(|imp| imp.fleet_head_rv().ok())
        })
        .unwrap_or(0)
}
