//! Single-flight TTL cache for Slurm cluster snapshots.

/// Single-flight TTL cache for `GET /v1/slurm/status` snapshots.
#[derive(Debug)]
pub struct SlurmCache {
    ttl_ms: u64,
    entry: std::sync::RwLock<Option<kiln_fleet_core::wire_types::SlurmClusterStatusDto>>,
    flight: std::sync::Mutex<()>,
    rv: std::sync::atomic::AtomicU64,
}

impl Default for SlurmCache {
    fn default() -> Self {
        Self::new(super::fault::DEFAULT_SLURM_CACHE_TTL_MS)
    }
}

impl SlurmCache {
    /// Construct a [`SlurmCache`] with an explicit entry TTL in milliseconds.
    #[must_use]
    pub fn new(ttl_ms: u64) -> Self {
        Self {
            ttl_ms: ttl_ms.max(1),
            entry: std::sync::RwLock::new(None),
            flight: std::sync::Mutex::new(()),
            rv: std::sync::atomic::AtomicU64::new(1),
        }
    }

    /// Monotonic cache revision incremented on refreshes and invalidations.
    #[must_use]
    pub fn rv(&self) -> u64 {
        self.rv.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Evict the cached cluster status (e.g., after submit or cancel) and advance revision.
    pub fn invalidate(&self) {
        if let Ok(mut guard) = self.entry.write() {
            *guard = None;
        }
        self.rv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    fn fresh(&self, now_ms: u64) -> Option<kiln_fleet_core::wire_types::SlurmClusterStatusDto> {
        let guard = self.entry.read().ok()?;
        let cached = guard.as_ref()?;
        if now_ms.saturating_sub(cached.cached_at_ms) < self.ttl_ms {
            Some(cached.clone())
        } else {
            None
        }
    }

    /// Return a fresh cached snapshot or coalesce concurrent misses behind a
    /// single-flight lock and invoke `fetch`.
    pub fn get_or_fetch<F>(
        &self,
        now_ms: u64,
        fetch: F,
    ) -> kiln_fleet_core::wire_types::SlurmClusterStatusDto
    where
        F: FnOnce() -> kiln_fleet_core::wire_types::SlurmClusterStatusDto,
    {
        if let Some(cached) = self.fresh(now_ms) {
            return cached;
        }
        let _flight = self.flight.lock();
        if let Some(cached) = self.fresh(now_ms) {
            return cached;
        }
        let next = fetch();
        let mut is_changed = true;
        if let Ok(mut guard) = self.entry.write() {
            if let Some(previous) = guard.as_ref()
                && previous.partitions == next.partitions
                && previous.jobs == next.jobs
                && previous.error == next.error
                && previous.active_jobs == next.active_jobs
            {
                is_changed = false;
            }
            *guard = Some(next.clone());
        }
        if is_changed {
            self.rv.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        next
    }
}
