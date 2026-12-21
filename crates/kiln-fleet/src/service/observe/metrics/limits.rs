//! Named bounds, cadence intervals, and probe script for host pressure telemetry.

/// Minimum interval between host resource probes (`15s`).
pub const PRESSURE_PROBE_INTERVAL_MS: u64 = 15_000;
/// Hard deadline for any single local GPU or remote SSH resource probe (`2s`).
pub const PRESSURE_PROBE_TIMEOUT_MS: u64 = 2_000;
/// Maximum stdout bytes accepted from a single host resource probe (`64 KiB`).
pub const MAX_PRESSURE_PROBE_BYTES: usize = 65_536;
/// Maximum age (`90s`) before a cached host pressure reading is evicted as stale.
pub const PRESSURE_STALE_TTL_MS: u64 = 90_000;
/// Maximum concurrent remote SSH probes spawned in one refresh cycle.
pub const MAX_PARALLEL_PROBES: usize = 16;
/// Maximum number of host pressure entries retained in memory by [`super::PressureCache`].
pub const MAX_CACHED_HOST_PRESSURES: u32 = 256;
/// High watermark percentage for bounded pressure-cache trimming.
pub const PRESSURE_CACHE_HIGH_WATERMARK_PCT: u32 = 90;
/// Low watermark percentage for bounded pressure-cache trimming.
pub const PRESSURE_CACHE_LOW_WATERMARK_PCT: u32 = 75;
/// Single global LRU shard so capacity bounds hold deterministically across all hosts.
pub(super) const PRESSURE_CACHE_SHARDS: u32 = 1;
pub(super) const PRESSURE_CACHE_MIN_ITEMS_PER_SHARD: u32 = 1;
pub(super) const HOST_PRESSURE_RESOURCE_ID: &str = "host-pressure";
pub(super) const HOST_PRESSURE_LINE_BUDGET: u32 = 1;
pub(super) const PRESSURE_CONTENDED_PERMILLE: u16 = 900;
/// Optional environment variable pointing to an immutable read-only remote
/// pressure probe helper (`<helper> <ssh_target>`).
pub const PRESSURE_HELPER_ENV: &str = "KILN_FLEET_PRESSURE_HELPER";
/// Optional environment variable overriding the local `molten.compute.offer.v1` JSON file path.
pub const LOCAL_COMPUTE_OFFER_PATH_ENV: &str = "KILN_COMPUTE_OFFER_PATH";
/// Default host path where Molten publishes `molten.compute.offer.v1` live accelerator offers.
pub(super) const DEFAULT_COMPUTE_OFFER_PATH: &str = "/run/molten/compute-offer.v1.json";

pub(super) const REMOTE_PROBE_SCRIPT: &str = "printf 'CPUS:%s\\n' \"$(nproc 2>/dev/null || echo 0)\"; \
printf 'LOADAVG:%s\\n' \"$(head -n 1 /proc/loadavg 2>/dev/null)\"; \
printf 'MEMINFO\\n'; \
grep -E '^(MemTotal|MemAvailable):' /proc/meminfo 2>/dev/null; \
printf 'GPU\\n'; \
command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits 2>/dev/null || true; \
if [ ! -L /run/molten/compute-offer.v1.json ] && [ -f /run/molten/compute-offer.v1.json ]; then printf 'COMPUTE_OFFER\\n'; head -c 65537 /run/molten/compute-offer.v1.json 2>/dev/null; printf '\\n'; fi";
