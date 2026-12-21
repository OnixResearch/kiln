//! Core Slurm cluster bridge state, status polling, and tracked job registry.

/// First-class Slurm HPC cluster bridge owned by `kiln-fleet` `Service`.
#[derive(Debug)]
pub struct SlurmClusterBridge {
    config: Option<crate::config::SlurmFleetConfig>,
    pub(super) runner: std::sync::Arc<dyn super::proc::SlurmCommandRunner>,
    pub(super) cache: super::memo::SlurmCache,
    pub(super) tracked_jobs:
        std::sync::Mutex<std::collections::BTreeMap<String, super::proc::TrackedSlurmJob>>,
    pub(super) submit_seq: std::sync::atomic::AtomicU64,
    /// Serializes `squeue` capacity check + `sbatch` submission + cache invalidation
    /// so concurrent submissions cannot race past `max_in_flight`.
    pub(super) submit_lock: std::sync::Mutex<()>,
}

impl SlurmClusterBridge {
    /// Construct a bridge using the production bounded subprocess runner.
    #[must_use]
    pub fn new(config: Option<crate::config::SlurmFleetConfig>) -> Self {
        Self::with_runner(config, std::sync::Arc::new(super::proc::BoundedSlurmRunner))
    }

    /// Construct a bridge with an explicit injectable
    /// [`super::proc::SlurmCommandRunner`].
    #[must_use]
    pub fn with_runner(
        config: Option<crate::config::SlurmFleetConfig>,
        runner: std::sync::Arc<dyn super::proc::SlurmCommandRunner>,
    ) -> Self {
        Self {
            config,
            runner,
            cache: super::memo::SlurmCache::new(super::fault::DEFAULT_SLURM_CACHE_TTL_MS),
            tracked_jobs: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            submit_seq: std::sync::atomic::AtomicU64::new(1),
            submit_lock: std::sync::Mutex::new(()),
        }
    }

    /// Override the single-flight status cache TTL (useful in tests).
    #[must_use]
    pub fn with_cache_ttl(mut self, ttl_ms: u64) -> Self {
        self.cache = super::memo::SlurmCache::new(ttl_ms);
        self
    }

