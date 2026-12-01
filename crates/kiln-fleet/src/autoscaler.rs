//! Dynamic compute autoscaling shell and versioned provisioner port for `kiln-fleet`.
//!
//! Pure scaling decisions are computed exclusively by `kiln_fleet_core::autoscaler::plan_compute_scale`.
//! This shell owns the [`ComputeProvisioner`] adapter port, fail-closed default,
//! and atomic [`LocalMicroVmProvisioner`] worker lease persistence via
//! `durable_file_publication`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use durable_file_publication::core::{
    DurabilityMode, PublicationDisposition, PublicationRequest, ReplacementMode,
};
#[cfg(any(target_os = "linux", target_os = "android"))]
use durable_file_publication::shell::LinuxDirectory;
use durable_file_publication::shell::{StageNameSource, publish_one_file};
use kiln_fleet_core::autoscaler::{
    AutoscaleDecision, AutoscaleObservation, AutoscalePoolSpec, ComputeProviderKind,
    MAX_POOL_ID_BYTES, MAX_POOL_WORKERS, plan_compute_scale,
};
use serde::{Deserialize, Serialize};

/// Schema identifier for persisted local microVM worker lease files.
pub const WORKER_LEASE_SCHEMA: &str = "kiln.fleet-worker-lease.v1";
/// Maximum byte length permitted for one worker lease JSON file.
pub const MAX_WORKER_LEASE_BYTES: u64 = 16 * 1_024;
/// File permissions for published worker lease JSON files.
const WORKER_LEASE_FILE_MODE: u32 = 0o600;
/// Maximum staging filename collision retries for durable lease publication.
const WORKER_LEASE_STAGE_ATTEMPTS: usize = 16;

/// Persisted JSON lease for one provisioned worker slot (`worker-<id>.json`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerLease {
    pub schema: String,
    pub pool_id: String,
    pub worker_id: String,
    pub provider: ComputeProviderKind,
    pub created_ms: u64,
}

/// Summary of newly provisioned workers returned by [`ComputeProvisioner::scale_up`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProvisionedWorkers {
    pub pool_id: String,
    pub provider: ComputeProviderKind,
    pub worker_ids: Vec<String>,
    pub provisioned_ms: u64,
}

/// Result of coordinating a pure [`AutoscaleDecision`] through a [`ComputeProvisioner`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutoscaleApplyReport {
    pub pool_id: String,
    pub provider: ComputeProviderKind,
    pub decision: AutoscaleDecision,
    pub applied: bool,
    pub provisioned: Vec<String>,
    pub retired: Vec<String>,
    pub applied_ms: u64,
}

/// Versioned compute provisioner port invoked only after pure planning approves
/// a `ScaleUp` or `ScaleDown` decision.
pub trait ComputeProvisioner: Send + Sync {
    fn kind(&self) -> ComputeProviderKind;

    fn scale_up(
        &self,
        pool_id: &str,
        delta: u32,
        now_ms: u64,
    ) -> Result<ProvisionedWorkers, String>;

    fn scale_down(&self, pool_id: &str, delta: u32, now_ms: u64) -> Result<Vec<String>, String>;
}

/// Fail-closed default provisioner that refuses live mutations with an operator
/// diagnostic until an explicit live compute provisioner is configured.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FailClosedProvisioner {
    kind: ComputeProviderKind,
    reason: String,
}

impl Default for FailClosedProvisioner {
    fn default() -> Self {
        Self {
            kind: ComputeProviderKind::DryRun,
            reason: "no live compute provisioner is configured; failing closed before any scaling mutation".into(),
        }
    }
}

impl FailClosedProvisioner {
    #[must_use]
    pub fn new(kind: ComputeProviderKind, reason: impl Into<String>) -> Self {
        Self {
            kind,
            reason: reason.into(),
        }
    }

    fn unavailable_error(&self, op: &str, pool_id: &str) -> String {
        format!(
            "compute_provisioner_unavailable: cannot {op} pool '{pool_id}' ({:?}): {}",
            self.kind, self.reason
        )
    }
}

impl ComputeProvisioner for FailClosedProvisioner {
    fn kind(&self) -> ComputeProviderKind {
        self.kind
    }

    fn scale_up(
        &self,
        pool_id: &str,
        _delta: u32,
        _now_ms: u64,
    ) -> Result<ProvisionedWorkers, String> {
        Err(self.unavailable_error("scale_up", pool_id))
    }

    fn scale_down(&self, pool_id: &str, _delta: u32, _now_ms: u64) -> Result<Vec<String>, String> {
        Err(self.unavailable_error("scale_down", pool_id))
    }
}

/// Local microVM worker slot provisioner tracking atomic `worker-<id>.json`
/// leases under `<root_dir>/<pool_id>/` using `durable_file_publication`.
#[derive(Debug)]
pub struct LocalMicroVmProvisioner {
    root_dir: PathBuf,
    max_workers: u32,
    lock: Mutex<()>,
    next_seq: AtomicU64,
}

impl LocalMicroVmProvisioner {
    /// Create a local microVM provisioner bounded to [`MAX_POOL_WORKERS`].
    pub fn new(root_dir: PathBuf) -> Result<Self, String> {
        Self::with_max_workers(root_dir, MAX_POOL_WORKERS)
    }

    /// Create a local microVM provisioner with an explicit worker ceiling
    /// (`1..=MAX_POOL_WORKERS`).
    pub fn with_max_workers(root_dir: PathBuf, max_workers: u32) -> Result<Self, String> {
        validate_root_dir(&root_dir)?;
        if max_workers == 0 || max_workers > MAX_POOL_WORKERS {
            return Err(format!(
                "autoscaler_config: max_workers must lie within 1..={MAX_POOL_WORKERS}"
            ));
        }
        Ok(Self {
            root_dir,
            max_workers,
            lock: Mutex::new(()),
            next_seq: AtomicU64::new(1),
        })
    }

    #[must_use]
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    #[must_use]
    pub fn max_workers(&self) -> u32 {
        self.max_workers
    }

    /// Inspect all currently persisted worker leases for `pool_id`, ordered
    /// deterministically by `(created_ms, worker_id)`.
    pub fn active_workers(&self, pool_id: &str) -> Result<Vec<WorkerLease>, String> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| "autoscaler_lock: worker provisioner lock poisoned".to_owned())?;
        self.read_active_workers_locked(pool_id)
    }

    fn pool_dir(&self, pool_id: &str) -> Result<PathBuf, String> {
        validate_pool_id(pool_id)?;
        let dir = self.root_dir.join(pool_id);
        if dir.parent() != Some(self.root_dir.as_path()) {
            return Err(format!(
                "autoscaler_path: pool directory escaped root for '{pool_id}'"
            ));
        }
        if let Ok(meta) = fs::symlink_metadata(&dir)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "autoscaler_path: pool directory {} must not be a symlink",
                dir.display()
            ));
        }
        Ok(dir)
    }

    fn read_active_workers_locked(&self, pool_id: &str) -> Result<Vec<WorkerLease>, String> {
        let dir = self.pool_dir(pool_id)?;
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let mut leases = Vec::new();
        let max_entries = usize::try_from(MAX_POOL_WORKERS).unwrap_or(256);

        for entry in fs::read_dir(&dir)
            .map_err(|e| format!("cannot read worker pool directory {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| format!("cannot read worker pool entry: {e}"))?;
            let file_name = entry.file_name();
            let Some(leaf) = file_name.to_str() else {
                continue;
            };
            if leaf.starts_with('.') || !leaf.starts_with("worker-") || !leaf.ends_with(".json") {
                continue;
            }
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| format!("cannot inspect worker lease {}: {e}", path.display()))?;
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(format!(
                    "autoscaler_path: worker lease {} must be a regular file",
                    path.display()
                ));
            }
            if leases.len() >= max_entries {
                return Err(format!(
                    "autoscaler_capacity: pool '{pool_id}' exceeds MAX_POOL_WORKERS ({MAX_POOL_WORKERS})"
                ));
            }
            let bytes = crate::config::read_bounded(&path, MAX_WORKER_LEASE_BYTES)?;
            let lease: WorkerLease = serde_json::from_slice(&bytes).map_err(|e| {
                format!(
                    "autoscaler_lease_malformed: cannot parse {}: {e}",
                    path.display()
                )
            })?;
            if lease.schema != WORKER_LEASE_SCHEMA || lease.pool_id != pool_id {
                return Err(format!(
                    "autoscaler_lease_malformed: schema or pool_id mismatch in {}",
                    path.display()
                ));
            }
            leases.push(lease);
        }

        leases.sort_by(|a, b| {
            a.created_ms
                .cmp(&b.created_ms)
                .then_with(|| a.worker_id.cmp(&b.worker_id))
        });
        Ok(leases)
    }

    fn allocate_worker_id(&self, pool_id: &str, now_ms: u64) -> String {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kiln.fleet-worker-id.v1\0");
        hasher.update(pool_id.as_bytes());
        hasher.update(&now_ms.to_be_bytes());
        hasher.update(&std::process::id().to_be_bytes());
        hasher.update(&seq.to_be_bytes());
        let hex = hasher.finalize().to_hex();
        let short = hex.as_str().get(..16).unwrap_or("0000000000000000");
        format!("{now_ms}-{seq:04}-{short}")
    }
}

