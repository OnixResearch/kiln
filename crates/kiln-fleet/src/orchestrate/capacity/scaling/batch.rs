//! Slurm batch-job compute provisioner implementing [`super::types::ComputeProvisioner`].

use super::types::ComputeProvisioner;

/// Default worker CPUs requested by [`SlurmComputeProvisioner`] when clamping to cluster limits.
pub const DEFAULT_SLURM_WORKER_CPUS: u32 = 4;
/// Default worker memory (MiB) requested by [`SlurmComputeProvisioner`].
pub const DEFAULT_SLURM_WORKER_MEMORY_MB: u64 = 4_096;
/// Default worker time limit (minutes) requested by [`SlurmComputeProvisioner`].
pub const DEFAULT_SLURM_WORKER_TIME_MINUTES: u32 = 60;

/// Slurm batch-job compute provisioner implementing [`super::types::ComputeProvisioner`] for
/// [`kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm`].
///
/// Submits bounded worker batch jobs through [`crate::slurm::SlurmClusterBridge`]
/// on scale-up and cancels excess worker jobs via `scancel` on scale-down.
#[derive(Debug)]
pub struct SlurmComputeProvisioner {
    bridge: std::sync::Arc<crate::slurm::SlurmClusterBridge>,
    max_workers: u32,
    worker_cpus: u32,
    worker_memory_mb: u64,
    worker_gpus: u32,
    worker_time_limit_minutes: u32,
    worker_command: Vec<String>,
    leases: std::sync::Mutex<
        std::collections::BTreeMap<String, Vec<super::types::ProvisionedWorkerLease>>,
    >,
}

impl SlurmComputeProvisioner {
    /// Construct a Slurm compute provisioner backed by `bridge`.
    #[must_use]
    pub fn new(bridge: std::sync::Arc<crate::slurm::SlurmClusterBridge>) -> Self {
        Self::with_max_workers(bridge, kiln_fleet_core::autoscaler::MAX_POOL_WORKERS)
    }

    /// Construct a Slurm compute provisioner with an explicit worker ceiling.
    #[must_use]
    pub fn with_max_workers(
        bridge: std::sync::Arc<crate::slurm::SlurmClusterBridge>,
        max_workers: u32,
    ) -> Self {
        Self {
            bridge,
            max_workers: max_workers.clamp(1, kiln_fleet_core::autoscaler::MAX_POOL_WORKERS),
            worker_cpus: DEFAULT_SLURM_WORKER_CPUS,
            worker_memory_mb: DEFAULT_SLURM_WORKER_MEMORY_MB,
            worker_gpus: 0,
            worker_time_limit_minutes: DEFAULT_SLURM_WORKER_TIME_MINUTES,
            worker_command: vec!["kiln-worker".to_owned(), "--ephemeral".to_owned()],
            leases: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.bridge.is_enabled()
    }

    /// Inspect currently tracked Slurm worker leases for `pool_id`.
    ///
    /// # Errors
    /// Returns a diagnostic if `pool_id` is invalid or the internal lock is poisoned.
    pub fn active_workers(
        &self,
        pool_id: &str,
    ) -> Result<Vec<super::types::ProvisionedWorkerLease>, String> {
        super::types::validate_pool_id(pool_id)?;
        let guard = self
            .leases
            .lock()
            .map_err(|_| "autoscaler_lock: slurm provisioner lock poisoned".to_owned())?;
        Ok(guard.get(pool_id).cloned().unwrap_or_default())
    }

    fn build_submit_request(
        &self,
        cfg: &crate::config::SlurmFleetConfig,
        pool_id: &str,
        index: u32,
    ) -> kiln_fleet_core::wire_types::SlurmSubmitRequest {
        let mut command = self.worker_command.clone();
        command.push("--pool".to_owned());
        command.push(pool_id.to_owned());
        let label = format!("kiln-{pool_id}-{index}");
        let trimmed_label: String = label
            .chars()
            .take(crate::slurm::MAX_SLURM_JOB_LABEL_BYTES)
            .collect();
        kiln_fleet_core::wire_types::SlurmSubmitRequest {
            partition: cfg.default_partition.clone(),
            cpus: self.worker_cpus.clamp(1, cfg.max_cpus),
            memory_mb: self
                .worker_memory_mb
                .clamp(crate::config::MIN_SLURM_MEMORY_MB, cfg.max_memory_mb),
            gpus: self.worker_gpus.min(cfg.max_gpus),
            time_limit_minutes: self
                .worker_time_limit_minutes
                .clamp(1, cfg.max_time_limit_minutes),
            command,
            work_id: None,
            tenant: None,
            job_label: Some(trimmed_label),
            expected_rv: None,
            depends_on_job_ids: Vec::new(),
            working_dir: None,
            repository: None,
            change_id: None,
        }
    }
}

impl ComputeProvisioner for SlurmComputeProvisioner {
    fn kind(&self) -> kiln_fleet_core::autoscaler::ComputeProviderKind {
        kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm
    }

