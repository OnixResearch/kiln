//! Bounded host resource telemetry sampler (CPU, memory, optional GPU).
//!
//! Thin imperative shell: reads local `/proc` directly on the coordinator and
//! runs one bounded `ssh -o BatchMode=yes` probe for remote enrolled hosts,
//! delegating all parsing and validation to pure functions in
//! `kiln_adapter_herdr::placement`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use bounded_cache::Cache;
use bounded_cache_core::{Capacity, PromotionThreshold, Proportion, RetentionBounds, Watermarks};
use host_control_core::wire::SelectorWire;
use host_control_core::{
    HostControlError, HostOutputReadDraft, HostOutputView, HostSelector, HostTopologyResource,
    HostTopologyResourceDraft, HostTopologySnapshot, HostTopologySnapshotDraft,
};
use kiln_adapter_herdr::{HerdrInventory, HerdrMachine, HostPressure, parse_linux_proc_pressure};

use crate::exec::Child;

/// Minimum interval between host resource probes (`15s`).
pub const PRESSURE_PROBE_INTERVAL_MS: u64 = 15_000;
/// Hard deadline for any single local GPU or remote SSH resource probe (`2s`).
pub const PRESSURE_PROBE_TIMEOUT_MS: u64 = 2_000;
/// Maximum stdout bytes accepted from a single host resource probe (`8 KiB`).
pub const MAX_PRESSURE_PROBE_BYTES: usize = 8_192;
/// Maximum age (`90s`) before a cached host pressure reading is evicted as stale.
pub const PRESSURE_STALE_TTL_MS: u64 = 90_000;
/// Maximum concurrent remote SSH probes spawned in one refresh cycle.
pub const MAX_PARALLEL_PROBES: usize = 16;
/// Maximum number of host pressure entries retained in memory by [`PressureCache`].
pub const MAX_CACHED_HOST_PRESSURES: u32 = 256;
/// High watermark percentage for bounded pressure-cache trimming.
pub const PRESSURE_CACHE_HIGH_WATERMARK_PCT: u32 = 90;
/// Low watermark percentage for bounded pressure-cache trimming.
pub const PRESSURE_CACHE_LOW_WATERMARK_PCT: u32 = 75;
/// Single global LRU shard so capacity bounds hold deterministically across all hosts.
const PRESSURE_CACHE_SHARDS: u32 = 1;
const PRESSURE_CACHE_MIN_ITEMS_PER_SHARD: u32 = 1;
const HOST_PRESSURE_RESOURCE_ID: &str = "host-pressure";
const HOST_PRESSURE_LINE_BUDGET: u32 = 1;
const PRESSURE_CONTENDED_PERMILLE: u16 = 900;
/// Optional environment variable pointing to an immutable read-only remote
/// pressure probe helper (`<helper> <ssh_target>`).
pub const PRESSURE_HELPER_ENV: &str = "KILN_FLEET_PRESSURE_HELPER";

const REMOTE_PROBE_SCRIPT: &str = "printf 'CPUS:%s\\n' \"$(nproc 2>/dev/null || echo 0)\"; \
printf 'LOADAVG:%s\\n' \"$(head -n 1 /proc/loadavg 2>/dev/null)\"; \
printf 'MEMINFO\\n'; \
grep -E '^(MemTotal|MemAvailable):' /proc/meminfo 2>/dev/null; \
printf 'GPU\\n'; \
command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits 2>/dev/null || true";

#[allow(clippy::ptr_arg)] // Required function-pointer signature for `Cache<String, _, fn(&String) -> u64>`.
fn hash_machine_label(label: &String) -> u64 {
    let digest = blake3::hash(label.as_bytes());
    let Some(prefix) = digest.as_bytes().get(..8) else {
        return 0;
    };
    let Ok(bytes) = <[u8; 8]>::try_from(prefix) else {
        return 0;
    };
    u64::from_le_bytes(bytes)
}

type PressureCacheInner = Cache<String, HostPressure, fn(&String) -> u64>;

/// Bounded LRU cache retaining recent [`HostPressure`] samples per machine.
pub struct PressureCache {
    inner: Option<PressureCacheInner>,
    capacity: u32,
}

impl fmt::Debug for PressureCache {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PressureCache")
            .field("capacity", &self.capacity)
            .field("len", &self.len())
            .finish()
    }
}