impl ComputeProvisioner for LocalMicroVmProvisioner {
    fn kind(&self) -> ComputeProviderKind {
        ComputeProviderKind::MicroVmPool
    }

    fn scale_up(
        &self,
        pool_id: &str,
        delta: u32,
        now_ms: u64,
    ) -> Result<ProvisionedWorkers, String> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| "autoscaler_lock: worker provisioner lock poisoned".to_owned())?;
        if delta == 0 {
            return Err("autoscaler_scale_up: delta must be at least 1".into());
        }
        let dir = self.pool_dir(pool_id)?;
        let existing = self.read_active_workers_locked(pool_id)?;
        let current_count = u32::try_from(existing.len()).unwrap_or(u32::MAX);
        let next_count = current_count
            .checked_add(delta)
            .ok_or_else(|| "autoscaler_capacity: worker count overflow".to_owned())?;
        let hard_cap = self.max_workers.min(MAX_POOL_WORKERS);
        if next_count > hard_cap {
            return Err(format!(
                "autoscaler_capacity: pool '{pool_id}' cannot scale up by {delta} from {current_count} beyond limit {hard_cap}"
            ));
        }

        fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create worker pool directory {}: {e}", dir.display()))?;

        let mut created_ids = Vec::with_capacity(usize::try_from(delta).unwrap_or(0));
        for _ in 0..delta {
            let worker_id = self.allocate_worker_id(pool_id, now_ms);
            let lease = WorkerLease {
                schema: WORKER_LEASE_SCHEMA.to_owned(),
                pool_id: pool_id.to_owned(),
                worker_id: worker_id.clone(),
                provider: ComputeProviderKind::MicroVmPool,
                created_ms: now_ms,
            };
            let encoded = serde_json::to_vec_pretty(&lease).map_err(|e| e.to_string())?;
            let leaf = format!("worker-{worker_id}.json");
            let target = dir.join(&leaf);
            publish_worker_lease_bytes(&target, &encoded)?;
            created_ids.push(worker_id);
        }

        Ok(ProvisionedWorkers {
            pool_id: pool_id.to_owned(),
            provider: ComputeProviderKind::MicroVmPool,
            worker_ids: created_ids,
            provisioned_ms: now_ms,
        })
    }

    fn scale_down(&self, pool_id: &str, delta: u32, _now_ms: u64) -> Result<Vec<String>, String> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| "autoscaler_lock: worker provisioner lock poisoned".to_owned())?;
        if delta == 0 {
            return Err("autoscaler_scale_down: delta must be at least 1".into());
        }
        let dir = self.pool_dir(pool_id)?;
        let existing = self.read_active_workers_locked(pool_id)?;
        let requested = usize::try_from(delta).unwrap_or(usize::MAX);
        if requested > existing.len() {
            return Err(format!(
                "autoscaler_scale_down: requested retirement of {delta} workers in pool '{pool_id}', but only {} active leases exist",
                existing.len()
            ));
        }

        // Retire newest idle workers first (LIFO deterministic order).
        let mut retired = Vec::with_capacity(requested);
        for lease in existing.iter().rev().take(requested) {
            let leaf = format!("worker-{}.json", lease.worker_id);
            let path = dir.join(&leaf);
            fs::remove_file(&path).map_err(|e| {
                format!(
                    "autoscaler_scale_down: cannot remove worker lease {}: {e}",
                    path.display()
                )
            })?;
            retired.push(lease.worker_id.clone());
        }
        if let Ok(parent_file) = fs::File::open(&dir) {
            let _ = parent_file.sync_all();
        }
        Ok(retired)
    }
}

/// Alias for persisted/tracked compute worker lease records.
pub type ProvisionedWorkerLease = WorkerLease;

/// Default worker CPUs requested by [`SlurmComputeProvisioner`] when clamping to cluster limits.
pub const DEFAULT_SLURM_WORKER_CPUS: u32 = 4;
/// Default worker memory (MiB) requested by [`SlurmComputeProvisioner`].
pub const DEFAULT_SLURM_WORKER_MEMORY_MB: u64 = 4_096;
/// Default worker time limit (minutes) requested by [`SlurmComputeProvisioner`].
pub const DEFAULT_SLURM_WORKER_TIME_MINUTES: u32 = 60;

/// Slurm batch-job compute provisioner implementing [`ComputeProvisioner`] for
/// [`ComputeProviderKind::Slurm`].
///
/// Submits bounded worker batch jobs through [`crate::slurm::SlurmClusterBridge`]
/// on scale-up and cancels excess worker jobs via `scancel` on scale-down.
#[derive(Debug)]
pub struct SlurmComputeProvisioner {
    bridge: Arc<crate::slurm::SlurmClusterBridge>,
    max_workers: u32,
    worker_cpus: u32,
    worker_memory_mb: u64,
    worker_gpus: u32,
    worker_time_limit_minutes: u32,
    worker_command: Vec<String>,
    leases: Mutex<BTreeMap<String, Vec<ProvisionedWorkerLease>>>,
}

impl SlurmComputeProvisioner {
    /// Construct a Slurm compute provisioner backed by `bridge`.
    #[must_use]
    pub fn new(bridge: Arc<crate::slurm::SlurmClusterBridge>) -> Self {
        Self::with_max_workers(bridge, MAX_POOL_WORKERS)
    }

    /// Construct a Slurm compute provisioner with an explicit worker ceiling.
    #[must_use]
    pub fn with_max_workers(
        bridge: Arc<crate::slurm::SlurmClusterBridge>,
        max_workers: u32,
    ) -> Self {
        Self {
            bridge,
            max_workers: max_workers.clamp(1, MAX_POOL_WORKERS),
            worker_cpus: DEFAULT_SLURM_WORKER_CPUS,
            worker_memory_mb: DEFAULT_SLURM_WORKER_MEMORY_MB,
            worker_gpus: 0,
            worker_time_limit_minutes: DEFAULT_SLURM_WORKER_TIME_MINUTES,
            worker_command: vec!["kiln-worker".to_owned(), "--ephemeral".to_owned()],
            leases: Mutex::new(BTreeMap::new()),
        }
    }

    /// Inspect currently tracked Slurm worker leases for `pool_id`.
    ///
    /// # Errors
    /// Returns a diagnostic if `pool_id` is invalid or the internal lock is poisoned.
    pub fn active_workers(&self, pool_id: &str) -> Result<Vec<ProvisionedWorkerLease>, String> {
        validate_pool_id(pool_id)?;
        let guard = self
            .leases
            .lock()
            .map_err(|_| "autoscaler_lock: slurm provisioner lock poisoned".to_owned())?;
        Ok(guard.get(pool_id).cloned().unwrap_or_default())
    }
}

impl ComputeProvisioner for SlurmComputeProvisioner {
    fn kind(&self) -> ComputeProviderKind {
        ComputeProviderKind::Slurm
    }

