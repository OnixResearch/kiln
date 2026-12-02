//! Local microVM worker slot provisioner tracking atomic `worker-<id>.json`
//! leases under `<root_dir>/<pool_id>/` using `durable_file_publication`.

mod atomic;

use super::types::ComputeProvisioner;

/// Local microVM worker slot provisioner tracking atomic `worker-<id>.json`
/// leases under `<root_dir>/<pool_id>/` using `durable_file_publication`.
#[derive(Debug)]
pub struct LocalMicroVmProvisioner {
    root_dir: std::path::PathBuf,
    max_workers: u32,
    lock: std::sync::Mutex<()>,
    next_seq: std::sync::atomic::AtomicU64,
}

impl LocalMicroVmProvisioner {
    /// Create a local microVM provisioner bounded to [`kiln_fleet_core::autoscaler::MAX_POOL_WORKERS`].
    pub fn new(root_dir: std::path::PathBuf) -> Result<Self, String> {
        Self::with_max_workers(root_dir, kiln_fleet_core::autoscaler::MAX_POOL_WORKERS)
    }

    /// Create a local microVM provisioner with an explicit worker ceiling
    /// (`1..=MAX_POOL_WORKERS`).
    pub fn with_max_workers(
        root_dir: std::path::PathBuf,
        max_workers: u32,
    ) -> Result<Self, String> {
        super::types::validate_root_dir(&root_dir)?;
        let cap = kiln_fleet_core::autoscaler::MAX_POOL_WORKERS;
        if max_workers == 0 || max_workers > cap {
            return Err(format!(
                "autoscaler_config: max_workers must lie within 1..={cap}"
            ));
        }
        Ok(Self {
            root_dir,
            max_workers,
            lock: std::sync::Mutex::new(()),
            next_seq: std::sync::atomic::AtomicU64::new(1),
        })
    }

    #[must_use]
    pub fn root_dir(&self) -> &std::path::Path {
        &self.root_dir
    }

    #[must_use]
    pub fn max_workers(&self) -> u32 {
        self.max_workers
    }

