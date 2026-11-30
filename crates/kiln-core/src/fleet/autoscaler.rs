//! Pure dynamic compute autoscaling planner (`no_std + alloc`).
//!
//! Computes deterministic scale-up, scale-down, hold, cooldown, and budget-cap
//! decisions over pool specifications and live queue/worker observations.
//! Shells own provisioner transport, clocks, and worker lifecycle persistence.

use alloc::format;
use alloc::string::String;

use serde::{Deserialize, Serialize};

use super::{bounded_token, refusal};
use crate::types::Diagnostic;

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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputeProviderKind {
    MicroVmPool,
    CloudApi,
    BareMetalWake,
    DryRun,
}

/// Declarative autoscaling bounds, cadence, and budget specification for a pool.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AutoscalePoolSpec {
    pub pool_id: String,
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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum AutoscaleDecision {
    ScaleUp {
        pool_id: String,
        delta: u32,
        current_workers: u32,
        target_workers: u32,
        estimated_hourly_cents: u64,
        reason: String,
    },
    ScaleDown {
        pool_id: String,
        delta: u32,
        current_workers: u32,
        target_workers: u32,
        estimated_hourly_cents: u64,
        reason: String,
    },
    Hold {
        pool_id: String,
        current_workers: u32,
        reason: String,
    },
    CooldownActive {
        pool_id: String,
        retry_after_ms: u64,
        reason: String,
    },
    BudgetCapped {
        pool_id: String,
        current_workers: u32,
        max_affordable_workers: u32,
        max_hourly_budget_cents: u64,
        reason: String,
    },
}

/// Validate an [`AutoscalePoolSpec`] against all named limits and invariants.
///
/// # Errors
/// Returns a [`Diagnostic`] if `pool_id` is invalid, worker bounds violate
/// `min_workers <= max_workers <= MAX_POOL_WORKERS`, `target_queue_per_worker`
/// is zero, `max_scale_step` is outside `1..=MAX_SCALE_STEP`, either cooldown
/// lies outside `MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS`, or `max_hourly_budget_cents`
/// exceeds [`MAX_HOURLY_BUDGET_CENTS`].
pub fn validate_autoscale_spec(spec: &AutoscalePoolSpec) -> Result<(), Diagnostic> {
    if !bounded_token(&spec.pool_id, MAX_POOL_ID_BYTES) {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "pool_id",
            "pool_id must be a bounded non-empty ASCII token",
        ));
    }
    if spec.max_workers > MAX_POOL_WORKERS {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "max_workers",
            "max_workers exceeds MAX_POOL_WORKERS",
        ));
    }
    if spec.min_workers > spec.max_workers {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "min_workers",
            "min_workers must not exceed max_workers",
        ));
    }
    if spec.target_queue_per_worker == 0 {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "target_queue_per_worker",
            "target_queue_per_worker must be at least 1",
        ));
    }
    if spec.max_scale_step == 0 || spec.max_scale_step > MAX_SCALE_STEP {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "max_scale_step",
            "max_scale_step must lie within 1..=MAX_SCALE_STEP",
        ));
    }
    if !(MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS).contains(&spec.scale_up_cooldown_ms) {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "scale_up_cooldown_ms",
            "scale_up_cooldown_ms must lie within MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS",
        ));
    }
    if !(MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS).contains(&spec.scale_down_cooldown_ms) {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "scale_down_cooldown_ms",
            "scale_down_cooldown_ms must lie within MIN_COOLDOWN_MS..=MAX_COOLDOWN_MS",
        ));
    }
    if spec.max_hourly_budget_cents > MAX_HOURLY_BUDGET_CENTS {
        return Err(refusal(
            "autoscaler_invalid_spec",
            "max_hourly_budget_cents",
            "max_hourly_budget_cents exceeds MAX_HOURLY_BUDGET_CENTS",
        ));
    }
    Ok(())
}