    fn scale_up(
        &self,
        pool_id: &str,
        delta: u32,
        now_ms: u64,
    ) -> Result<ProvisionedWorkers, String> {
        validate_pool_id(pool_id)?;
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
        let current_count = u32::try_from(pool_leases.len()).unwrap_or(u32::MAX);
        let next_count = current_count
            .checked_add(delta)
            .ok_or_else(|| "autoscaler_capacity: worker count overflow".to_owned())?;
        let hard_cap = self.max_workers.min(MAX_POOL_WORKERS);
        if next_count > hard_cap {
            return Err(format!(
                "autoscaler_capacity: pool '{pool_id}' cannot scale up by {delta} from {current_count} beyond limit {hard_cap}"
            ));
        }

        let cpus = self.worker_cpus.clamp(1, cfg.max_cpus);
        let memory_mb = self
            .worker_memory_mb
            .clamp(crate::config::MIN_SLURM_MEMORY_MB, cfg.max_memory_mb);
        let gpus = self.worker_gpus.min(cfg.max_gpus);
        let time_limit_minutes = self
            .worker_time_limit_minutes
            .clamp(1, cfg.max_time_limit_minutes);

        let mut worker_ids = Vec::with_capacity(usize::try_from(delta).unwrap_or(0));
        for index in 0..delta {
            let mut command = self.worker_command.clone();
            command.push("--pool".to_owned());
            command.push(pool_id.to_owned());
            let label = format!("kiln-{pool_id}-{index}");
            let trimmed_label: String = label
                .chars()
                .take(crate::slurm::MAX_SLURM_JOB_LABEL_BYTES)
                .collect();
            let req = kiln_fleet_core::wire_types::SlurmSubmitRequest {
                partition: cfg.default_partition.clone(),
                cpus,
                memory_mb,
                gpus,
                time_limit_minutes,
                command,
                work_id: None,
                tenant: None,
                job_label: Some(trimmed_label),
                expected_rv: None,
                depends_on_job_ids: Vec::new(),
                working_dir: None,
                repository: None,
                change_id: None,
            };
            let submitted = self
                .bridge
                .submit_job(&req, "autoscaler", now_ms)
                .map_err(|err| format!("{}: {}", err.code(), err.message()))?;
            let worker_id = submitted.correlation_id;
            pool_leases.push(ProvisionedWorkerLease {
                schema: WORKER_LEASE_SCHEMA.to_owned(),
                pool_id: pool_id.to_owned(),
                worker_id: worker_id.clone(),
                provider: ComputeProviderKind::Slurm,
                created_ms: now_ms,
            });
            worker_ids.push(worker_id);
        }

        Ok(ProvisionedWorkers {
            pool_id: pool_id.to_owned(),
            provider: ComputeProviderKind::Slurm,
            worker_ids,
            provisioned_ms: now_ms,
        })
    }

    fn scale_down(&self, pool_id: &str, delta: u32, _now_ms: u64) -> Result<Vec<String>, String> {
        validate_pool_id(pool_id)?;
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
        let requested = usize::try_from(delta).unwrap_or(usize::MAX);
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

/// Exhaustively select the compute provisioner for `provider` without wildcard panics.
///
/// # Errors
/// Returns a diagnostic if a configured provisioner cannot be initialized.
pub fn provisioner_for_provider(
    provider: ComputeProviderKind,
    autoscale_state_dir: Option<&Path>,
    slurm_provisioner: Option<Arc<SlurmComputeProvisioner>>,
) -> Result<Arc<dyn ComputeProvisioner>, String> {
    match provider {
        ComputeProviderKind::MicroVmPool => match autoscale_state_dir {
            Some(dir) => Ok(Arc::new(LocalMicroVmProvisioner::new(dir.to_path_buf())?)),
            None => Ok(Arc::new(FailClosedProvisioner::new(
                ComputeProviderKind::MicroVmPool,
                "autoscale_state_dir is not configured",
            ))),
        },
        ComputeProviderKind::Slurm => match slurm_provisioner {
            Some(prov) if prov.bridge.is_enabled() => Ok(prov),
            _ => Ok(Arc::new(FailClosedProvisioner::new(
                ComputeProviderKind::Slurm,
                "slurm cluster integration is not configured or disabled",
            ))),
        },
        ComputeProviderKind::CloudApi => Ok(Arc::new(FailClosedProvisioner::new(
            ComputeProviderKind::CloudApi,
            "cloud_api compute provisioner is not configured",
        ))),
        ComputeProviderKind::BareMetalWake => Ok(Arc::new(FailClosedProvisioner::new(
            ComputeProviderKind::BareMetalWake,
            "bare_metal_wake compute provisioner is not configured",
        ))),
        ComputeProviderKind::DryRun => Ok(Arc::new(FailClosedProvisioner::default())),
    }
}

/// Pure-to-shell compute autoscaling coordinator.
///
/// Calls pure `kiln_fleet_core::autoscaler::plan_compute_scale` first and ONLY
/// invokes `provisioner.scale_up` or `provisioner.scale_down` when the pure
/// planner emits `AutoscaleDecision::ScaleUp` or `AutoscaleDecision::ScaleDown`.
pub fn apply_compute_scale(
    spec: &AutoscalePoolSpec,
    obs: &AutoscaleObservation,
    provisioner: &dyn ComputeProvisioner,
) -> Result<AutoscaleApplyReport, String> {
    let decision =
        plan_compute_scale(spec, obs).map_err(|diag| format!("{}: {}", diag.code, diag.message))?;

    match &decision {
        AutoscaleDecision::ScaleUp { pool_id, delta, .. } => {
            if provisioner.kind() != spec.provider
                && provisioner.kind() != ComputeProviderKind::DryRun
            {
                return Err(format!(
                    "compute_provisioner_mismatch: pool '{}' expects {:?}, but configured provisioner is {:?}",
                    spec.pool_id,
                    spec.provider,
                    provisioner.kind()
                ));
            }
            let provisioned = provisioner.scale_up(pool_id, *delta, obs.now_ms)?;
            Ok(AutoscaleApplyReport {
                pool_id: pool_id.clone(),
                provider: provisioner.kind(),
                decision,
                applied: true,
                provisioned: provisioned.worker_ids,
                retired: Vec::new(),
                applied_ms: obs.now_ms,
            })
        }
        AutoscaleDecision::ScaleDown { pool_id, delta, .. } => {
            if provisioner.kind() != spec.provider
                && provisioner.kind() != ComputeProviderKind::DryRun
            {
                return Err(format!(
                    "compute_provisioner_mismatch: pool '{}' expects {:?}, but configured provisioner is {:?}",
                    spec.pool_id,
                    spec.provider,
                    provisioner.kind()
                ));
            }
            let retired = provisioner.scale_down(pool_id, *delta, obs.now_ms)?;
            Ok(AutoscaleApplyReport {
                pool_id: pool_id.clone(),
                provider: provisioner.kind(),
                decision,
                applied: true,
                provisioned: Vec::new(),
                retired,
                applied_ms: obs.now_ms,
            })
        }
        AutoscaleDecision::Hold { pool_id, .. }
        | AutoscaleDecision::CooldownActive { pool_id, .. }
        | AutoscaleDecision::BudgetCapped { pool_id, .. } => Ok(AutoscaleApplyReport {
            pool_id: pool_id.clone(),
            provider: provisioner.kind(),
            decision,
            applied: false,
            provisioned: Vec::new(),
            retired: Vec::new(),
            applied_ms: obs.now_ms,
        }),
    }
}

fn validate_root_dir(root_dir: &Path) -> Result<(), String> {
    if root_dir.as_os_str().is_empty() {
        return Err("autoscaler_path: root_dir must not be empty".into());
    }
    let text = root_dir
        .to_str()
        .ok_or_else(|| "autoscaler_path: root_dir must be valid UTF-8".to_owned())?;
    if text.chars().any(char::is_control) {
        return Err("autoscaler_path: root_dir must not contain control characters".into());
    }
    for component in root_dir.components() {
        if matches!(component, Component::ParentDir) {
            return Err("autoscaler_path: root_dir must not contain '..' traversal".into());
        }
    }
    Ok(())
}

fn validate_pool_id(pool_id: &str) -> Result<(), String> {
    if pool_id.is_empty() || pool_id.len() > MAX_POOL_ID_BYTES {
        return Err(format!(
            "autoscaler_pool_id: pool_id must be 1..={MAX_POOL_ID_BYTES} bytes"
        ));
    }
    if !pool_id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(format!(
            "autoscaler_pool_id: pool_id '{pool_id}' contains forbidden characters"
        ));
    }
    Ok(())
}

struct LeaseStageNames {
    pid: u32,
    seq: u64,
    attempt: usize,
}

static LEASE_STAGE_SEQ: AtomicU64 = AtomicU64::new(0);

impl LeaseStageNames {
    fn new(pid: u32) -> Self {
        Self {
            pid,
            seq: LEASE_STAGE_SEQ.fetch_add(1, Ordering::Relaxed),
            attempt: 0,
        }
    }
}

impl StageNameSource for LeaseStageNames {
    fn next_stage_leaf(&mut self) -> String {
        let index = self.attempt;
        self.attempt = self.attempt.saturating_add(1);
        format!(".kiln-worker-lease.stage.{}.{}.{index}", self.pid, self.seq)
    }
}

fn publish_worker_lease_bytes(path: &Path, encoded: &[u8]) -> Result<(), String> {
    let destination_leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "worker lease path {} has no valid UTF-8 file name",
                path.display()
            )
        })?
        .to_owned();
    let maximum_payload_bytes = usize::try_from(MAX_WORKER_LEASE_BYTES).unwrap_or(usize::MAX);
    if encoded.len() > maximum_payload_bytes {
        return Err(format!(
            "cannot persist worker lease: payload {} bytes exceeds {MAX_WORKER_LEASE_BYTES} bytes",
            encoded.len()
        ));
    }

    let request = PublicationRequest {
        destination_leaf,
        payload_bytes: encoded.len(),
        maximum_payload_bytes,
        collision_attempt_limit: WORKER_LEASE_STAGE_ATTEMPTS,
        final_mode: WORKER_LEASE_FILE_MODE,
        replacement: ReplacementMode::Replace,
        durability: DurabilityMode::DurabilityRequired,
    };

    let parent_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut names = LeaseStageNames::new(std::process::id());
    let classification = publish_with_parent(parent_path, &mut names, &request, encoded)?;
    match classification.disposition {
        PublicationDisposition::CommittedAndParentSynchronized
        | PublicationDisposition::CommittedVisibilityOnly => Ok(()),
        PublicationDisposition::CommittedDurabilityUnknown => {
            Err("cannot persist worker lease: published rename but parent sync failed".to_owned())
        }
        PublicationDisposition::NotCommitted { failure, cleanup } => Err(format!(
            "cannot persist worker lease: {failure:?} (cleanup: {cleanup:?})"
        )),
        PublicationDisposition::DestinationExists { cleanup } => Err(format!(
            "cannot persist worker lease: destination exists (cleanup: {cleanup:?})"
        )),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_with_parent(
    parent_path: &Path,
    names: &mut LeaseStageNames,
    request: &PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    let parent_file = fs::File::open(parent_path).map_err(|error| {
        format!(
            "cannot open worker pool directory {}: {error}",
            parent_path.display()
        )
    })?;
    let mut directory = LinuxDirectory::from_open_directory(parent_file).map_err(|error| {
        format!(
            "cannot prepare durable publication directory {}: {error}",
            parent_path.display()
        )
    })?;
    publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("cannot persist worker lease: {error:?}"))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn publish_with_parent(
    parent_path: &Path,
    names: &mut LeaseStageNames,
    request: &PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    use durable_file_publication::shell::{
        MechanicalIoFailure, PublicationIo, RenameDisposition, StageCreateDisposition,
    };
    use std::io::Write as _;

    struct PortableDirectory {
        parent: PathBuf,
        stage: Option<fs::File>,
    }

    impl PublicationIo for PortableDirectory {
        fn supports_no_replace(&self) -> bool {
            false
        }
        fn supports_parent_sync(&self) -> bool {
            true
        }
        fn create_stage(
            &mut self,
            leaf: &str,
            _private_mode: u32,
        ) -> Result<StageCreateDisposition, MechanicalIoFailure> {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.parent.join(leaf))
            {
                Ok(file) => {
                    self.stage = Some(file);
                    Ok(StageCreateDisposition::Created)
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    Ok(StageCreateDisposition::AlreadyExists)
                }
                Err(_) => Err(MechanicalIoFailure),
            }
        }
        fn write_all(&mut self, bytes: &[u8]) -> Result<(), MechanicalIoFailure> {
            self.stage
                .as_mut()
                .ok_or(MechanicalIoFailure)?
                .write_all(bytes)
                .map_err(|_| MechanicalIoFailure)
        }
        fn apply_permissions(&mut self, _mode: u32) -> Result<(), MechanicalIoFailure> {
            Ok(())
        }
        fn sync_payload(&mut self) -> Result<(), MechanicalIoFailure> {
            self.stage
                .as_ref()
                .ok_or(MechanicalIoFailure)?
                .sync_all()
                .map_err(|_| MechanicalIoFailure)
        }
        fn rename_stage(
            &mut self,
            stage_leaf: &str,
            destination_leaf: &str,
            replacement: ReplacementMode,
        ) -> Result<RenameDisposition, MechanicalIoFailure> {
            if replacement == ReplacementMode::NoReplace {
                return Err(MechanicalIoFailure);
            }
            self.stage = None;
            fs::rename(
                self.parent.join(stage_leaf),
                self.parent.join(destination_leaf),
            )
            .map(|()| RenameDisposition::Committed)
            .map_err(|_| MechanicalIoFailure)
        }
        fn sync_parent(&mut self) -> Result<(), MechanicalIoFailure> {
            Ok(())
        }
        fn cleanup_stage(&mut self, stage_leaf: &str) -> Result<(), MechanicalIoFailure> {
            self.stage = None;
            fs::remove_file(self.parent.join(stage_leaf)).map_err(|_| MechanicalIoFailure)
        }
    }

    let mut directory = PortableDirectory {
        parent: parent_path.to_path_buf(),
        stage: None,
    };
    publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("cannot persist worker lease: {error:?}"))
}