impl Default for PressureCache {
    fn default() -> Self {
        Self::with_capacity(MAX_CACHED_HOST_PRESSURES).unwrap_or(Self {
            inner: None,
            capacity: 0,
        })
    }
}

impl PressureCache {
    /// Construct a bounded pressure cache with explicit entry `capacity`.
    ///
    /// # Errors
    /// Returns a diagnostic if retention bounds or shard sizing are invalid.
    pub fn with_capacity(capacity: u32) -> Result<Self, String> {
        Self::with_bounds(
            capacity,
            PRESSURE_CACHE_MIN_ITEMS_PER_SHARD,
            PRESSURE_CACHE_SHARDS,
        )
    }

    fn with_bounds(
        capacity: u32,
        min_items_per_shard: u32,
        target_shard_count: u32,
    ) -> Result<Self, String> {
        let high = Proportion::new(PRESSURE_CACHE_HIGH_WATERMARK_PCT)
            .map_err(|error| format!("invalid pressure cache high watermark: {error}"))?;
        let low = Proportion::new(PRESSURE_CACHE_LOW_WATERMARK_PCT)
            .map_err(|error| format!("invalid pressure cache low watermark: {error}"))?;
        let watermarks = Watermarks::new(high, low)
            .map_err(|error| format!("invalid pressure cache watermarks: {error}"))?;
        let bounds = RetentionBounds::new(
            Capacity::new(capacity),
            PromotionThreshold::STRICT_LRU,
            watermarks,
        );
        let cache = Cache::new(
            bounds,
            min_items_per_shard,
            target_shard_count,
            hash_machine_label as fn(&String) -> u64,
        )
        .map_err(|error| format!("cannot allocate bounded pressure cache: {error}"))?;
        Ok(Self {
            inner: Some(cache),
            capacity,
        })
    }

    /// Insert or refresh a machine's pressure sample, evicting LRU if full.
    pub fn insert(&self, machine: String, pressure: HostPressure) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|cache| cache.insert(machine, pressure))
    }

    /// Look up the latest cached pressure sample for `machine`.
    #[must_use]
    pub fn get(&self, machine: &str) -> Option<HostPressure> {
        let key = machine.to_owned();
        self.inner
            .as_ref()
            .and_then(|cache| cache.lookup(&key).ok().flatten())
    }

    /// Remove `machine` from the cache.
    pub fn remove(&self, machine: &str) -> bool {
        let key = machine.to_owned();
        self.inner.as_ref().is_some_and(|cache| cache.remove(&key))
    }

    /// Current number of cached entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.as_ref().map_or(0, Cache::len)
    }

    /// Whether the cache holds zero entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Configured maximum entry capacity.
    #[must_use]
    pub const fn capacity(&self) -> u32 {
        self.capacity
    }

    /// Force-evict all cached entries.
    pub fn clear(&self) {
        if let Some(cache) = &self.inner {
            let _ = cache.trim(true);
        }
    }

    /// Return fresh readings for `labels`, evicting stale entries older than `stale_ttl_ms`.
    #[must_use]
    pub fn snapshot_fresh(
        &self,
        labels: &[&str],
        now_ms: u64,
        stale_ttl_ms: u64,
    ) -> BTreeMap<String, HostPressure> {
        let mut fresh = BTreeMap::new();
        for label in labels {
            if let Some(reading) = self.get(label) {
                if now_ms.saturating_sub(reading.observed_at_ms) <= stale_ttl_ms {
                    fresh.insert((*label).to_owned(), reading);
                } else {
                    let _ = self.remove(label);
                }
            }
        }
        fresh
    }
}

/// Transport-neutral host observation projected through `host-control-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostControlObservation {
    pub selector_wire: SelectorWire,
    pub selector: HostSelector,
    pub resource: HostTopologyResource,
    pub snapshot: HostTopologySnapshot,
    pub output: HostOutputView,
}

