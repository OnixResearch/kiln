/// Plan a deterministic scaling decision for `spec` given live `obs`.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if `spec` fails [`super::validate_autoscale_spec`],
/// `obs.pressure_permille > MAX_PRESSURE_PERMILLE`, or `active_workers + idle_workers`
/// overflows `u32`.
pub fn plan_compute_scale(
    spec: &super::AutoscalePoolSpec,
    obs: &super::AutoscaleObservation,
) -> Result<super::AutoscaleDecision, crate::types::Diagnostic> {
    super::validate_autoscale_spec(spec)?;

    if obs.pressure_permille > super::MAX_PRESSURE_PERMILLE {
        return Err(crate::support::refusal(
            "autoscaler_invalid_observation",
            "pressure_permille",
            "pressure_permille must not exceed 1000",
        ));
    }

    let current_workers = obs
        .active_workers
        .checked_add(obs.idle_workers)
        .ok_or_else(|| {
            crate::support::refusal(
                "autoscaler_invalid_observation",
                "active_workers",
                "active_workers + idle_workers overflows u32",
            )
        })?;

    let queue_workers = obs.queue_depth.div_ceil(spec.target_queue_per_worker);
    let is_high_pressure = obs.pressure_permille >= super::HIGH_PRESSURE_HEADROOM_PERMILLE;
    let raw_desired = if is_high_pressure {
        queue_workers.max(current_workers).saturating_add(1)
    } else {
        queue_workers
    };
    let clamped_desired = raw_desired.clamp(spec.min_workers, spec.max_workers);

    if clamped_desired > current_workers {
        return Ok(plan_scale_up(
            spec,
            obs,
            current_workers,
            clamped_desired,
            is_high_pressure,
        ));
    }
    if clamped_desired < current_workers {
        return Ok(plan_scale_down(spec, obs, current_workers, clamped_desired));
    }

    Ok(super::AutoscaleDecision::Hold {
        pool_id: spec.pool_id.clone(),
        current_workers,
        reason: alloc::format!(
            "holding at {current_workers} workers (queue_depth={}, pressure={} permille)",
            obs.queue_depth,
            obs.pressure_permille
        ),
    })
}

fn cooldown_remaining_ms(now_ms: u64, last_scale_ms: u64, cooldown_ms: u64) -> Option<u64> {
    let deadline = u128::from(last_scale_ms).saturating_add(u128::from(cooldown_ms));
    let now = u128::from(now_ms);
    if now < deadline {
        Some(u64::try_from(deadline.saturating_sub(now)).unwrap_or(u64::MAX))
    } else {
        None
    }
}

fn plan_scale_up(
    spec: &super::AutoscalePoolSpec,
    obs: &super::AutoscaleObservation,
    current_workers: u32,
    clamped_desired: u32,
    is_high_pressure: bool,
) -> super::AutoscaleDecision {
    let max_affordable_workers = spec
        .max_hourly_budget_cents
        .checked_div(spec.unit_cost_cents_per_hour)
        .map_or(spec.max_workers, |affordable| {
            u32::try_from(affordable).unwrap_or(spec.max_workers)
        });

    if spec.unit_cost_cents_per_hour > 0 && max_affordable_workers <= current_workers {
        return super::AutoscaleDecision::BudgetCapped {
            pool_id: spec.pool_id.clone(),
            current_workers,
            max_affordable_workers,
            max_hourly_budget_cents: spec.max_hourly_budget_cents,
            reason: alloc::format!(
                "desired {clamped_desired} workers exceeds hourly budget ceiling ({max_affordable_workers} affordable at {} cents/hr within {} cents/hr)",
                spec.unit_cost_cents_per_hour,
                spec.max_hourly_budget_cents
            ),
        };
    }

    if let Some(last_scale_ms) = obs.last_scale_ms
        && let Some(retry_after_ms) =
            cooldown_remaining_ms(obs.now_ms, last_scale_ms, spec.scale_up_cooldown_ms)
    {
        return super::AutoscaleDecision::CooldownActive {
            pool_id: spec.pool_id.clone(),
            retry_after_ms,
            reason: alloc::format!(
                "scale-up cooldown active ({retry_after_ms}ms remaining before scaling from {current_workers} toward {clamped_desired})"
            ),
        };
    }

    let budget_limited_desired = clamped_desired.min(max_affordable_workers);
    let raw_delta = budget_limited_desired.saturating_sub(current_workers);
    let delta = raw_delta.min(spec.max_scale_step);
    let target_workers = current_workers.saturating_add(delta);
    let estimated_hourly_cents =
        u64::from(target_workers).saturating_mul(spec.unit_cost_cents_per_hour);
    let reason = if is_high_pressure {
        alloc::format!(
            "scaling up by {delta} to {target_workers} workers (queue_depth={}, pressure={} permille >= {})",
            obs.queue_depth,
            obs.pressure_permille,
            super::HIGH_PRESSURE_HEADROOM_PERMILLE
        )
    } else {
        alloc::format!(
            "scaling up by {delta} to {target_workers} workers (queue_depth={}, target_queue_per_worker={})",
            obs.queue_depth,
            spec.target_queue_per_worker
        )
    };

    super::AutoscaleDecision::ScaleUp {
        pool_id: spec.pool_id.clone(),
        delta,
        current_workers,
        target_workers,
        estimated_hourly_cents,
        reason,
    }
}

fn plan_scale_down(
    spec: &super::AutoscalePoolSpec,
    obs: &super::AutoscaleObservation,
    current_workers: u32,
    clamped_desired: u32,
) -> super::AutoscaleDecision {
    if obs.queue_depth > 0 {
        return super::AutoscaleDecision::Hold {
            pool_id: spec.pool_id.clone(),
            current_workers,
            reason: alloc::format!(
                "holding {current_workers} workers while queue_depth={} is non-zero",
                obs.queue_depth
            ),
        };
    }

    if obs.idle_workers == 0 {
        return super::AutoscaleDecision::Hold {
            pool_id: spec.pool_id.clone(),
            current_workers,
            reason: alloc::format!(
                "holding {current_workers} workers: no idle workers available for safe scale-down"
            ),
        };
    }

    if let Some(last_scale_ms) = obs.last_scale_ms
        && let Some(retry_after_ms) =
            cooldown_remaining_ms(obs.now_ms, last_scale_ms, spec.scale_down_cooldown_ms)
    {
        return super::AutoscaleDecision::CooldownActive {
            pool_id: spec.pool_id.clone(),
            retry_after_ms,
            reason: alloc::format!(
                "scale-down cooldown active ({retry_after_ms}ms remaining before scaling from {current_workers} toward {clamped_desired})"
            ),
        };
    }

    let wanted_reduction = current_workers.saturating_sub(clamped_desired);
    let delta = wanted_reduction
        .min(obs.idle_workers)
        .min(spec.max_scale_step);
    let target_workers = current_workers.saturating_sub(delta);
    let estimated_hourly_cents =
        u64::from(target_workers).saturating_mul(spec.unit_cost_cents_per_hour);

    super::AutoscaleDecision::ScaleDown {
        pool_id: spec.pool_id.clone(),
        delta,
        current_workers,
        target_workers,
        estimated_hourly_cents,
        reason: alloc::format!(
            "scaling down {delta} idle workers to {target_workers} (active={}, idle={}, min_workers={})",
            obs.active_workers,
            obs.idle_workers,
            spec.min_workers
        ),
    }
}