#[cfg(feature = "hcloud-provisioner")]
mod hcloud_provisioner {
    use std::collections::HashMap;
    use std::fmt;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use hcloud::apis::configuration::Configuration as HcloudClientConfig;
    use hcloud::apis::servers_api::{
        CreateServerParams, DeleteServerParams, ListServersParams, create_server, delete_server,
        list_servers,
    };
    use hcloud::models::CreateServerRequest;
    use kiln_fleet_core::autoscaler::{
        ComputeProviderKind, MAX_HOURLY_BUDGET_CENTS, MAX_POOL_WORKERS,
    };
    use zeroize::Zeroizing;

    use super::{ComputeProvisioner, ProvisionedWorkers, validate_pool_id};

    const MAX_HCLOUD_SERVER_TYPE_BYTES: usize = 64;
    const MAX_HCLOUD_IMAGE_BYTES: usize = 128;
    const MAX_HCLOUD_LOCATION_BYTES: usize = 64;
    const MAX_HCLOUD_NAME_PREFIX_BYTES: usize = 32;
    const MAX_HCLOUD_SSH_KEYS: usize = 16;
    const MAX_HCLOUD_SSH_KEY_BYTES: usize = 128;
    const DEFAULT_HCLOUD_NAME_PREFIX: &str = "kiln-worker";

    /// Validated configuration for the opt-in [`HetznerCloudProvisioner`] (`hcloud` `rustls-tls`).
    #[derive(Clone, PartialEq, Eq)]
    pub struct HetznerCloudConfig {
        pub api_token: Zeroizing<String>,
        pub server_type: String,
        pub image: String,
        pub location: Option<String>,
        pub name_prefix: String,
        pub ssh_keys: Vec<String>,
        pub base_url: Option<String>,
        pub max_workers: u32,
        pub unit_cost_cents_per_hour: u64,
        pub max_hourly_budget_cents: u64,
    }