    /// Inspect all currently persisted worker leases for `pool_id`, ordered
    /// deterministically by `(created_ms, worker_id)`.
    pub fn active_workers(&self, pool_id: &str) -> Result<Vec<super::types::WorkerLease>, String> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| "autoscaler_lock: worker provisioner lock poisoned".to_owned())?;
        self.read_active_workers_locked(pool_id)
    }

    fn pool_dir(&self, pool_id: &str) -> Result<std::path::PathBuf, String> {
        super::types::validate_pool_id(pool_id)?;
        let dir = self.root_dir.join(pool_id);
        if dir.parent() != Some(self.root_dir.as_path()) {
            return Err(format!(
                "autoscaler_path: pool directory escaped root for '{pool_id}'"
            ));
        }
        if let Ok(meta) = std::fs::symlink_metadata(&dir)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "autoscaler_path: pool directory {} must not be a symlink",
                dir.display()
            ));
        }
        Ok(dir)
    }

    fn read_active_workers_locked(
        &self,
        pool_id: &str,
    ) -> Result<Vec<super::types::WorkerLease>, String> {
        let dir = self.pool_dir(pool_id)?;
        if !dir.exists() {
            return Ok(Vec::new());
        }
        let max_pool_workers = kiln_fleet_core::autoscaler::MAX_POOL_WORKERS;
        let max_entries = usize::try_from(max_pool_workers).map_err(|_| {
            format!("autoscaler_capacity: MAX_POOL_WORKERS ({max_pool_workers}) exceeds usize")
        })?;
        let mut leases = Vec::with_capacity(max_entries);
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| format!("cannot read worker pool directory {}: {e}", dir.display()))?
        {
            let entry = entry.map_err(|e| format!("cannot read worker pool entry: {e}"))?;
            let Some(lease) = read_lease_entry(&entry, pool_id, leases.len(), max_entries)? else {
                continue;
            };
            if leases.len() >= max_entries {
                return Err(format!(
                    "autoscaler_capacity: pool '{pool_id}' exceeds MAX_POOL_WORKERS ({max_pool_workers})"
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
        let seq = self
            .next_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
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

fn read_lease_entry(
    entry: &std::fs::DirEntry,
    pool_id: &str,
    current_len: usize,
    max_entries: usize,
) -> Result<Option<super::types::WorkerLease>, String> {
    let file_name = entry.file_name();
    let Some(leaf) = file_name.to_str() else {
        return Ok(None);
    };
    if leaf.starts_with('.') || !leaf.starts_with("worker-") || !leaf.ends_with(".json") {
        return Ok(None);
    }
    let path = entry.path();
    let meta = std::fs::symlink_metadata(&path)
        .map_err(|e| format!("cannot inspect worker lease {}: {e}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!(
            "autoscaler_path: worker lease {} must be a regular file",
            path.display()
        ));
    }
    if current_len >= max_entries {
        return Err(format!(
            "autoscaler_capacity: pool '{pool_id}' exceeds MAX_POOL_WORKERS ({})",
            kiln_fleet_core::autoscaler::MAX_POOL_WORKERS
        ));
    }
    let bytes = crate::config::read_bounded(&path, super::types::MAX_WORKER_LEASE_BYTES)?;
    let lease: super::types::WorkerLease = serde_json::from_slice(&bytes).map_err(|e| {
        format!(
            "autoscaler_lease_malformed: cannot parse {}: {e}",
            path.display()
        )
    })?;
    if lease.schema != super::types::WORKER_LEASE_SCHEMA || lease.pool_id != pool_id {
        return Err(format!(
            "autoscaler_lease_malformed: schema or pool_id mismatch in {}",
            path.display()
        ));
    }
    Ok(Some(lease))
}

impl ComputeProvisioner for LocalMicroVmProvisioner {
    fn kind(&self) -> kiln_fleet_core::autoscaler::ComputeProviderKind {
        kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool
    }

    fn scale_up(
        &self,
        pool_id: &str,
        delta: u32,
        now_ms: u64,
    ) -> Result<super::types::ProvisionedWorkers, String> {
        let _guard = self
            .lock
            .lock()
            .map_err(|_| "autoscaler_lock: worker provisioner lock poisoned".to_owned())?;
        if delta == 0 {
            return Err("autoscaler_scale_up: delta must be at least 1".into());
        }
        let dir = self.pool_dir(pool_id)?;
        let existing = self.read_active_workers_locked(pool_id)?;
        let current_count = u32::try_from(existing.len())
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
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create worker pool directory {}: {e}", dir.display()))?;

        let capacity = usize::try_from(delta)
            .map_err(|_| "autoscaler_capacity: scale_up delta exceeds usize".to_owned())?;
        let mut created_ids = Vec::with_capacity(capacity);
        for _ in 0..delta {
            let worker_id = self.allocate_worker_id(pool_id, now_ms);
            let lease = super::types::WorkerLease {
                schema: super::types::WORKER_LEASE_SCHEMA.to_owned(),
                pool_id: pool_id.to_owned(),
                worker_id: worker_id.clone(),
                provider: kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool,
                created_ms: now_ms,
            };
            let encoded = serde_json::to_vec_pretty(&lease).map_err(|e| e.to_string())?;
            let target = dir.join(format!("worker-{worker_id}.json"));
            self::atomic::publish_worker_lease_bytes(&target, &encoded)?;
            created_ids.push(worker_id);
        }

        Ok(super::types::ProvisionedWorkers {
            pool_id: pool_id.to_owned(),
            provider: kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool,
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
        let requested = usize::try_from(delta)
            .map_err(|_| "autoscaler_scale_down: delta exceeds usize".to_owned())?;
        if requested > existing.len() {
            return Err(format!(
                "autoscaler_scale_down: requested retirement of {delta} workers in pool '{pool_id}', but only {} active leases exist",
                existing.len()
            ));
        }

        let mut retired = Vec::with_capacity(requested);
        for lease in existing.iter().rev().take(requested) {
            let path = dir.join(format!("worker-{}.json", lease.worker_id));
            std::fs::remove_file(&path).map_err(|e| {
                format!(
                    "autoscaler_scale_down: cannot remove worker lease {}: {e}",
                    path.display()
                )
            })?;
            retired.push(lease.worker_id.clone());
        }
        if let Ok(parent_file) = std::fs::File::open(&dir) {
            parent_file.sync_all().map_err(|e| {
                format!(
                    "autoscaler_scale_down: failed to sync worker pool directory {}: {e}",
                    dir.display()
                )
            })?;
        }
        Ok(retired)
    }
}