/// Project a sampled [`HostPressure`] and machine label into `host-control-core`'s
/// transport-neutral observation contract.
///
/// # Errors
/// Returns [`HostControlError`] when `machine` is invalid/oversized/contains NUL
/// or `pressure` fails permille bounds validation.
pub fn project_host_control_observation(
    machine: &str,
    pressure: &HostPressure,
) -> Result<HostControlObservation, HostControlError> {
    if let Err(reason) = pressure.validate() {
        return Err(HostControlError::UnsupportedValue {
            field: "host_pressure",
            value: reason.to_owned(),
        });
    }

    let selector_wire = SelectorWire {
        host_id: machine.to_owned(),
        resource_id: HOST_PRESSURE_RESOURCE_ID.to_owned(),
        kind: "workspace".to_owned(),
        lifetime: "live".to_owned(),
        revision: pressure.observed_at_ms,
    };
    let selector = selector_wire.validate()?;

    let contended = pressure.cpu_permille >= PRESSURE_CONTENDED_PERMILLE
        || pressure.memory_permille >= PRESSURE_CONTENDED_PERMILLE
        || pressure
            .gpu_permille
            .is_some_and(|gpu| gpu >= PRESSURE_CONTENDED_PERMILLE);
    let status = if contended { "waiting" } else { "running" };

    let resource = HostTopologyResource::validate(HostTopologyResourceDraft {
        selector: &selector,
        label: Some(HOST_PRESSURE_RESOURCE_ID),
        cwd_summary: None,
        provenance_summary: Some("kiln-fleet/telemetry"),
        focused: false,
        status: Some(status),
    })?;

    let snapshot = HostTopologySnapshot::validate(HostTopologySnapshotDraft {
        host_id: machine,
        revision: pressure.observed_at_ms,
        selectors: std::slice::from_ref(&selector),
        labels: &[HOST_PRESSURE_RESOURCE_ID],
        supported_operations: &["read"],
    })?;

    let gpu_text = pressure
        .gpu_permille
        .map_or_else(|| "none".to_owned(), |gpu| gpu.to_string());
    let summary = format!(
        "cpu_permille={} memory_permille={} gpu_permille={} observed_at_ms={}",
        pressure.cpu_permille, pressure.memory_permille, gpu_text, pressure.observed_at_ms
    );
    let output = HostOutputView::new(HostOutputReadDraft {
        source: "detector_safe",
        body: &summary,
        visible_line_budget: HOST_PRESSURE_LINE_BUDGET,
        redaction_status: "clean",
        full_output_reference: None,
    })?;

    Ok(HostControlObservation {
        selector_wire,
        selector,
        resource,
        snapshot,
        output,
    })
}

/// Project a sampled [`HostPressure`] and machine label into a validated
/// [`HostTopologySnapshot`].
///
/// # Errors
/// Returns [`HostControlError`] when `machine` or `pressure` violates contract bounds.
pub fn to_host_control_snapshot(
    machine: &str,
    pressure: &HostPressure,
) -> Result<HostTopologySnapshot, HostControlError> {
    project_host_control_observation(machine, pressure).map(|observation| observation.snapshot)
}

