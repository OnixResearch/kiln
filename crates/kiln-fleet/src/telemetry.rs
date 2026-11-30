//! Bounded host resource telemetry sampler (CPU, memory, optional GPU).
//!
//! Thin imperative shell: reads local `/proc` directly on the coordinator and
//! runs one bounded `ssh -o BatchMode=yes` probe for remote enrolled hosts,
//! delegating all parsing and validation to pure functions in
//! `kiln_adapter_herdr::placement`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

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
/// Optional environment variable pointing to an immutable read-only remote
/// pressure probe helper (`<helper> <ssh_target>`).
pub const PRESSURE_HELPER_ENV: &str = "KILN_FLEET_PRESSURE_HELPER";

const REMOTE_PROBE_SCRIPT: &str = "printf 'CPUS:%s\\n' \"$(nproc 2>/dev/null || echo 0)\"; \
printf 'LOADAVG:%s\\n' \"$(head -n 1 /proc/loadavg 2>/dev/null)\"; \
printf 'MEMINFO\\n'; \
grep -E '^(MemTotal|MemAvailable):' /proc/meminfo 2>/dev/null; \
printf 'GPU\\n'; \
command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits 2>/dev/null || true";

/// Throttled, non-blocking sampler holding the most recent pressure reading per machine.
///
/// Local `/proc` readings are sampled synchronously (sub-millisecond); remote
/// SSH probes run in parallel on a bounded background worker so an unreachable
/// peer never stalls the fleet dispatch loop.
#[derive(Debug)]
pub struct PressureSampler {
    enabled: bool,
    last_probe_ms: Option<u64>,
    cached: Arc<Mutex<BTreeMap<String, HostPressure>>>,
    remote_in_flight: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

impl Default for PressureSampler {
    fn default() -> Self {
        Self {
            enabled: true,
            last_probe_ms: None,
            cached: Arc::new(Mutex::new(BTreeMap::new())),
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
            if let Ok(mut cached) = self.cached.lock() {
                cached.clear();
            }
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
                    if let Ok(pressure) = probe_local(&path_env, &environment, now_ms)
                        && let Ok(mut cached) = self.cached.lock()
                    {
                        cached.insert(machine.label.clone(), pressure);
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

        // Evict stale readings and return a consistent snapshot.
        match self.cached.lock() {
            Ok(mut cached) => {
                cached.retain(|_, reading| {
                    now_ms.saturating_sub(reading.observed_at_ms) <= PRESSURE_STALE_TTL_MS
                });
                cached.clone()
            }
            Err(_) => BTreeMap::new(),
        }
    }
}

fn probe_remotes_parallel(
    remotes: &[HerdrMachine],
    path_env: &str,
    environment: &[(OsString, OsString)],
    now_ms: u64,
    cached: &Mutex<BTreeMap<String, HostPressure>>,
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
        if !cancelled.load(Ordering::Acquire)
            && let Ok(mut map) = cached.lock()
        {
            for (label, pressure) in updates {
                map.insert(label, pressure);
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
}
