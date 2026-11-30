//! Dynamic compute autoscaling shell and versioned provisioner port for `kiln-fleet`.
//!
//! Pure scaling decisions are computed exclusively by `kiln_core::fleet::autoscaler::plan_compute_scale`.
//! This shell owns the [`ComputeProvisioner`] adapter port, fail-closed default,
//! and atomic [`LocalMicroVmProvisioner`] worker lease persistence via
//! `durable_file_publication`.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use durable_file_publication::core::{
    DurabilityMode, PublicationDisposition, PublicationRequest, ReplacementMode,
};
#[cfg(any(target_os = "linux", target_os = "android"))]
use durable_file_publication::shell::LinuxDirectory;
use durable_file_publication::shell::{StageNameSource, publish_one_file};
use kiln_core::fleet::autoscaler::{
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
        if let Ok(meta) = fs::symlink_metadata(&dir) {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "autoscaler_path: pool directory {} must not be a symlink",
                    dir.display()
                ));
            }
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

/// Pure-to-shell compute autoscaling coordinator.
///
/// Calls pure `kiln_core::fleet::autoscaler::plan_compute_scale` first and ONLY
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
}