    impl fmt::Debug for HetznerCloudConfig {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter
                .debug_struct("HetznerCloudConfig")
                .field("api_token", &"<redacted>")
                .field("server_type", &self.server_type)
                .field("image", &self.image)
                .field("location", &self.location)
                .field("name_prefix", &self.name_prefix)
                .field("ssh_keys_len", &self.ssh_keys.len())
                .field("base_url", &self.base_url)
                .field("max_workers", &self.max_workers)
                .field("unit_cost_cents_per_hour", &self.unit_cost_cents_per_hour)
                .field("max_hourly_budget_cents", &self.max_hourly_budget_cents)
                .finish()
        }
    }

    impl Default for HetznerCloudConfig {
        fn default() -> Self {
            Self {
                api_token: Zeroizing::new(String::new()),
                server_type: String::new(),
                image: String::new(),
                location: None,
                name_prefix: DEFAULT_HCLOUD_NAME_PREFIX.to_owned(),
                ssh_keys: Vec::new(),
                base_url: None,
                max_workers: MAX_POOL_WORKERS,
                unit_cost_cents_per_hour: 1,
                max_hourly_budget_cents: MAX_HOURLY_BUDGET_CENTS,
            }
        }
    }

    fn valid_dns_label_token(value: &str, max_bytes: usize) -> bool {
        !value.is_empty()
            && value.len() <= max_bytes
            && value
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && value
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            && value
                .bytes()
                .last()
                .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    }

    fn valid_image_token(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= MAX_HCLOUD_IMAGE_BYTES
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }

    fn validate_hcloud_config(config: &HetznerCloudConfig) -> Result<(), String> {
        let token = config.api_token.trim();
        if token.is_empty() || token.chars().any(char::is_control) {
            return Err(
                "hcloud_config: api_token must be non-empty and free of control characters".into(),
            );
        }
        if !valid_dns_label_token(&config.server_type, MAX_HCLOUD_SERVER_TYPE_BYTES) {
            return Err(format!(
                "hcloud_config: invalid server_type '{}' (expected lowercase ASCII alphanumeric/hyphen RFC-1123 token)",
                config.server_type
            ));
        }
        if !valid_image_token(&config.image) {
            return Err(format!("hcloud_config: invalid image '{}'", config.image));
        }
        if let Some(location) = &config.location
            && !valid_dns_label_token(location, MAX_HCLOUD_LOCATION_BYTES)
        {
            return Err(format!("hcloud_config: invalid location '{location}'"));
        }
        if !valid_dns_label_token(&config.name_prefix, MAX_HCLOUD_NAME_PREFIX_BYTES) {
            return Err(format!(
                "hcloud_config: invalid name_prefix '{}'",
                config.name_prefix
            ));
        }
        if config.ssh_keys.len() > MAX_HCLOUD_SSH_KEYS {
            return Err(format!(
                "hcloud_config: ssh_keys count exceeds limit {MAX_HCLOUD_SSH_KEYS}"
            ));
        }
        for key in &config.ssh_keys {
            if key.is_empty()
                || key.len() > MAX_HCLOUD_SSH_KEY_BYTES
                || key.chars().any(|c| c.is_control() || c.is_whitespace())
            {
                return Err(format!("hcloud_config: invalid ssh_key entry '{key}'"));
            }
        }
        if let Some(url) = &config.base_url {
            let trimmed = url.trim();
            if (!trimmed.starts_with("https://") && !trimmed.starts_with("http://"))
                || trimmed.chars().any(char::is_control)
            {
                return Err(format!("hcloud_config: invalid base_url '{url}'"));
            }
        }
        if config.max_workers == 0 || config.max_workers > MAX_POOL_WORKERS {
            return Err(format!(
                "hcloud_config: max_workers must lie within 1..={MAX_POOL_WORKERS}"
            ));
        }
        if config.unit_cost_cents_per_hour == 0 {
            return Err("hcloud_config: unit_cost_cents_per_hour must be >= 1".into());
        }
        if config.max_hourly_budget_cents == 0
            || config.max_hourly_budget_cents > MAX_HOURLY_BUDGET_CENTS
        {
            return Err(format!(
                "hcloud_config: max_hourly_budget_cents must lie within 1..={MAX_HOURLY_BUDGET_CENTS}"
            ));
        }
        Ok(())
    }

    fn block_on_hcloud<F, T>(fut: F) -> Result<T, String>
    where
        F: std::future::Future<Output = T> + Send,
        T: Send,
    {
        if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        let rt = tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .map_err(|e| {
                                format!("hcloud_runtime: cannot build tokio runtime: {e}")
                            })?;
                        Ok(rt.block_on(fut))
                    })
                    .join()
                    .map_err(|_| "hcloud_runtime: worker thread aborted".to_owned())?
            })
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| format!("hcloud_runtime: cannot build tokio runtime: {e}"))?;
            Ok(rt.block_on(fut))
        }
    }

    /// Opt-in Hetzner Cloud [`ComputeProvisioner`] backed by `hcloud` (`rustls-tls`).
    ///
    /// Invoked only after pure `plan_compute_scale` emits `ScaleUp` or `ScaleDown`,
    /// failing closed on missing token/config, capacity overflow, or hourly budget
    /// violations before issuing cloud API calls.
    pub struct HetznerCloudProvisioner {
        config: HetznerCloudConfig,
        client_config: HcloudClientConfig,
        lock: Mutex<()>,
        next_seq: AtomicU64,
    }

    impl fmt::Debug for HetznerCloudProvisioner {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter
                .debug_struct("HetznerCloudProvisioner")
                .field("config", &self.config)
                .field("client_config", &"<redacted>")
                .finish()
        }
    }

    impl HetznerCloudProvisioner {
        /// Construct a validated [`HetznerCloudProvisioner`] failing closed on
        /// missing API token, invalid server type/image/location, or invalid bounds.
        ///
        /// # Errors
        /// Returns a diagnostic string when `config` fails validation.
        pub fn new(config: HetznerCloudConfig) -> Result<Self, String> {
            validate_hcloud_config(&config)?;
            let mut client_config = HcloudClientConfig {
                bearer_access_token: Some(config.api_token.trim().to_owned()),
                ..Default::default()
            };
            if let Some(base_url) = &config.base_url {
                let normalized = base_url.trim().trim_end_matches('/').to_owned();
                client_config
                    .base_path_mapping
                    .insert("https://api.hetzner.cloud/v1".to_owned(), normalized);
            }
            Ok(Self {
                config,
                client_config,
                lock: Mutex::new(()),
                next_seq: AtomicU64::new(1),
            })
        }

        /// Return the validated provisioner configuration (API token redacted in `Debug`).
        #[must_use]
        pub const fn config(&self) -> &HetznerCloudConfig {
            &self.config
        }

        /// Verify that adding `delta` workers on top of `current_workers` satisfies
        /// both `max_workers` and `max_hourly_budget_cents` before issuing API calls.
        ///
        /// # Errors
        /// Returns a diagnostic string when capacity or hourly budget would be exceeded.
        pub fn validate_scale_up_budget(
            &self,
            current_workers: u32,
            delta: u32,
        ) -> Result<u64, String> {
            if delta == 0 {
                return Err("autoscaler_scale_up: delta must be at least 1".into());
            }
            let next_workers = current_workers
                .checked_add(delta)
                .ok_or_else(|| "hcloud_capacity: worker count overflow".to_owned())?;
            let hard_cap = self.config.max_workers.min(MAX_POOL_WORKERS);
            if next_workers > hard_cap {
                return Err(format!(
                    "hcloud_capacity: scaling by {delta} from {current_workers} exceeds max_workers ({hard_cap})"
                ));
            }
            let projected_hourly_cents = u64::from(next_workers)
                .checked_mul(self.config.unit_cost_cents_per_hour)
                .ok_or_else(|| "hcloud_budget: hourly cost calculation overflow".to_owned())?;
            if projected_hourly_cents > self.config.max_hourly_budget_cents {
                return Err(format!(
                    "hcloud_budget_exceeded: projected hourly cost {projected_hourly_cents} cents exceeds max_hourly_budget_cents ({})",
                    self.config.max_hourly_budget_cents
                ));
            }
            Ok(projected_hourly_cents)
        }

        fn build_server_name(&self, pool_id: &str, now_ms: u64) -> String {
            let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
            let sanitized_pool: String = pool_id
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .take(16)
                .collect();
            let trimmed_pool = sanitized_pool.trim_matches('-');
            let pool_part = if trimmed_pool.is_empty() {
                "pool"
            } else {
                trimmed_pool
            };
            format!("{}-{pool_part}-{now_ms}-{seq}", self.config.name_prefix)
        }
    }

    impl ComputeProvisioner for HetznerCloudProvisioner {
        fn kind(&self) -> ComputeProviderKind {
            ComputeProviderKind::CloudApi
        }

        fn scale_up(
            &self,
            pool_id: &str,
            delta: u32,
            now_ms: u64,
        ) -> Result<ProvisionedWorkers, String> {
            validate_pool_id(pool_id)?;
            validate_hcloud_config(&self.config)?;
            let _ = self.validate_scale_up_budget(0, delta)?;
            let _guard = self
                .lock
                .lock()
                .map_err(|_| "hcloud_lock: provisioner lock poisoned".to_owned())?;

            let label_selector = format!("kiln_pool={pool_id},kiln_managed=true");
            let client = self.client_config.clone();
            let existing = block_on_hcloud(async move {
                list_servers(
                    &client,
                    ListServersParams {
                        label_selector: Some(label_selector),
                        ..Default::default()
                    },
                )
                .await
            })?
            .map_err(|e| format!("hcloud_api_error: list_servers failed: {e}"))?;

            let existing_count = u32::try_from(existing.servers.len()).unwrap_or(u32::MAX);
            let _ = self.validate_scale_up_budget(existing_count, delta)?;

            let mut provisioned_ids = Vec::with_capacity(usize::try_from(delta).unwrap_or(0));
            for _ in 0..delta {
                let server_name = self.build_server_name(pool_id, now_ms);
                let mut labels = HashMap::new();
                labels.insert("kiln_pool".to_owned(), pool_id.to_owned());
                labels.insert("kiln_managed".to_owned(), "true".to_owned());

                let mut req = CreateServerRequest::new(
                    self.config.image.clone(),
                    server_name,
                    self.config.server_type.clone(),
                );
                req.location = self.config.location.clone();
                req.labels = Some(labels);
                if !self.config.ssh_keys.is_empty() {
                    req.ssh_keys = Some(self.config.ssh_keys.clone());
                }

                let client = self.client_config.clone();
                let created = block_on_hcloud(async move {
                    create_server(
                        &client,
                        CreateServerParams {
                            create_server_request: req,
                        },
                    )
                    .await
                })?
                .map_err(|e| format!("hcloud_api_error: create_server failed: {e}"))?;

                provisioned_ids.push(created.server.name);
            }

            Ok(ProvisionedWorkers {
                pool_id: pool_id.to_owned(),
                provider: ComputeProviderKind::CloudApi,
                worker_ids: provisioned_ids,
                provisioned_ms: now_ms,
            })
        }

        fn scale_down(
            &self,
            pool_id: &str,
            delta: u32,
            _now_ms: u64,
        ) -> Result<Vec<String>, String> {
            validate_pool_id(pool_id)?;
            validate_hcloud_config(&self.config)?;
            if delta == 0 {
                return Err("autoscaler_scale_down: delta must be at least 1".into());
            }
            let _guard = self
                .lock
                .lock()
                .map_err(|_| "hcloud_lock: provisioner lock poisoned".to_owned())?;

            let label_selector = format!("kiln_pool={pool_id},kiln_managed=true");
            let client = self.client_config.clone();
            let mut servers = block_on_hcloud(async move {
                list_servers(
                    &client,
                    ListServersParams {
                        label_selector: Some(label_selector),
                        ..Default::default()
                    },
                )
                .await
            })?
            .map_err(|e| format!("hcloud_api_error: list_servers failed: {e}"))?
            .servers;

            let requested = usize::try_from(delta).unwrap_or(usize::MAX);
            if requested > servers.len() {
                return Err(format!(
                    "autoscaler_scale_down: requested retirement of {delta} hcloud servers in pool '{pool_id}', but only {} exist",
                    servers.len()
                ));
            }

            servers.sort_by_key(|server| std::cmp::Reverse(server.id));
            let mut retired = Vec::with_capacity(requested);
            for server in servers.into_iter().take(requested) {
                let server_id = server.id;
                let server_name = server.name;
                let client = self.client_config.clone();
                let _ = block_on_hcloud(async move {
                    delete_server(&client, DeleteServerParams { id: server_id }).await
                })?
                .map_err(|e| format!("hcloud_api_error: delete_server({server_id}) failed: {e}"))?;
                retired.push(server_name);
            }
            Ok(retired)
        }
    }
}