/// Plan a deterministic scaling decision for `spec` given live `obs`.
///
/// Safety invariants:
/// - Desired workers = `ceil(queue_depth / target_queue_per_worker)`, with a
///   +1 headroom worker when `pressure_permille >= HIGH_PRESSURE_HEADROOM_PERMILLE`,
///   clamped to `min_workers..=max_workers`.
/// - Scale-up is capped by `max_hourly_budget_cents / unit_cost_cents_per_hour`
///   (when `unit_cost_cents_per_hour > 0`) and `max_scale_step`, and gated by
///   `scale_up_cooldown_ms`.
/// - Scale-down NEVER fires while `queue_depth > 0`, NEVER drops below
///   `min_workers`, ONLY removes `idle_workers` (never terminating busy
///   `active_workers`), is capped by `max_scale_step`, and is gated by
///   `scale_down_cooldown_ms`.
///
/// # Errors
/// Returns a [`Diagnostic`] if `spec` fails [`validate_autoscale_spec`],
/// `obs.pressure_permille > MAX_PRESSURE_PERMILLE`, or `active_workers + idle_workers`
/// overflows `u32`.
pub fn plan_compute_scale(
    spec: &AutoscalePoolSpec,
    obs: &AutoscaleObservation,
) -> Result<AutoscaleDecision, Diagnostic> {
    validate_autoscale_spec(spec)?;

    if obs.pressure_permille > MAX_PRESSURE_PERMILLE {
        return Err(refusal(
            "autoscaler_invalid_observation",
            "pressure_permille",
            "pressure_permille must not exceed 1000",
        ));
    }

    let current_workers = obs
        .active_workers
        .checked_add(obs.idle_workers)
        .ok_or_else(|| {
            refusal(
                "autoscaler_invalid_observation",
                "active_workers",
                "active_workers + idle_workers overflows u32",
            )
        })?;

    let queue_workers = obs.queue_depth.div_ceil(spec.target_queue_per_worker);
    let high_pressure = obs.pressure_permille >= HIGH_PRESSURE_HEADROOM_PERMILLE;
    let raw_desired = if high_pressure {
        queue_workers.max(current_workers).saturating_add(1)
    } else {
        queue_workers
    };
    let clamped_desired = raw_desired.clamp(spec.min_workers, spec.max_workers);

    if clamped_desired > current_workers {
        let max_affordable_workers = if spec.unit_cost_cents_per_hour == 0 {
            spec.max_workers
        } else {
            let affordable = spec.max_hourly_budget_cents / spec.unit_cost_cents_per_hour;
            u32::try_from(affordable).unwrap_or(u32::MAX)
        };

        if spec.unit_cost_cents_per_hour > 0 && max_affordable_workers <= current_workers {
            return Ok(AutoscaleDecision::BudgetCapped {
                pool_id: spec.pool_id.clone(),
                current_workers,
                max_affordable_workers,
                max_hourly_budget_cents: spec.max_hourly_budget_cents,
                reason: format!(
                    "desired {clamped_desired} workers exceeds hourly budget ceiling ({max_affordable_workers} affordable at {} cents/hr within {} cents/hr)",
                    spec.unit_cost_cents_per_hour, spec.max_hourly_budget_cents
                ),
            });
        }

        if let Some(last_scale_ms) = obs.last_scale_ms {
            let cooldown_until_ms = last_scale_ms.saturating_add(spec.scale_up_cooldown_ms);
            if obs.now_ms < cooldown_until_ms {
                let retry_after_ms = cooldown_until_ms.saturating_sub(obs.now_ms);
                return Ok(AutoscaleDecision::CooldownActive {
                    pool_id: spec.pool_id.clone(),
                    retry_after_ms,
                    reason: format!(
                        "scale-up cooldown active ({retry_after_ms}ms remaining before scaling from {current_workers} toward {clamped_desired})"
                    ),
                });
            }
        }

        let budget_limited_desired = clamped_desired.min(max_affordable_workers);
        let raw_delta = budget_limited_desired.saturating_sub(current_workers);
        let delta = raw_delta.min(spec.max_scale_step);
        let target_workers = current_workers.saturating_add(delta);
        let estimated_hourly_cents =
            u64::from(target_workers).saturating_mul(spec.unit_cost_cents_per_hour);
        let reason = if high_pressure {
            format!(
                "scaling up by {delta} to {target_workers} workers (queue_depth={}, pressure={} permille >= {HIGH_PRESSURE_HEADROOM_PERMILLE})",
                obs.queue_depth, obs.pressure_permille
            )
        } else {
            format!(
                "scaling up by {delta} to {target_workers} workers (queue_depth={}, target_queue_per_worker={})",
                obs.queue_depth, spec.target_queue_per_worker
            )
        };

        return Ok(AutoscaleDecision::ScaleUp {
            pool_id: spec.pool_id.clone(),
            delta,
            current_workers,
            target_workers,
            estimated_hourly_cents,
            reason,
        });
    }

    if clamped_desired < current_workers {
        if obs.queue_depth > 0 {
            return Ok(AutoscaleDecision::Hold {
                pool_id: spec.pool_id.clone(),
                current_workers,
                reason: format!(
                    "holding {current_workers} workers while queue_depth={} is non-zero",
                    obs.queue_depth
                ),
            });
        }

        if obs.idle_workers == 0 {
            return Ok(AutoscaleDecision::Hold {
                pool_id: spec.pool_id.clone(),
                current_workers,
                reason: format!(
                    "holding {current_workers} workers: no idle workers available for safe scale-down"
                ),
            });
        }

        if let Some(last_scale_ms) = obs.last_scale_ms {
            let cooldown_until_ms = last_scale_ms.saturating_add(spec.scale_down_cooldown_ms);
            if obs.now_ms < cooldown_until_ms {
                let retry_after_ms = cooldown_until_ms.saturating_sub(obs.now_ms);
                return Ok(AutoscaleDecision::CooldownActive {
                    pool_id: spec.pool_id.clone(),
                    retry_after_ms,
                    reason: format!(
                        "scale-down cooldown active ({retry_after_ms}ms remaining before scaling from {current_workers} toward {clamped_desired})"
                    ),
                });
            }
        }

        let wanted_reduction = current_workers.saturating_sub(clamped_desired);
        let delta = wanted_reduction
            .min(obs.idle_workers)
            .min(spec.max_scale_step);
        let target_workers = current_workers.saturating_sub(delta);
        let estimated_hourly_cents =
            u64::from(target_workers).saturating_mul(spec.unit_cost_cents_per_hour);

        return Ok(AutoscaleDecision::ScaleDown {
            pool_id: spec.pool_id.clone(),
            delta,
            current_workers,
            target_workers,
            estimated_hourly_cents,
            reason: format!(
                "scaling down {delta} idle workers to {target_workers} (active={}, idle={}, min_workers={})",
                obs.active_workers, obs.idle_workers, spec.min_workers
            ),
        });
    }

    Ok(AutoscaleDecision::Hold {
        pool_id: spec.pool_id.clone(),
        current_workers,
        reason: format!(
            "holding at {current_workers} workers (queue_depth={}, pressure={} permille)",
            obs.queue_depth, obs.pressure_permille
        ),
    })
}

#[cfg(test)]
#[path = "autoscaler_tests.rs"]
mod tests;
