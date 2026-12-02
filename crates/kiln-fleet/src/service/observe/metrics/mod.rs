//! Bounded host resource telemetry sampler (CPU, memory, optional GPU).
//!
//! Thin imperative shell: reads local `/proc` directly on the coordinator and
//! runs one bounded `ssh -o BatchMode=yes` probe for remote enrolled hosts,
//! delegating all parsing and validation to pure functions in
//! `kiln_adapter_herdr::placement`.

mod limits;
mod lru;
mod mapping;
mod poller;
mod runner;

#[cfg(test)]
mod tests;

pub use self::limits::{
    MAX_CACHED_HOST_PRESSURES, MAX_PARALLEL_PROBES, MAX_PRESSURE_PROBE_BYTES,
    PRESSURE_CACHE_HIGH_WATERMARK_PCT, PRESSURE_CACHE_LOW_WATERMARK_PCT, PRESSURE_HELPER_ENV,
    PRESSURE_PROBE_INTERVAL_MS, PRESSURE_PROBE_TIMEOUT_MS, PRESSURE_STALE_TTL_MS,
};
pub use self::lru::PressureCache;
pub use self::mapping::{
    HostControlObservation, project_host_control_observation, to_host_control_snapshot,
};
pub use self::poller::PressureSampler;
pub use self::runner::parse_combined_probe_output;