    /// Whether Slurm is both configured and enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.config.as_ref().is_some_and(|cfg| cfg.enabled)
    }

    /// Static Slurm configuration, when present.
    #[must_use]
    pub const fn config(&self) -> Option<&crate::config::SlurmFleetConfig> {
        self.config.as_ref()
    }

    /// Monotonic cache revision for `ETag` construction.
    #[must_use]
    pub fn cache_rv(&self) -> u64 {
        self.cache.rv()
    }

    /// Invalidate cached cluster state.
    pub fn invalidate_cache(&self) {
        self.cache.invalidate();
    }

    pub(super) fn require_enabled(
        &self,
    ) -> Result<&crate::config::SlurmFleetConfig, super::fault::SlurmError> {
        match &self.config {
            Some(cfg) if cfg.enabled => Ok(cfg),
            Some(_) => Err(super::fault::SlurmError::NotConfigured {
                message: "slurm cluster integration is configured but disabled".to_owned(),
            }),
            None => Err(super::fault::SlurmError::NotConfigured {
                message: "slurm cluster integration is not configured".to_owned(),
            }),
        }
    }

    /// Query cached or live cluster capacity, partitions, and active jobs.
    ///
    /// Never fails with a hard error when unconfigured or disabled: returns a
    /// structured `SlurmClusterStatusDto` with `configured` / `enabled` flags.
    #[must_use]
    pub fn status(&self, now_ms: u64) -> kiln_fleet_core::wire_types::SlurmClusterStatusDto {
        let Some(cfg) = &self.config else {
            return kiln_fleet_core::wire_types::SlurmClusterStatusDto {
                configured: false,
                enabled: false,
                cluster: None,
                default_partition: None,
                allowed_partitions: Vec::new(),
                active_jobs: 0,
                max_in_flight: 0,
                cached_at_ms: 0,
                partitions: Vec::new(),
                jobs: Vec::new(),
                error: None,
            };
        };
        if !cfg.enabled {
            return kiln_fleet_core::wire_types::SlurmClusterStatusDto {
                configured: true,
                enabled: false,
                cluster: Some(cfg.cluster.clone()),
                default_partition: Some(cfg.default_partition.clone()),
                allowed_partitions: cfg.allowed_partitions.clone(),
                active_jobs: 0,
                max_in_flight: cfg.max_in_flight,
                cached_at_ms: now_ms,
                partitions: Vec::new(),
                jobs: Vec::new(),
                error: None,
            };
        }
        self.cache
            .get_or_fetch(now_ms, || self.fetch_status(cfg, now_ms))
    }

    fn fetch_status(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
        now_ms: u64,
    ) -> kiln_fleet_core::wire_types::SlurmClusterStatusDto {
        let mut errors = Vec::with_capacity(2);
        let partitions = match self.poll_sinfo_partitions(cfg) {
            Ok(rows) => rows,
            Err(err) => {
                errors.push(err);
                Vec::new()
            }
        };
        let mut jobs = match self.poll_squeue_jobs(cfg) {
            Ok(rows) => rows,
            Err(err) => {
                errors.push(err);
                Vec::new()
            }
        };
        self.enrich_jobs_from_tracked(&mut jobs);
        let active_jobs = jobs.len();
        kiln_fleet_core::wire_types::SlurmClusterStatusDto {
            configured: true,
            enabled: true,
            cluster: Some(cfg.cluster.clone()),
            default_partition: Some(cfg.default_partition.clone()),
            allowed_partitions: cfg.allowed_partitions.clone(),
            active_jobs,
            max_in_flight: cfg.max_in_flight,
            cached_at_ms: now_ms,
            partitions,
            jobs,
            error: if errors.is_empty() {
                None
            } else {
                Some(errors.join("; "))
            },
        }
    }

    fn poll_slurm_table<T>(
        &self,
        tool: &str,
        bin: &std::path::Path,
        format_spec: &str,
        work_dir: &std::path::Path,
        parse: impl FnOnce(&str) -> Vec<T>,
    ) -> Result<Vec<T>, String> {
        let args = vec![
            "--noheader".to_owned(),
            "-o".to_owned(),
            format_spec.to_owned(),
        ];
        match self.runner.run(bin, &args, work_dir, None) {
            Ok(out) if out.succeeded() => Ok(parse(&out.stdout)),
            Ok(out) => Err(format!(
                "{tool} exited with {:?}: {}",
                out.exit_code,
                super::codec::rules::first_line_sanitized(&out.stderr)
            )),
            Err(err) => Err(format!("{tool} failed: {err}")),
        }
    }

    fn poll_sinfo_partitions(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
    ) -> Result<Vec<kiln_fleet_core::wire_types::SlurmPartitionDto>, String> {
        self.poll_slurm_table(
            "sinfo",
            &cfg.sinfo,
            super::fault::SINFO_FORMAT,
            &cfg.work_dir,
            super::codec::parse_sinfo_partitions,
        )
    }

    fn poll_squeue_jobs(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
    ) -> Result<Vec<kiln_fleet_core::wire_types::SlurmJobSummaryDto>, String> {
        self.poll_slurm_table(
            "squeue",
            &cfg.squeue,
            super::fault::SQUEUE_FORMAT,
            &cfg.work_dir,
            super::codec::parse_squeue_jobs,
        )
    }

    fn enrich_jobs_from_tracked(
        &self,
        jobs: &mut [kiln_fleet_core::wire_types::SlurmJobSummaryDto],
    ) {
        let Ok(tracked) = self.tracked_jobs.lock() else {
            return;
        };
        for job in jobs {
            if let Some(meta) = tracked
                .values()
                .find(|entry| entry.external_ref == job.external_ref)
            {
                job.correlation_id = meta.correlation_id.clone();
                if job.tenant.is_none() {
                    job.tenant = meta.tenant.clone();
                }
                if job.work_id.is_none() {
                    job.work_id = meta.work_id.clone();
                }
                if job.gpus == 0 && meta.gpus > 0 {
                    job.gpus = meta.gpus;
                }
                if job.memory_mb == 0 {
                    job.memory_mb = meta.memory_mb;
                }
                if job.cpus == 0 {
                    job.cpus = meta.cpus;
                }
            }
        }
    }

    pub(super) fn record_tracked_job(&self, job: super::proc::TrackedSlurmJob) {
        if let Ok(mut guard) = self.tracked_jobs.lock() {
            if guard.len() >= super::fault::MAX_TRACKED_SLURM_JOBS
                && !guard.contains_key(&job.correlation_id)
                && let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.submitted_ms)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
            guard.insert(job.correlation_id.clone(), job);
        }
    }

    /// Look up tracked job metadata by Kiln `correlation_id`, `slurm:<id>`, or numeric job ID.
    #[must_use]
    pub fn tracked_job(&self, id_or_correlation: &str) -> Option<super::proc::TrackedSlurmJob> {
        self.find_tracked_job(id_or_correlation)
    }

    pub(super) fn find_tracked_job(
        &self,
        id_or_correlation: &str,
    ) -> Option<super::proc::TrackedSlurmJob> {
        let stripped = id_or_correlation
            .strip_prefix("slurm:")
            .unwrap_or(id_or_correlation);
        let guard = self.tracked_jobs.lock().ok()?;
        if let Some(exact) = guard.get(id_or_correlation) {
            return Some(exact.clone());
        }
        guard
            .values()
            .find(|entry| entry.job_id == stripped || entry.external_ref == id_or_correlation)
            .cloned()
    }
}