/// Throttled, non-blocking sampler holding the most recent pressure reading per machine.
///
/// Local `/proc` readings are sampled synchronously (sub-millisecond); remote
/// SSH probes run in parallel on a bounded background worker so an unreachable
/// peer never stalls the fleet dispatch loop.
#[derive(Debug)]
pub struct PressureSampler {
    enabled: bool,
    last_probe_ms: Option<u64>,
    cached: Arc<PressureCache>,
    remote_in_flight: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

impl Default for PressureSampler {
    fn default() -> Self {
        Self {
            enabled: true,
            last_probe_ms: None,
            cached: Arc::new(PressureCache::default()),
            remote_in_flight: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl Drop for PressureSampler {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

impl PressureSampler {
    /// Enable or disable host resource probing.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.cancelled.store(true, Ordering::Release);
            self.cached.clear();
            self.last_probe_ms = None;
        } else {
            self.cancelled.store(false, Ordering::Release);
        }
    }

    /// Sample enrolled machines if the probe cadence elapsed, returning the
    /// latest observed pressure map without blocking on remote SSH peers.
    pub fn sample(
        &mut self,
        coordinator: &str,
        inventory: &HerdrInventory,
        now_ms: u64,
    ) -> BTreeMap<String, HostPressure> {
        if !self.enabled {
            return BTreeMap::new();
        }
        let due = self
            .last_probe_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= PRESSURE_PROBE_INTERVAL_MS);
        if due {
            self.last_probe_ms = Some(now_ms);
            let environment: Vec<(OsString, OsString)> = inventory
                .environment
                .entries()
                .into_iter()
                .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                .collect();
            let path_env = inventory.environment.path.clone();

            // Sample coordinator locally (fast /proc read) and collect remote targets.
            let mut remotes = Vec::new();
            for machine in &inventory.machines {
                if machine.label == coordinator {
                    if let Ok(pressure) = probe_local(&path_env, &environment, now_ms) {
                        let _ = self.cached.insert(machine.label.clone(), pressure);
                    }
                } else if remotes.len() < MAX_PARALLEL_PROBES {
                    remotes.push(machine.clone());
                }
            }

            // Launch at most one background parallel fan-out for remote SSH peers.
            if !remotes.is_empty()
                && self
                    .remote_in_flight
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                let cached = Arc::clone(&self.cached);
                let in_flight = Arc::clone(&self.remote_in_flight);
                let cancelled = Arc::clone(&self.cancelled);
                let spawned = std::thread::Builder::new()
                    .name("kiln-fleet-pressure".into())
                    .spawn(move || {
                        probe_remotes_parallel(
                            &remotes,
                            &path_env,
                            &environment,
                            now_ms,
                            &cached,
                            &cancelled,
                        );
                        in_flight.store(false, Ordering::Release);
                    });
                if spawned.is_err() {
                    self.remote_in_flight.store(false, Ordering::Release);
                }
            }
        }

        let labels: Vec<&str> = inventory
            .machines
            .iter()
            .map(|machine| machine.label.as_str())
            .collect();
        self.cached
            .snapshot_fresh(&labels, now_ms, PRESSURE_STALE_TTL_MS)
    }
}

fn probe_remotes_parallel(
    remotes: &[HerdrMachine],
    path_env: &str,
    environment: &[(OsString, OsString)],
    now_ms: u64,
    cached: &PressureCache,
    cancelled: &AtomicBool,
) {
    if cancelled.load(Ordering::Acquire) {
        return;
    }
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(remotes.len());
        for machine in remotes {
            handles.push(scope.spawn(move || {
                if cancelled.load(Ordering::Acquire) {
                    return None;
                }
                probe_remote(machine, path_env, environment, now_ms)
                    .ok()
                    .map(|pressure| (machine.label.clone(), pressure))
            }));
        }
        let mut updates = Vec::new();
        for handle in handles {
            if let Ok(Some(entry)) = handle.join() {
                updates.push(entry);
            }
        }
        if !cancelled.load(Ordering::Acquire) {
            for (label, pressure) in updates {
                let _ = cached.insert(label, pressure);
            }
        }
    });
}

fn resolve_in_path(binary: &str, path_env: &str) -> PathBuf {
    for dir in std::env::split_paths(path_env) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return candidate;
        }
    }
    PathBuf::from(binary)
}

/// Parse the structured stdout produced by [`REMOTE_PROBE_SCRIPT`] into a
/// validated [`HostPressure`].
///
/// # Errors
/// Returns a diagnostic when required sections are missing or invalid.
pub fn parse_combined_probe_output(raw: &str, observed_at_ms: u64) -> Result<HostPressure, String> {
    let mut logical_cpus: Option<u32> = None;
    let mut loadavg: Option<&str> = None;
    let mut meminfo = String::new();
    let mut gpu = String::new();
    let mut section = "";

    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("CPUS:") {
            logical_cpus = Some(
                rest.trim()
                    .parse::<u32>()
                    .map_err(|_| "invalid CPUS count in probe output".to_owned())?,
            );
            section = "";
        } else if let Some(rest) = line.strip_prefix("LOADAVG:") {
            loadavg = Some(rest.trim());
            section = "";
        } else if line.trim() == "MEMINFO" {
            section = "meminfo";
        } else if line.trim() == "GPU" {
            section = "gpu";
        } else if section == "meminfo" {
            meminfo.push_str(line);
            meminfo.push('\n');
        } else if section == "gpu" {
            gpu.push_str(line);
            gpu.push('\n');
        }
    }

    let cpus = logical_cpus.ok_or_else(|| "missing CPUS header in probe output".to_owned())?;
    let load = loadavg.ok_or_else(|| "missing LOADAVG header in probe output".to_owned())?;
    let gpu_opt = (!gpu.trim().is_empty()).then_some(gpu.as_str());
    parse_linux_proc_pressure(load, &meminfo, cpus, gpu_opt, observed_at_ms)
}

