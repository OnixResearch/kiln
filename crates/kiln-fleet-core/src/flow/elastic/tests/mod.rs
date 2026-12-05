mod validation;

pub(super) fn sample_spec() -> super::AutoscalePoolSpec {
    super::AutoscalePoolSpec {
        pool_id: alloc::string::String::from("pool-microvm-a"),
        provider: super::ComputeProviderKind::MicroVmPool,
        min_workers: 1,
        max_workers: 16,
        target_queue_per_worker: 2,
        scale_up_cooldown_ms: 30_000,
        scale_down_cooldown_ms: 60_000,
        max_scale_step: 4,
        unit_cost_cents_per_hour: 50,
        max_hourly_budget_cents: 1_000,
    }
}

pub(super) fn sample_obs() -> super::AutoscaleObservation {
    super::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 200,
        now_ms: 500_000,
        last_scale_ms: None,
    }
}

#[test]
fn named_constants_match_contract() {
    assert_eq!(super::MAX_POOL_WORKERS, 256);
    assert_eq!(super::MAX_SCALE_STEP, 32);
    assert_eq!(super::MIN_COOLDOWN_MS, 10_000);
    assert_eq!(super::MAX_COOLDOWN_MS, 3_600_000);
    assert_eq!(super::MAX_HOURLY_BUDGET_CENTS, 10_000_000);
}

#[test]
fn scales_up_from_queue_depth_and_respects_max_scale_step() -> Result<(), crate::types::Diagnostic>
{
    let spec = sample_spec();
    let obs = super::AutoscaleObservation {
        queue_depth: 15,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 1,
        pressure_permille: 400,
        now_ms: 500_000,
        last_scale_ms: Some(400_000),
    };

    let decision = super::plan_compute_scale(&spec, &obs)?;
    assert!(matches!(
        decision,
        super::AutoscaleDecision::ScaleUp {
            ref pool_id,
            delta: 4,
            current_workers: 1,
            target_workers: 5,
            estimated_hourly_cents: 250,
            ..
        } if pool_id == "pool-microvm-a"
    ));
    Ok(())
}

#[test]
fn high_pressure_adds_headroom_worker_and_clamps_to_max_workers()
-> Result<(), crate::types::Diagnostic> {
    let spec = sample_spec();
    let obs = super::AutoscaleObservation {
        queue_depth: 4,
        active_workers: 2,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: super::HIGH_PRESSURE_HEADROOM_PERMILLE,
        now_ms: 500_000,
        last_scale_ms: None,
    };
    let decision = super::plan_compute_scale(&spec, &obs)?;
    assert!(matches!(
        decision,
        super::AutoscaleDecision::ScaleUp {
            delta: 1,
            current_workers: 2,
            target_workers: 3,
            estimated_hourly_cents: 150,
            ..
        }
    ));

    let at_max = super::AutoscaleObservation {
        queue_depth: 100,
        active_workers: 16,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 1_000,
        now_ms: 500_000,
        last_scale_ms: None,
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &at_max)?,
        super::AutoscaleDecision::Hold {
            current_workers: 16,
            ..
        }
    ));
    Ok(())
}

#[test]
fn enforces_hourly_budget_cap_both_hard_and_partial() -> Result<(), crate::types::Diagnostic> {
    let mut spec = sample_spec();
    spec.max_hourly_budget_cents = 150;

    let at_budget = super::AutoscaleObservation {
        queue_depth: 16,
        active_workers: 3,
        idle_workers: 0,
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &at_budget)?,
        super::AutoscaleDecision::BudgetCapped {
            current_workers: 3,
            max_affordable_workers: 3,
            max_hourly_budget_cents: 150,
            ..
        }
    ));

    let partial_budget = super::AutoscaleObservation {
        queue_depth: 16,
        active_workers: 1,
        idle_workers: 0,
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &partial_budget)?,
        super::AutoscaleDecision::ScaleUp {
            delta: 2,
            current_workers: 1,
            target_workers: 3,
            estimated_hourly_cents: 150,
            ..
        }
    ));

    let mut free_spec = sample_spec();
    free_spec.provider = super::ComputeProviderKind::DryRun;
    free_spec.unit_cost_cents_per_hour = 0;
    free_spec.max_hourly_budget_cents = 0;
    assert!(matches!(
        super::plan_compute_scale(&free_spec, &partial_budget)?,
        super::AutoscaleDecision::ScaleUp {
            delta: 4,
            target_workers: 5,
            estimated_hourly_cents: 0,
            ..
        }
    ));
    Ok(())
}

#[test]
fn scale_down_never_runs_with_queue_never_kills_busy_and_respects_min_workers()
-> Result<(), crate::types::Diagnostic> {
    let mut spec = sample_spec();
    spec.min_workers = 2;

    let non_empty_queue = super::AutoscaleObservation {
        queue_depth: 1,
        active_workers: 1,
        idle_workers: 4,
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &non_empty_queue)?,
        super::AutoscaleDecision::Hold {
            current_workers: 5,
            ..
        }
    ));

    let all_busy = super::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 5,
        idle_workers: 0,
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &all_busy)?,
        super::AutoscaleDecision::Hold {
            current_workers: 5,
            ..
        }
    ));

    let partial_idle = super::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 3,
        idle_workers: 1,
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &partial_idle)?,
        super::AutoscaleDecision::ScaleDown {
            delta: 1,
            current_workers: 4,
            target_workers: 3,
            estimated_hourly_cents: 150,
            ..
        }
    ));

    let respects_min = super::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 0,
        idle_workers: 5,
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &respects_min)?,
        super::AutoscaleDecision::ScaleDown {
            delta: 3,
            current_workers: 5,
            target_workers: 2,
            estimated_hourly_cents: 100,
            ..
        }
    ));
    Ok(())
}

#[test]
fn chaos_regression_cooldown_not_bypassed_at_u64_max_clock_saturation()
-> Result<(), crate::types::Diagnostic> {
    let spec = sample_spec();

    // Scale-up cooldown must remain active when last_scale_ms == now_ms == u64::MAX.
    let up_obs = super::AutoscaleObservation {
        queue_depth: 20,
        active_workers: 2,
        idle_workers: 0,
        now_ms: u64::MAX,
        last_scale_ms: Some(u64::MAX),
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &up_obs)?,
        super::AutoscaleDecision::CooldownActive { retry_after_ms, .. }
            if retry_after_ms == spec.scale_up_cooldown_ms
    ));

    // Scale-down cooldown must remain active near u64::MAX too.
    let down_obs = super::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 0,
        idle_workers: 6,
        now_ms: u64::MAX - 5_000,
        last_scale_ms: Some(u64::MAX - 5_000),
        ..sample_obs()
    };
    assert!(matches!(
        super::plan_compute_scale(&spec, &down_obs)?,
        super::AutoscaleDecision::CooldownActive { retry_after_ms, .. }
            if retry_after_ms == spec.scale_down_cooldown_ms
    ));
    Ok(())
}
