//! Throttled, non-blocking pressure sampler coordinating local and remote probes.

/// Throttled, non-blocking sampler holding the most recent pressure reading per machine.
///
/// Local `/proc` readings are sampled synchronously (sub-millisecond); remote
/// SSH probes run in parallel on a bounded background worker so an unreachable
/// peer never stalls the fleet dispatch loop.
#[derive(Debug)]
pub struct PressureSampler {
    is_enabled: bool,
    last_probe_ms: Option<u64>,
    cached: std::sync::Arc<super::lru::PressureCache>,
    remote_in_flight: std::sync::Arc<std::sync::atomic::AtomicBool>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Default for PressureSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PressureSampler {
    fn drop(&mut self) {
        self.cancelled
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

impl PressureSampler {
    /// Construct an enabled pressure sampler with default bounded cache capacity.
    #[must_use]
    pub fn new() -> Self {
        Self {
            is_enabled: true,
            last_probe_ms: None,
            cached: std::sync::Arc::new(super::lru::PressureCache::default()),
            remote_in_flight: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Enable or disable host resource probing.
    pub fn set_enabled(&mut self, is_enabled: bool) {
        self.is_enabled = is_enabled;
        if !is_enabled {
            self.cancelled
                .store(true, std::sync::atomic::Ordering::Release);
            self.cached.clear();
            self.last_probe_ms = None;
        } else {
            self.cancelled
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }

    /// Sample enrolled machines if the probe cadence elapsed, returning the
    /// latest observed pressure map without blocking on remote SSH peers.
    pub fn sample(
        &mut self,
        coordinator: &str,
        inventory: &kiln_adapter_herdr::HerdrInventory,
        now_ms: u64,
    ) -> std::collections::BTreeMap<String, kiln_adapter_herdr::HostPressure> {
        if !self.is_enabled {
            return std::collections::BTreeMap::new();
        }
        let is_due = self.last_probe_ms.is_none_or(|last| {
            now_ms.saturating_sub(last) >= super::limits::PRESSURE_PROBE_INTERVAL_MS
        });
        if is_due {
            self.last_probe_ms = Some(now_ms);
            self.refresh_due(coordinator, inventory, now_ms);
        }

        let labels: Vec<&str> = inventory
            .machines
            .iter()
            .map(|machine| machine.label.as_str())
            .collect();
        self.cached
            .snapshot_fresh(&labels, now_ms, super::limits::PRESSURE_STALE_TTL_MS)
    }

    fn refresh_due(
        &self,
        coordinator: &str,
        inventory: &kiln_adapter_herdr::HerdrInventory,
        now_ms: u64,
    ) {
        let environment: Vec<(std::ffi::OsString, std::ffi::OsString)> = inventory
            .environment
            .entries()
            .into_iter()
            .map(|(name, value)| {
                (
                    std::ffi::OsString::from(name),
                    std::ffi::OsString::from(value),
                )
            })
            .collect();
        let path_env = inventory.environment.path.clone();

        // Sample coordinator locally (fast /proc read) and collect remote targets.
        let mut remotes = Vec::with_capacity(super::limits::MAX_PARALLEL_PROBES);
        for machine in &inventory.machines {
            if machine.label == coordinator {
                if let Ok(pressure) = super::runner::probe_local(&path_env, &environment, now_ms) {
                    let _inserted = self.cached.insert(machine.label.clone(), pressure);
                }
            } else if remotes.len() < super::limits::MAX_PARALLEL_PROBES {
                remotes.push(machine.clone());
            }
        }

        self.spawn_remote_fanout(remotes, path_env, environment, now_ms);
    }

    fn spawn_remote_fanout(
        &self,
        remotes: Vec<kiln_adapter_herdr::HerdrMachine>,
        path_env: String,
        environment: Vec<(std::ffi::OsString, std::ffi::OsString)>,
        now_ms: u64,
    ) {
        if remotes.is_empty()
            || self
                .remote_in_flight
                .compare_exchange(
                    false,
                    true,
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                )
                .is_err()
        {
            return;
        }
        let cached = std::sync::Arc::clone(&self.cached);
        let in_flight = std::sync::Arc::clone(&self.remote_in_flight);
        let cancelled = std::sync::Arc::clone(&self.cancelled);
        let spawned = std::thread::Builder::new()
            .name("kiln-fleet-pressure".into())
            .spawn(move || {
                let batch = super::runner::RemoteProbeBatch {
                    remotes: &remotes,
                    path_env: &path_env,
                    environment: &environment,
                    now_ms,
                    cached: &cached,
                    cancelled: &cancelled,
                };
                super::runner::probe_remotes_parallel(&batch);
                in_flight.store(false, std::sync::atomic::Ordering::Release);
            });
        if spawned.is_err() {
            self.remote_in_flight
                .store(false, std::sync::atomic::Ordering::Release);
        }
    }
}