fn probe_local(
    path_env: &str,
    environment: &[(OsString, OsString)],
    now_ms: u64,
) -> Result<HostPressure, String> {
    let loadavg = std::fs::read_to_string("/proc/loadavg")
        .map_err(|error| format!("read /proc/loadavg: {error}"))?;
    let meminfo = std::fs::read_to_string("/proc/meminfo")
        .map_err(|error| format!("read /proc/meminfo: {error}"))?;
    let cpus = std::thread::available_parallelism()
        .map(|count| u32::try_from(count.get()).unwrap_or(u32::MAX))
        .unwrap_or(0);
    let gpu_csv = probe_local_nvidia_smi(path_env, environment);
    parse_linux_proc_pressure(&loadavg, &meminfo, cpus, gpu_csv.as_deref(), now_ms)
}

fn probe_local_nvidia_smi(path_env: &str, environment: &[(OsString, OsString)]) -> Option<String> {
    let bin = resolve_in_path("nvidia-smi", path_env);
    let mut child = Child::new(
        &bin,
        Path::new("/"),
        PRESSURE_PROBE_TIMEOUT_MS,
        MAX_PRESSURE_PROBE_BYTES,
    )
    .args([
        "--query-gpu=utilization.gpu,memory.used,memory.total",
        "--format=csv,noheader,nounits",
    ]);
    for (name, value) in environment {
        child = child.env(name.clone(), value.clone());
    }
    let output = child.run().ok()?;
    if output.exit_code != Some(0) {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    (!text.trim().is_empty()).then_some(text)
}

fn probe_remote(
    machine: &HerdrMachine,
    path_env: &str,
    environment: &[(OsString, OsString)],
    now_ms: u64,
) -> Result<HostPressure, String> {
    let target = machine
        .ssh_target
        .as_deref()
        .ok_or_else(|| format!("machine {} has no ssh_target", machine.label))?;
    let mut child = if let Some(helper) =
        std::env::var_os(PRESSURE_HELPER_ENV).filter(|value| !value.is_empty())
    {
        Child::new(
            Path::new(&helper),
            Path::new("/"),
            PRESSURE_PROBE_TIMEOUT_MS,
            MAX_PRESSURE_PROBE_BYTES,
        )
        .args([target])
    } else {
        let ssh_bin = resolve_in_path("ssh", path_env);
        Child::new(
            &ssh_bin,
            Path::new("/"),
            PRESSURE_PROBE_TIMEOUT_MS,
            MAX_PRESSURE_PROBE_BYTES,
        )
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=2",
            target,
            REMOTE_PROBE_SCRIPT,
        ])
    };
    for (name, value) in environment {
        child = child.env(name.clone(), value.clone());
    }
    let output = child.run()?;
    if output.exit_code != Some(0) {
        return Err(format!(
            "remote pressure probe exited with {:?}",
            output.exit_code
        ));
    }
    let raw = String::from_utf8(output.stdout)
        .map_err(|_| "remote pressure probe returned non-UTF-8 stdout".to_owned())?;
    parse_combined_probe_output(&raw, now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_combined_probe_with_and_without_gpu() {
        let with_gpu = "CPUS:16\n\
LOADAVG:8.00 6.20 5.10 4/500 999\n\
MEMINFO\n\
MemTotal:       32768000 kB\n\
MemAvailable:   16384000 kB\n\
GPU\n\
40, 12288, 24576\n";
        assert_eq!(
            parse_combined_probe_output(with_gpu, 55_000),
            Ok(HostPressure {
                cpu_permille: 500,
                memory_permille: 500,
                gpu_permille: Some(500),
                observed_at_ms: 55_000,
            })
        );

        let no_gpu = "CPUS:8\n\
LOADAVG:2.00 1.00 1.00\n\
MEMINFO\n\
MemTotal:       16000000 kB\n\
MemAvailable:   12000000 kB\n\
GPU\n";
        assert_eq!(
            parse_combined_probe_output(no_gpu, 55_000),
            Ok(HostPressure {
                cpu_permille: 250,
                memory_permille: 250,
                gpu_permille: None,
                observed_at_ms: 55_000,
            })
        );
    }

    #[test]
    fn rejects_incomplete_or_corrupt_probe_output() {
        assert!(parse_combined_probe_output("", 1_000).is_err());
        assert!(parse_combined_probe_output("CPUS:0\nLOADAVG:1.0\nMEMINFO\n", 1_000).is_err());
        assert!(
            parse_combined_probe_output(
                "CPUS:4\nLOADAVG:1.0\nMEMINFO\nMemTotal: 100 kB\nMemAvailable: 50 kB\nGPU\n120, 1, 2\n",
                1_000,
            )
            .is_err()
        );
    }

    #[test]
    fn pressure_cache_enforces_bounded_lru_capacity_and_ttl() -> Result<(), String> {
        let cache = PressureCache::with_capacity(2)?;
        let sample = |observed_at_ms| HostPressure {
            cpu_permille: 250,
            memory_permille: 400,
            gpu_permille: None,
            observed_at_ms,
        };

        assert!(cache.insert("aspen1".to_owned(), sample(10_000)));
        assert!(cache.insert("aspen2".to_owned(), sample(20_000)));
        assert_eq!(cache.len(), 2);

        // Touch aspen1 so aspen2 becomes the LRU entry.
        assert_eq!(cache.get("aspen1"), Some(sample(10_000)));
        assert!(cache.insert("aspen3".to_owned(), sample(30_000)));
        assert_eq!(cache.len(), 2);
        assert_eq!(cache.get("aspen2"), None);
        assert_eq!(cache.get("aspen1"), Some(sample(10_000)));
        assert_eq!(cache.get("aspen3"), Some(sample(30_000)));

        // Snapshot evicts entries older than TTL while keeping fresh ones.
        let snapshot = cache.snapshot_fresh(&["aspen1", "aspen3"], 105_000, PRESSURE_STALE_TTL_MS);
        assert!(!snapshot.contains_key("aspen1"));
        assert_eq!(snapshot.get("aspen3"), Some(&sample(30_000)));
        assert_eq!(cache.len(), 1);

        cache.clear();
        assert!(cache.is_empty());

        // Negative: invalid shard sizing fails closed.
        assert!(PressureCache::with_bounds(10, 0, 1).is_err());
        assert!(PressureCache::with_bounds(10, 1, 0).is_err());
        Ok(())
    }

    #[test]
    fn projects_host_pressure_to_host_control_observation_and_rejects_invalid() -> Result<(), String>
    {
        let healthy = HostPressure {
            cpu_permille: 250,
            memory_permille: 400,
            gpu_permille: Some(150),
            observed_at_ms: 42_000,
        };
        let obs = project_host_control_observation("aspen3", &healthy)
            .map_err(|error| format!("projection failed: {error:?}"))?;
        assert_eq!(obs.selector.host_id(), "aspen3");
        assert_eq!(obs.selector.revision(), 42_000);
        assert_eq!(
            obs.resource.status(),
            Some(host_control_core::HostSemanticStatus::Running)
        );
        assert_eq!(obs.snapshot.host_id(), "aspen3");
        assert_eq!(
            obs.output.visible_text(),
            "cpu_permille=250 memory_permille=400 gpu_permille=150 observed_at_ms=42000"
        );
        let serialized_wire = serde_json::to_string(&obs.selector_wire)
            .map_err(|error| format!("serialize selector wire failed: {error}"))?;
        let roundtrip: SelectorWire = serde_json::from_str(&serialized_wire)
            .map_err(|error| format!("deserialize selector wire failed: {error}"))?;
        assert_eq!(roundtrip, obs.selector_wire);
        assert!(roundtrip.validate().is_ok());

        let contended = HostPressure {
            cpu_permille: 950,
            memory_permille: 300,
            gpu_permille: None,
            observed_at_ms: 43_000,
        };
        let contended_obs = project_host_control_observation("aspen1", &contended)
            .map_err(|error| format!("contended projection failed: {error:?}"))?;
        assert_eq!(
            contended_obs.resource.status(),
            Some(host_control_core::HostSemanticStatus::Waiting)
        );
        assert_eq!(
            to_host_control_snapshot("aspen1", &contended).map(|s| s.revision()),
            Ok(43_000)
        );

        // Negative: invalid machine labels and out-of-range pressure values fail closed.
        assert!(project_host_control_observation("", &healthy).is_err());
        assert!(project_host_control_observation("   ", &healthy).is_err());
        assert!(project_host_control_observation("aspen\0bad", &healthy).is_err());
        assert!(project_host_control_observation(&"x".repeat(9_000), &healthy).is_err());
        let bad_pressure = HostPressure {
            cpu_permille: 1_001,
            memory_permille: 100,
            gpu_permille: None,
            observed_at_ms: 44_000,
        };
        assert!(project_host_control_observation("aspen3", &bad_pressure).is_err());
        Ok(())
    }
}
