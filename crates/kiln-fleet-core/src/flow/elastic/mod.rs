//! Pure dynamic compute autoscaling planner (`no_std + alloc`).
//!
//! Computes deterministic scale-up, scale-down, hold, cooldown, and budget-cap
//! decisions over pool specifications and live queue/worker observations.
//! Shells own provisioner transport, clocks, and worker lifecycle persistence.

mod decide;
#[cfg(test)]
mod tests;

pub use decide::plan_compute_scale;

/// Hard upper bound on workers permitted in any autoscaled compute pool.
pub const MAX_POOL_WORKERS: u32 = 256;

/// Hard upper bound on workers added or removed in a single scaling step.
pub const MAX_SCALE_STEP: u32 = 32;

/// Minimum allowed cooldown window between scaling actions, in milliseconds.
pub const MIN_COOLDOWN_MS: u64 = 10_000;

/// Maximum allowed cooldown window between scaling actions, in milliseconds.
pub const MAX_COOLDOWN_MS: u64 = 3_600_000;

/// Hard upper bound on configurable hourly compute budget, in US cents.
pub const MAX_HOURLY_BUDGET_CENTS: u64 = 10_000_000;

/// Maximum valid resource pressure ratio in permille (`1000` = 100.0%).
pub const MAX_PRESSURE_PERMILLE: u16 = 1_000;

/// Pressure threshold in permille at or above which one headroom worker is added.
pub const HIGH_PRESSURE_HEADROOM_PERMILLE: u16 = 850;

/// Maximum ASCII byte length accepted for a compute pool identifier.
pub const MAX_POOL_ID_BYTES: usize = 128;

/// Execution backend category for an autoscaled compute pool.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ComputeProviderKind {
    MicroVmPool,
    CloudApi,
    BareMetalWake,
    Slurm,
    DryRun,
}

/// Declarative autoscaling bounds, cadence, and budget specification for a pool.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AutoscalePoolSpec {
    pub pool_id: alloc::string::String,
    pub provider: ComputeProviderKind,
    pub min_workers: u32,
    pub max_workers: u32,
    pub target_queue_per_worker: u32,
    pub scale_up_cooldown_ms: u64,
    pub scale_down_cooldown_ms: u64,
    pub max_scale_step: u32,
    pub unit_cost_cents_per_hour: u64,
    pub max_hourly_budget_cents: u64,
}

/// Point-in-time queue and worker capacity snapshot for a compute pool.
///
/// `active_workers` (busy) and `idle_workers` (available) are disjoint counts
/// of live usable capacity (`current_workers = active_workers + idle_workers`),
/// while `draining_workers` tracks workers already terminating.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AutoscaleObservation {
    pub queue_depth: u32,
    pub active_workers: u32,
    pub idle_workers: u32,
    pub draining_workers: u32,
    pub pressure_permille: u16,
    pub now_ms: u64,
    pub last_scale_ms: Option<u64>,
}

/// Pure scaling decision produced by [`plan_compute_scale`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AutoscaleDecision {
    ScaleUp {
        pool_id: alloc::string::String,
        delta: u32,
        current_workers: u32,
        target_workers: u32,
        estimated_hourly_cents: u64,
        reason: alloc::string::String,
    },
    ScaleDown {
        pool_id: alloc::string::String,
        delta: u32,
        current_workers: u32,
        target_workers: u32,
        estimated_hourly_cents: u64,
        reason: alloc::string::String,
    },
    Hold {
        pool_id: alloc::string::String,
        current_workers: u32,
        reason: alloc::string::String,
    },
    CooldownActive {
        pool_id: alloc::string::String,
        retry_after_ms: u64,
        reason: alloc::string::String,
    },
    BudgetCapped {
        pool_id: alloc::string::String,
        current_workers: u32,
        max_affordable_workers: u32,
        max_hourly_budget_cents: u64,
        reason: alloc::string::String,
    },
}

/// Validate an [`AutoscalePoolSpec`] against all named limits and invariants.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if `pool_id` is invalid, worker bounds violate
/// `min_workers <= max_workers <= MAX_POOL_WORKERS`, `target_queue_per_worker`
/// is zero, `max_scale_step` is outside `1..=MAX_SCALE_STEP`, either cooldown
/// lies outside `MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS`, or `max_hourly_budget_cents`
/// exceeds [`MAX_HOURLY_BUDGET_CENTS`].
pub fn validate_autoscale_spec(spec: &AutoscalePoolSpec) -> Result<(), crate::types::Diagnostic> {
    if !crate::support::bounded_token(&spec.pool_id, MAX_POOL_ID_BYTES) {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "pool_id",
            "pool_id must be a bounded non-empty ASCII token",
        ));
    }
    if spec.max_workers > MAX_POOL_WORKERS {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "max_workers",
            "max_workers exceeds MAX_POOL_WORKERS",
        ));
    }
    if spec.min_workers > spec.max_workers {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "min_workers",
            "min_workers must not exceed max_workers",
        ));
    }
    if spec.target_queue_per_worker == 0 {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "target_queue_per_worker",
            "target_queue_per_worker must be at least 1",
        ));
    }
    if spec.max_scale_step == 0 || spec.max_scale_step > MAX_SCALE_STEP {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "max_scale_step",
            "max_scale_step must lie within 1..=MAX_SCALE_STEP",
        ));
    }
    if !(MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS).contains(&spec.scale_up_cooldown_ms) {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "scale_up_cooldown_ms",
            "scale_up_cooldown_ms must lie within MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS",
        ));
    }
    if !(MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS).contains(&spec.scale_down_cooldown_ms) {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "scale_down_cooldown_ms",
            "scale_down_cooldown_ms must lie within MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS",
        ));
    }
    if spec.max_hourly_budget_cents > MAX_HOURLY_BUDGET_CENTS {
        return Err(crate::support::refusal(
            "autoscaler_invalid_spec",
            "max_hourly_budget_cents",
            "max_hourly_budget_cents exceeds MAX_HOURLY_BUDGET_CENTS",
        ));
    }
    Ok(())
}