#[cfg(feature = "hcloud-provisioner")]
pub use hcloud_provisioner::{HetznerCloudConfig, HetznerCloudProvisioner};

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_spec() -> AutoscalePoolSpec {
        AutoscalePoolSpec {
            pool_id: "nix-builders".into(),
            provider: ComputeProviderKind::MicroVmPool,
            min_workers: 1,
            max_workers: 8,
            target_queue_per_worker: 2,
            scale_up_cooldown_ms: 30_000,
            scale_down_cooldown_ms: 60_000,
            max_scale_step: 4,
            unit_cost_cents_per_hour: 100,
            max_hourly_budget_cents: 1_000,
        }
    }

    #[test]
    fn fail_closed_provisioner_refuses_mutations_and_permits_hold() -> Result<(), String> {
        let spec = sample_spec();
        let provisioner = FailClosedProvisioner::default();

        // Scale-up attempt fails closed with a clear operator diagnostic.
        let scale_up_obs = AutoscaleObservation {
            queue_depth: 6,
            active_workers: 1,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 500,
            now_ms: 100_000,
            last_scale_ms: None,
        };
        let err = apply_compute_scale(&spec, &scale_up_obs, &provisioner)
            .err()
            .ok_or_else(|| "expected fail-closed refusal on scale-up".to_owned())?;
        assert!(err.contains("compute_provisioner_unavailable"), "{err}");

        // Scale-down attempt also fails closed.
        let scale_down_obs = AutoscaleObservation {
            queue_depth: 0,
            active_workers: 0,
            idle_workers: 3,
            draining_workers: 0,
            pressure_permille: 50,
            now_ms: 200_000,
            last_scale_ms: None,
        };
        let down_err = apply_compute_scale(&spec, &scale_down_obs, &provisioner)
            .err()
            .ok_or_else(|| "expected fail-closed refusal on scale-down".to_owned())?;
        assert!(
            down_err.contains("compute_provisioner_unavailable"),
            "{down_err}"
        );

        // Hold does not invoke the provisioner and returns applied = false.
        let hold_obs = AutoscaleObservation {
            queue_depth: 2,
            active_workers: 1,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 200,
            now_ms: 300_000,
            last_scale_ms: None,
        };
        let report = apply_compute_scale(&spec, &hold_obs, &provisioner)?;
        assert!(!report.applied);
        assert!(matches!(report.decision, AutoscaleDecision::Hold { .. }));
        assert!(report.provisioned.is_empty());
        assert!(report.retired.is_empty());
        Ok(())
    }

    #[test]
    fn local_microvm_provisioner_persists_scale_up_and_scale_down_atomically() -> Result<(), String>
    {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let provisioner = LocalMicroVmProvisioner::new(dir.path().to_path_buf())?;
        let spec = sample_spec();

        // Scale up from 0 -> 3 workers (queue_depth = 6, target = 2).
        let up_obs = AutoscaleObservation {
            queue_depth: 6,
            active_workers: 0,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 400,
            now_ms: 50_000,
            last_scale_ms: None,
        };
        let up_report = apply_compute_scale(&spec, &up_obs, &provisioner)?;
        assert!(up_report.applied);
        assert_eq!(up_report.provisioned.len(), 3);
        assert!(up_report.retired.is_empty());
        assert!(matches!(
            up_report.decision,
            AutoscaleDecision::ScaleUp {
                delta: 3,
                target_workers: 3,
                ..
            }
        ));

        // Verify leases are persisted cleanly on disk across inspection.
        let active = provisioner.active_workers(&spec.pool_id)?;
        assert_eq!(active.len(), 3);
        for lease in &active {
            assert_eq!(lease.schema, WORKER_LEASE_SCHEMA);
            assert_eq!(lease.pool_id, spec.pool_id);
            assert_eq!(lease.provider, ComputeProviderKind::MicroVmPool);
            assert_eq!(lease.created_ms, 50_000);
            let expected_file = dir
                .path()
                .join(&spec.pool_id)
                .join(format!("worker-{}.json", lease.worker_id));
            assert!(expected_file.is_file());
        }

        // Scale down 2 idle workers (leaving min_workers = 1) after cooldown elapses.
        let down_obs = AutoscaleObservation {
            queue_depth: 0,
            active_workers: 1,
            idle_workers: 2,
            draining_workers: 0,
            pressure_permille: 100,
            now_ms: 150_000,
            last_scale_ms: Some(50_000),
        };
        let down_report = apply_compute_scale(&spec, &down_obs, &provisioner)?;
        assert!(down_report.applied);
        assert!(down_report.provisioned.is_empty());
        assert_eq!(down_report.retired.len(), 2);
        assert!(matches!(
            down_report.decision,
            AutoscaleDecision::ScaleDown {
                delta: 2,
                target_workers: 1,
                ..
            }
        ));

        let remaining = provisioner.active_workers(&spec.pool_id)?;
        assert_eq!(remaining.len(), 1);
        Ok(())
    }

    #[test]
    fn apply_compute_scale_honors_budget_cap_and_cooldown_without_mutating_leases()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let provisioner = LocalMicroVmProvisioner::new(dir.path().to_path_buf())?;

        // Budget ceiling: 200 cents/hr at 100 cents/worker => max 2 affordable workers.
        let mut budget_spec = sample_spec();
        budget_spec.max_hourly_budget_cents = 200;

        let budget_obs = AutoscaleObservation {
            queue_depth: 10,
            active_workers: 2,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 900,
            now_ms: 100_000,
            last_scale_ms: None,
        };
        let budget_report = apply_compute_scale(&budget_spec, &budget_obs, &provisioner)?;
        assert!(!budget_report.applied);
        assert!(matches!(
            budget_report.decision,
            AutoscaleDecision::BudgetCapped {
                max_affordable_workers: 2,
                ..
            }
        ));
        assert!(provisioner.active_workers(&budget_spec.pool_id)?.is_empty());

        // Cooldown hold: last_scale_ms = 90_000, scale_up_cooldown_ms = 30_000, now_ms = 100_000.
        let spec = sample_spec();
        let cooldown_obs = AutoscaleObservation {
            queue_depth: 8,
            active_workers: 1,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 600,
            now_ms: 100_000,
            last_scale_ms: Some(90_000),
        };
        let cooldown_report = apply_compute_scale(&spec, &cooldown_obs, &provisioner)?;
        assert!(!cooldown_report.applied);
        assert!(matches!(
            cooldown_report.decision,
            AutoscaleDecision::CooldownActive {
                retry_after_ms: 20_000,
                ..
            }
        ));
        assert!(provisioner.active_workers(&spec.pool_id)?.is_empty());
        Ok(())
    }

    #[test]
    fn local_microvm_provisioner_rejects_overflow_traversal_and_underflow() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let provisioner = LocalMicroVmProvisioner::with_max_workers(dir.path().to_path_buf(), 2)?;

        // Reject exceeding max_workers cap before writing any file.
        let cap_err = provisioner
            .scale_up("pool-a", 3, 1_000)
            .err()
            .ok_or_else(|| "expected capacity overflow refusal".to_owned())?;
        assert!(cap_err.contains("autoscaler_capacity"), "{cap_err}");
        assert!(provisioner.active_workers("pool-a")?.is_empty());

        // Reject path traversal pool_id.
        let trav_err = provisioner
            .scale_up("../escape", 1, 1_000)
            .err()
            .ok_or_else(|| "expected path traversal refusal".to_owned())?;
        assert!(trav_err.contains("autoscaler_pool_id"), "{trav_err}");

        // Reject root_dir with '..'.
        let root_err = LocalMicroVmProvisioner::new(PathBuf::from("/tmp/pool/../escape"))
            .err()
            .ok_or_else(|| "expected root traversal refusal".to_owned())?;
        assert!(root_err.contains("autoscaler_path"), "{root_err}");

        // Reject scale_down exceeding active count.
        let down_err = provisioner
            .scale_down("pool-a", 1, 2_000)
            .err()
            .ok_or_else(|| "expected underflow refusal".to_owned())?;
        assert!(down_err.contains("autoscaler_scale_down"), "{down_err}");
        Ok(())
    }

    #[test]
    fn default_fail_closed_provisioner_gates_cloud_api_specs_and_permits_hold() -> Result<(), String>
    {
        let mut cloud_spec = sample_spec();
        cloud_spec.provider = ComputeProviderKind::CloudApi;
        let provisioner = FailClosedProvisioner::default();
        assert_eq!(provisioner.kind(), ComputeProviderKind::DryRun);

        let scale_up_obs = AutoscaleObservation {
            queue_depth: 8,
            active_workers: 1,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 600,
            now_ms: 100_000,
            last_scale_ms: None,
        };
        let err = apply_compute_scale(&cloud_spec, &scale_up_obs, &provisioner)
            .err()
            .ok_or_else(|| "expected fail-closed CloudApi refusal".to_owned())?;
        assert!(err.contains("compute_provisioner_unavailable"), "{err}");

        let hold_obs = AutoscaleObservation {
            queue_depth: 2,
            active_workers: 1,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 200,
            now_ms: 200_000,
            last_scale_ms: None,
        };
        let hold_report = apply_compute_scale(&cloud_spec, &hold_obs, &provisioner)?;
        assert!(!hold_report.applied);
        assert!(matches!(
            hold_report.decision,
            AutoscaleDecision::Hold { .. }
        ));
        Ok(())
    }

    #[derive(Debug)]
    struct MockSlurmScaleRunner {
        next_job_id: AtomicU64,
        cancelled: Mutex<Vec<String>>,
    }

    impl crate::slurm::SlurmCommandRunner for MockSlurmScaleRunner {
        fn run(
            &self,
            program: &Path,
            args: &[String],
            _current_dir: &Path,
            _stdin: Option<&[u8]>,
        ) -> Result<crate::slurm::SlurmCommandOutput, String> {
            let bin = program
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            match bin {
                "sinfo" | "squeue" => Ok(crate::slurm::SlurmCommandOutput {
                    exit_code: Some(0),
                    stdout: String::new(),
                    stderr: String::new(),
                }),
                "sbatch" => {
                    let id = self.next_job_id.fetch_add(1, Ordering::SeqCst);
                    Ok(crate::slurm::SlurmCommandOutput {
                        exit_code: Some(0),
                        stdout: format!("{id}\n"),
                        stderr: String::new(),
                    })
                }
                "scancel" => {
                    if let Ok(mut guard) = self.cancelled.lock() {
                        guard.extend(args.iter().cloned());
                    }
                    Ok(crate::slurm::SlurmCommandOutput {
                        exit_code: Some(0),
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                }
                other => Err(format!("unexpected binary {other}")),
            }
        }
    }

    #[test]
    fn slurm_compute_provisioner_scales_up_down_and_fails_closed_when_disabled()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        let slurm_spec = AutoscalePoolSpec {
            pool_id: "hpc-gpu".into(),
            provider: ComputeProviderKind::Slurm,
            min_workers: 0,
            max_workers: 6,
            target_queue_per_worker: 2,
            scale_up_cooldown_ms: 30_000,
            scale_down_cooldown_ms: 60_000,
            max_scale_step: 4,
            unit_cost_cents_per_hour: 100,
            max_hourly_budget_cents: 1_000,
        };

        // Unconfigured Slurm bridge fails closed cleanly.
        let unconfigured =
            SlurmComputeProvisioner::new(Arc::new(crate::slurm::SlurmClusterBridge::new(None)));
        let up_obs = AutoscaleObservation {
            queue_depth: 4,
            active_workers: 0,
            idle_workers: 0,
            draining_workers: 0,
            pressure_permille: 500,
            now_ms: 50_000,
            last_scale_ms: None,
        };
        let err = apply_compute_scale(&slurm_spec, &up_obs, &unconfigured)
            .err()
            .ok_or_else(|| "expected fail-closed unconfigured Slurm refusal".to_owned())?;
        assert!(err.contains("compute_provisioner_unavailable"), "{err}");

        // Enabled Slurm bridge submits worker jobs on scale-up and cancels via scancel on scale-down.
        let runner = Arc::new(MockSlurmScaleRunner {
            next_job_id: AtomicU64::new(500),
            cancelled: Mutex::new(Vec::new()),
        });
        let cfg = crate::config::SlurmFleetConfig {
            enabled: true,
            cluster: "onix-hpc".to_owned(),
            default_partition: "gpu-a100".to_owned(),
            allowed_partitions: vec!["gpu-a100".to_owned()],
            account: None,
            qos: None,
            sbatch: PathBuf::from("/usr/bin/sbatch"),
            squeue: PathBuf::from("/usr/bin/squeue"),
            scancel: PathBuf::from("/usr/bin/scancel"),
            sacct: PathBuf::from("/usr/bin/sacct"),
            sinfo: PathBuf::from("/usr/bin/sinfo"),
            work_dir: dir.path().to_path_buf(),
            max_cpus: 32,
            max_memory_mb: 65_536,
            max_gpus: 4,
            max_time_limit_minutes: 1_440,
            max_in_flight: 16,
            gres_gpu_prefix: None,
        };
        let bridge = Arc::new(crate::slurm::SlurmClusterBridge::with_runner(
            Some(cfg),
            Arc::clone(&runner) as Arc<dyn crate::slurm::SlurmCommandRunner>,
        ));
        let slurm_prov = Arc::new(SlurmComputeProvisioner::new(bridge));
        let selected = provisioner_for_provider(
            ComputeProviderKind::Slurm,
            None,
            Some(Arc::clone(&slurm_prov)),
        )?;
        assert_eq!(selected.kind(), ComputeProviderKind::Slurm);

        let up_report = apply_compute_scale(&slurm_spec, &up_obs, selected.as_ref())?;
        assert!(up_report.applied);
        assert_eq!(up_report.provider, ComputeProviderKind::Slurm);
        assert_eq!(up_report.provisioned.len(), 2);
        let active = slurm_prov.active_workers("hpc-gpu")?;
        assert_eq!(active.len(), 2);
        assert!(
            active
                .iter()
                .all(|l| l.provider == ComputeProviderKind::Slurm)
        );

        let down_obs = AutoscaleObservation {
            queue_depth: 0,
            active_workers: 1,
            idle_workers: 1,
            draining_workers: 0,
            pressure_permille: 100,
            now_ms: 150_000,
            last_scale_ms: Some(50_000),
        };
        let down_report = apply_compute_scale(&slurm_spec, &down_obs, selected.as_ref())?;
        assert!(down_report.applied);
        assert_eq!(down_report.retired.len(), 1);
        assert_eq!(slurm_prov.active_workers("hpc-gpu")?.len(), 1);
        let cancelled = runner
            .cancelled
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert_eq!(cancelled, vec!["501".to_owned()]);
        Ok(())
    }

    #[cfg(feature = "hcloud-provisioner")]
    mod hcloud_tests {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex as StdMutex};

        use super::*;

        fn valid_hcloud_config(base_url: Option<String>) -> HetznerCloudConfig {
            HetznerCloudConfig {
                api_token: zeroize::Zeroizing::new("hcloud-test-secret-token-xyz".to_owned()),
                server_type: "cx22".to_owned(),
                image: "ubuntu-24.04".to_owned(),
                location: Some("fsn1".to_owned()),
                name_prefix: "kiln-ci".to_owned(),
                ssh_keys: vec!["ops-key".to_owned()],
                base_url,
                max_workers: 4,
                unit_cost_cents_per_hour: 100,
                max_hourly_budget_cents: 300,
            }
        }

        fn cloud_spec() -> AutoscalePoolSpec {
            AutoscalePoolSpec {
                pool_id: "hetzner-builders".into(),
                provider: ComputeProviderKind::CloudApi,
                min_workers: 0,
                max_workers: 4,
                target_queue_per_worker: 2,
                scale_up_cooldown_ms: 30_000,
                scale_down_cooldown_ms: 60_000,
                max_scale_step: 4,
                unit_cost_cents_per_hour: 100,
                max_hourly_budget_cents: 300,
            }
        }

        #[test]
        fn hcloud_provisioner_validates_config_budget_and_redacts_token() -> Result<(), String> {
            // Empty token fails closed.
            let mut empty_tok = valid_hcloud_config(None);
            empty_tok.api_token = zeroize::Zeroizing::new("   ".to_owned());
            let tok_err = HetznerCloudProvisioner::new(empty_tok)
                .err()
                .ok_or_else(|| "expected empty token rejection".to_owned())?;
            assert!(tok_err.contains("hcloud_config"), "{tok_err}");

            // Invalid server type fails closed.
            let mut bad_type = valid_hcloud_config(None);
            bad_type.server_type = "INVALID_TYPE!".to_owned();
            let type_err = HetznerCloudProvisioner::new(bad_type)
                .err()
                .ok_or_else(|| "expected invalid server_type rejection".to_owned())?;
            assert!(type_err.contains("server_type"), "{type_err}");

            // Invalid location fails closed.
            let mut bad_loc = valid_hcloud_config(None);
            bad_loc.location = Some("-bad".to_owned());
            assert!(HetznerCloudProvisioner::new(bad_loc).is_err());

            // Budget violation fails closed before any network call.
            let cfg = valid_hcloud_config(Some("http://127.0.0.1:9".to_owned()));
            let debug_cfg = format!("{cfg:?}");
            assert!(!debug_cfg.contains("hcloud-test-secret-token-xyz"));
            assert!(debug_cfg.contains("<redacted>"));

            let provisioner = HetznerCloudProvisioner::new(cfg)?;
            let debug_prov = format!("{provisioner:?}");
            assert!(!debug_prov.contains("hcloud-test-secret-token-xyz"));
            assert!(debug_prov.contains("<redacted>"));

            // Budget allows <= 3 workers (3 * 100 = 300 cents); 4 exceeds budget (400 > 300).
            assert_eq!(provisioner.validate_scale_up_budget(1, 2)?, 300);
            let budget_err = provisioner
                .scale_up("hetzner-builders", 4, 1_000)
                .err()
                .ok_or_else(|| "expected budget violation refusal".to_owned())?;
            assert!(
                budget_err.contains("hcloud_budget_exceeded"),
                "{budget_err}"
            );

            Ok(())
        }

        #[test]
        fn hcloud_provisioner_hold_is_noop_and_scales_via_mock_api() -> Result<(), String> {
            // 1. Hold decision is a pure no-op even when pointing at an unroutable address.
            let hold_provisioner = HetznerCloudProvisioner::new(valid_hcloud_config(Some(
                "http://127.0.0.1:9".to_owned(),
            )))?;
            let spec = cloud_spec();
            let hold_obs = AutoscaleObservation {
                queue_depth: 2,
                active_workers: 1,
                idle_workers: 0,
                draining_workers: 0,
                pressure_permille: 200,
                now_ms: 100_000,
                last_scale_ms: None,
            };
            let hold_report = apply_compute_scale(&spec, &hold_obs, &hold_provisioner)?;
            assert!(!hold_report.applied);
            assert!(matches!(
                hold_report.decision,
                AutoscaleDecision::Hold { .. }
            ));
            assert!(hold_report.provisioned.is_empty());
            assert!(hold_report.retired.is_empty());

            // 2. Budget-capped decision is also a pure no-op.
            let capped_obs = AutoscaleObservation {
                queue_depth: 10,
                active_workers: 3,
                idle_workers: 0,
                draining_workers: 0,
                pressure_permille: 900,
                now_ms: 150_000,
                last_scale_ms: None,
            };
            let capped_report = apply_compute_scale(&spec, &capped_obs, &hold_provisioner)?;
            assert!(!capped_report.applied);
            assert!(matches!(
                capped_report.decision,
                AutoscaleDecision::BudgetCapped { .. }
            ));

            // 3. Mock Hetzner Cloud API server verifying ScaleUp + ScaleDown roundtrips.
            let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
            let addr = listener.local_addr().map_err(|e| e.to_string())?;
            let created_servers: Arc<StdMutex<Vec<hcloud::models::Server>>> =
                Arc::new(StdMutex::new(Vec::new()));
            let requests_seen: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));

            let srv_state = Arc::clone(&created_servers);
            let srv_reqs = Arc::clone(&requests_seen);
            // Expect 5 HTTP calls: GET /servers, POST /servers, POST /servers, GET /servers, DELETE /servers/{id}
            let handle = std::thread::spawn(move || -> Result<(), String> {
                let mut next_id: i64 = 100;
                for _ in 0..5 {
                    let (mut stream, _) = listener.accept().map_err(|e| e.to_string())?;
                    let mut buf = [0u8; 8_192];
                    let n = stream.read(&mut buf).map_err(|e| e.to_string())?;
                    let raw = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
                    let request_line = raw.lines().next().unwrap_or("").to_owned();
                    let parts: Vec<&str> = request_line.split_whitespace().collect();
                    let method = parts.first().copied().unwrap_or("");
                    let target = parts.get(1).copied().unwrap_or("");
                    srv_reqs
                        .lock()
                        .map_err(|_| "lock poisoned".to_owned())?
                        .push(format!("{method} {target}"));

                    let (status, body) = if method == "GET" && target.starts_with("/servers") {
                        let list = {
                            let guard = srv_state.lock().map_err(|_| "lock poisoned".to_owned())?;
                            hcloud::models::ListServersResponse::new(
                                hcloud::models::Meta::default(),
                                guard.clone(),
                            )
                        };
                        (
                            "200 OK",
                            serde_json::to_string(&list).map_err(|e| e.to_string())?,
                        )
                    } else if method == "POST" && target == "/servers" {
                        next_id += 1;
                        let server = hcloud::models::Server {
                            id: next_id,
                            name: format!("kiln-ci-mock-{next_id}"),
                            ..Default::default()
                        };
                        {
                            let mut guard =
                                srv_state.lock().map_err(|_| "lock poisoned".to_owned())?;
                            guard.push(server.clone());
                        }
                        let resp = hcloud::models::CreateServerResponse::new(
                            hcloud::models::Action::default(),
                            Vec::new(),
                            None,
                            server,
                        );
                        (
                            "201 Created",
                            serde_json::to_string(&resp).map_err(|e| e.to_string())?,
                        )
                    } else if method == "DELETE" && target.starts_with("/servers/") {
                        let id_str = target.trim_start_matches("/servers/");
                        let del_id = id_str.parse::<i64>().unwrap_or(0);
                        {
                            let mut guard =
                                srv_state.lock().map_err(|_| "lock poisoned".to_owned())?;
                            guard.retain(|s| s.id != del_id);
                        }
                        let resp = hcloud::models::DeleteServerResponse::new();
                        (
                            "200 OK",
                            serde_json::to_string(&resp).map_err(|e| e.to_string())?,
                        )
                    } else {
                        ("404 Not Found", "{}".to_owned())
                    };

                    let http = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    stream
                        .write_all(http.as_bytes())
                        .map_err(|e| e.to_string())?;
                }
                Ok(())
            });

            let live_provisioner =
                HetznerCloudProvisioner::new(valid_hcloud_config(Some(format!("http://{addr}"))))?;
            let up_obs = AutoscaleObservation {
                queue_depth: 4,
                active_workers: 0,
                idle_workers: 0,
                draining_workers: 0,
                pressure_permille: 400,
                now_ms: 50_000,
                last_scale_ms: None,
            };
            let up_report = apply_compute_scale(&spec, &up_obs, &live_provisioner)?;
            assert!(up_report.applied);
            assert_eq!(up_report.provider, ComputeProviderKind::CloudApi);
            assert_eq!(
                up_report.provisioned,
                vec!["kiln-ci-mock-101".to_owned(), "kiln-ci-mock-102".to_owned()]
            );

            let down_obs = AutoscaleObservation {
                queue_depth: 0,
                active_workers: 1,
                idle_workers: 1,
                draining_workers: 0,
                pressure_permille: 100,
                now_ms: 150_000,
                last_scale_ms: Some(50_000),
            };
            let down_report = apply_compute_scale(&spec, &down_obs, &live_provisioner)?;
            assert!(down_report.applied);
            assert_eq!(down_report.retired, vec!["kiln-ci-mock-102".to_owned()]);

            handle
                .join()
                .map_err(|_| "mock hcloud thread failed".to_owned())??;
            let recorded = requests_seen
                .lock()
                .map_err(|_| "lock poisoned".to_owned())?;
            assert_eq!(recorded.len(), 5);
            Ok(())
        }
    }
}