    fn scale_up(
        &self,
        pool_id: &str,
        delta: u32,
        now_ms: u64,
    ) -> Result<super::types::ProvisionedWorkers, String> {
        super::types::validate_pool_id(pool_id)?;
        if delta == 0 {
            return Err("autoscaler_scale_up: delta must be at least 1".into());
        }
        let Some(cfg) = self.bridge.config().filter(|c| c.enabled) else {
            return Err(format!(
                "compute_provisioner_unavailable: cannot scale_up pool '{pool_id}' (Slurm): slurm cluster integration is not configured or disabled"
            ));
        };
        let mut guard = self
            .leases
            .lock()
            .map_err(|_| "autoscaler_lock: slurm provisioner lock poisoned".to_owned())?;
        let pool_leases = guard.entry(pool_id.to_owned()).or_default();
        let current_count = u32::try_from(pool_leases.len())
            .map_err(|_| "autoscaler_capacity: active worker count exceeds u32".to_owned())?;
        let next_count = current_count
            .checked_add(delta)
            .ok_or_else(|| "autoscaler_capacity: worker count overflow".to_owned())?;
        let hard_cap = self
            .max_workers
            .min(kiln_fleet_core::autoscaler::MAX_POOL_WORKERS);
        if next_count > hard_cap {
            return Err(format!(
                "autoscaler_capacity: pool '{pool_id}' cannot scale up by {delta} from {current_count} beyond limit {hard_cap}"
            ));
        }

        let capacity = usize::try_from(delta)
            .map_err(|_| "autoscaler_capacity: scale_up delta exceeds usize".to_owned())?;
        let mut worker_ids = Vec::with_capacity(capacity);
        for index in 0..delta {
            let req = self.build_submit_request(cfg, pool_id, index);
            let submitted = self
                .bridge
                .submit_job(&req, "autoscaler", now_ms)
                .map_err(|err| format!("{}: {}", err.code(), err.message()))?;
            let worker_id = submitted.correlation_id;
            pool_leases.push(super::types::ProvisionedWorkerLease {
                schema: super::types::WORKER_LEASE_SCHEMA.to_owned(),
                pool_id: pool_id.to_owned(),
                worker_id: worker_id.clone(),
                provider: kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm,
                created_ms: now_ms,
            });
            worker_ids.push(worker_id);
        }

        Ok(super::types::ProvisionedWorkers {
            pool_id: pool_id.to_owned(),
            provider: kiln_fleet_core::autoscaler::ComputeProviderKind::Slurm,
            worker_ids,
            provisioned_ms: now_ms,
        })
    }

    fn scale_down(&self, pool_id: &str, delta: u32, _now_ms: u64) -> Result<Vec<String>, String> {
        super::types::validate_pool_id(pool_id)?;
        if delta == 0 {
            return Err("autoscaler_scale_down: delta must be at least 1".into());
        }
        if !self.bridge.is_enabled() {
            return Err(format!(
                "compute_provisioner_unavailable: cannot scale_down pool '{pool_id}' (Slurm): slurm cluster integration is not configured or disabled"
            ));
        }
        let mut guard = self
            .leases
            .lock()
            .map_err(|_| "autoscaler_lock: slurm provisioner lock poisoned".to_owned())?;
        let pool_leases = guard.entry(pool_id.to_owned()).or_default();
        let requested = usize::try_from(delta)
            .map_err(|_| "autoscaler_scale_down: delta exceeds usize".to_owned())?;
        if requested > pool_leases.len() {
            return Err(format!(
                "autoscaler_scale_down: requested retirement of {delta} slurm workers in pool '{pool_id}', but only {} active leases exist",
                pool_leases.len()
            ));
        }
        let mut retired = Vec::with_capacity(requested);
        for _ in 0..requested {
            if let Some(lease) = pool_leases.pop() {
                let _ = self
                    .bridge
                    .cancel_job(
                        &lease.worker_id,
                        Some("autoscaler scale_down"),
                        "autoscaler",
                    )
                    .map_err(|err| format!("{}: {}", err.code(), err.message()))?;
                retired.push(lease.worker_id);
            }
        }
        Ok(retired)
    }
}
