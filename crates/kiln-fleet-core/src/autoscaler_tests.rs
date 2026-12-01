use alloc::string::String;

use super::*;

fn sample_spec() -> AutoscalePoolSpec {
    AutoscalePoolSpec {
        pool_id: String::from("pool-microvm-a"),
        provider: ComputeProviderKind::MicroVmPool,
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

fn sample_obs() -> AutoscaleObservation {
    AutoscaleObservation {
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
    assert_eq!(MAX_POOL_WORKERS, 256);
    assert_eq!(MAX_SCALE_STEP, 32);
    assert_eq!(MIN_COOLDOWN_MS, 10_000);
    assert_eq!(MAX_COOLDOWN_MS, 3_600_000);
    assert_eq!(MAX_HOURLY_BUDGET_CENTS, 10_000_000);
}

#[test]
fn scales_up_from_queue_depth_and_respects_max_scale_step() -> Result<(), Diagnostic> {
    let spec = sample_spec();
    // queue_depth = 15, target = 2 -> ceil(15/2) = 8 desired; current = 1 -> raw_delta = 7, capped at max_scale_step = 4.
    let obs = AutoscaleObservation {
        queue_depth: 15,
        active_workers: 1,
        idle_workers: 0,
        draining_workers: 1,
        pressure_permille: 400,
        now_ms: 500_000,
        last_scale_ms: Some(400_000),
    };

    let decision = plan_compute_scale(&spec, &obs)?;
    assert!(matches!(
        decision,
        AutoscaleDecision::ScaleUp {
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
fn high_pressure_adds_headroom_worker_and_clamps_to_max_workers() -> Result<(), Diagnostic> {
    let spec = sample_spec();
    // queue_depth = 4 -> 2 workers needed; current = 2; pressure = 850 -> headroom bump to 3.
    let obs = AutoscaleObservation {
        queue_depth: 4,
        active_workers: 2,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: HIGH_PRESSURE_HEADROOM_PERMILLE,
        now_ms: 500_000,
        last_scale_ms: None,
    };
    let decision = plan_compute_scale(&spec, &obs)?;
    assert!(matches!(
        decision,
        AutoscaleDecision::ScaleUp {
            delta: 1,
            current_workers: 2,
            target_workers: 3,
            estimated_hourly_cents: 150,
            ..
        }
    ));

    // At max_workers, even high pressure holds cleanly.
    let at_max = AutoscaleObservation {
        queue_depth: 100,
        active_workers: 16,
        idle_workers: 0,
        draining_workers: 0,
        pressure_permille: 1_000,
        now_ms: 500_000,
        last_scale_ms: None,
    };
    assert!(matches!(
        plan_compute_scale(&spec, &at_max)?,
        AutoscaleDecision::Hold {
            current_workers: 16,
            ..
        }
    ));
    Ok(())
}

#[test]
fn enforces_hourly_budget_cap_both_hard_and_partial() -> Result<(), Diagnostic> {
    let mut spec = sample_spec();
    // Budget allows 3 workers (150 / 50 = 3).
    spec.max_hourly_budget_cents = 150;

    // Currently at 3 workers, want 8 -> BudgetCapped.
    let at_budget = AutoscaleObservation {
        queue_depth: 16,
        active_workers: 3,
        idle_workers: 0,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &at_budget)?,
        AutoscaleDecision::BudgetCapped {
            current_workers: 3,
            max_affordable_workers: 3,
            max_hourly_budget_cents: 150,
            ..
        }
    ));

    // Currently at 1 worker, want 8, budget caps target to 3 (delta = 2).
    let partial_budget = AutoscaleObservation {
        queue_depth: 16,
        active_workers: 1,
        idle_workers: 0,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &partial_budget)?,
        AutoscaleDecision::ScaleUp {
            delta: 2,
            current_workers: 1,
            target_workers: 3,
            estimated_hourly_cents: 150,
            ..
        }
    ));

    // Zero unit cost (e.g. DryRun / owned hardware) is never budget-capped.
    let mut free_spec = sample_spec();
    free_spec.provider = ComputeProviderKind::DryRun;
    free_spec.unit_cost_cents_per_hour = 0;
    free_spec.max_hourly_budget_cents = 0;
    assert!(matches!(
        plan_compute_scale(&free_spec, &partial_budget)?,
        AutoscaleDecision::ScaleUp {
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
-> Result<(), Diagnostic> {
    let mut spec = sample_spec();
    spec.min_workers = 2;

    // Non-zero queue depth blocks scale-down even when idle workers exist.
    let non_empty_queue = AutoscaleObservation {
        queue_depth: 1,
        active_workers: 1,
        idle_workers: 4,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &non_empty_queue)?,
        AutoscaleDecision::Hold {
            current_workers: 5,
            ..
        }
    ));

    // Queue empty, but zero idle workers (all busy) -> NEVER kills busy workers.
    let all_busy = AutoscaleObservation {
        queue_depth: 0,
        active_workers: 5,
        idle_workers: 0,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &all_busy)?,
        AutoscaleDecision::Hold {
            current_workers: 5,
            ..
        }
    ));

    // Queue empty, 3 active + 1 idle = 4 current, min = 2 -> only 1 idle worker removed (target = 3).
    let partial_idle = AutoscaleObservation {
        queue_depth: 0,
        active_workers: 3,
        idle_workers: 1,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &partial_idle)?,
        AutoscaleDecision::ScaleDown {
            delta: 1,
            current_workers: 4,
            target_workers: 3,
            estimated_hourly_cents: 150,
            ..
        }
    ));

    // Queue empty, 0 active + 5 idle = 5 current, min = 2 -> removes 3 idle workers (target = 2 == min_workers).
    let respects_min = AutoscaleObservation {
        queue_depth: 0,
        active_workers: 0,
        idle_workers: 5,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &respects_min)?,
        AutoscaleDecision::ScaleDown {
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
fn enforces_scale_up_and_scale_down_cooldowns() -> Result<(), Diagnostic> {
    let spec = sample_spec();

    // Scale-up cooldown is 30_000ms: last=480_000, now=500_000 -> retry_after=10_000.
    let scale_up_cooling = AutoscaleObservation {
        queue_depth: 10,
        active_workers: 1,
        idle_workers: 0,
        now_ms: 500_000,
        last_scale_ms: Some(480_000),
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &scale_up_cooling)?,
        AutoscaleDecision::CooldownActive {
            retry_after_ms: 10_000,
            ..
        }
    ));

    // Exact scale-up boundary (510_000) permits scaling.
    let scale_up_ready = AutoscaleObservation {
        now_ms: 510_000,
        ..scale_up_cooling
    };
    assert!(matches!(
        plan_compute_scale(&spec, &scale_up_ready)?,
        AutoscaleDecision::ScaleUp { .. }
    ));

    // Scale-down cooldown is 60_000ms: last=480_000, now=520_000 -> retry_after=20_000.
    let scale_down_cooling = AutoscaleObservation {
        queue_depth: 0,
        active_workers: 0,
        idle_workers: 4,
        now_ms: 520_000,
        last_scale_ms: Some(480_000),
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&spec, &scale_down_cooling)?,
        AutoscaleDecision::CooldownActive {
            retry_after_ms: 20_000,
            ..
        }
    ));

    // Exact scale-down boundary (540_000) permits scaling down.
    let scale_down_ready = AutoscaleObservation {
        now_ms: 540_000,
        ..scale_down_cooling
    };
    assert!(matches!(
        plan_compute_scale(&spec, &scale_down_ready)?,
        AutoscaleDecision::ScaleDown {
            delta: 3,
            target_workers: 1,
            ..
        }
    ));
    Ok(())
}

#[test]
fn rejects_invalid_specs_and_observations() {
    let mut bad_pool_id = sample_spec();
    bad_pool_id.pool_id = String::new();
    assert!(matches!(
        validate_autoscale_spec(&bad_pool_id),
        Err(ref d) if d.field == "pool_id"
    ));

    let mut bad_min_max = sample_spec();
    bad_min_max.min_workers = 10;
    bad_min_max.max_workers = 8;
    assert!(matches!(
        validate_autoscale_spec(&bad_min_max),
        Err(ref d) if d.field == "min_workers"
    ));

    let mut over_max_workers = sample_spec();
    over_max_workers.max_workers = MAX_POOL_WORKERS + 1;
    assert!(matches!(
        validate_autoscale_spec(&over_max_workers),
        Err(ref d) if d.field == "max_workers"
    ));

    let mut zero_target = sample_spec();
    zero_target.target_queue_per_worker = 0;
    assert!(matches!(
        validate_autoscale_spec(&zero_target),
        Err(ref d) if d.field == "target_queue_per_worker"
    ));

    let mut zero_step = sample_spec();
    zero_step.max_scale_step = 0;
    assert!(matches!(
        validate_autoscale_spec(&zero_step),
        Err(ref d) if d.field == "max_scale_step"
    ));

    let mut over_step = sample_spec();
    over_step.max_scale_step = MAX_SCALE_STEP + 1;
    assert!(matches!(
        validate_autoscale_spec(&over_step),
        Err(ref d) if d.field == "max_scale_step"
    ));

    let mut low_up_cooldown = sample_spec();
    low_up_cooldown.scale_up_cooldown_ms = MIN_COOLDOWN_MS - 1;
    assert!(matches!(
        validate_autoscale_spec(&low_up_cooldown),
        Err(ref d) if d.field == "scale_up_cooldown_ms"
    ));

    let mut high_down_cooldown = sample_spec();
    high_down_cooldown.scale_down_cooldown_ms = MAX_COOLDOWN_MS + 1;
    assert!(matches!(
        validate_autoscale_spec(&high_down_cooldown),
        Err(ref d) if d.field == "scale_down_cooldown_ms"
    ));

    let mut over_budget = sample_spec();
    over_budget.max_hourly_budget_cents = MAX_HOURLY_BUDGET_CENTS + 1;
    assert!(matches!(
        validate_autoscale_spec(&over_budget),
        Err(ref d) if d.field == "max_hourly_budget_cents"
    ));

    let bad_pressure = AutoscaleObservation {
        pressure_permille: MAX_PRESSURE_PERMILLE + 1,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&sample_spec(), &bad_pressure),
        Err(ref d) if d.field == "pressure_permille"
    ));

    let overflow_workers = AutoscaleObservation {
        active_workers: u32::MAX,
        idle_workers: 1,
        ..sample_obs()
    };
    assert!(matches!(
        plan_compute_scale(&sample_spec(), &overflow_workers),
        Err(ref d) if d.field == "active_workers"
    ));
}

#[test]
fn serde_round_trip_preserves_tagged_decisions_and_providers() -> Result<(), serde_json::Error> {
    let spec = AutoscalePoolSpec {
        provider: ComputeProviderKind::CloudApi,
        ..sample_spec()
    };
    let spec_json = serde_json::to_string(&spec)?;
    assert!(spec_json.contains("\"provider\":\"cloud_api\""));
    let decoded_spec: AutoscalePoolSpec = serde_json::from_str(&spec_json)?;
    assert_eq!(decoded_spec, spec);

    let slurm_spec = AutoscalePoolSpec {
        pool_id: String::from("pool-slurm-gpu"),
        provider: ComputeProviderKind::Slurm,
        ..sample_spec()
    };
    let slurm_json = serde_json::to_string(&slurm_spec)?;
    assert!(slurm_json.contains("\"provider\":\"slurm\""));
    let decoded_slurm: AutoscalePoolSpec = serde_json::from_str(&slurm_json)?;
    assert_eq!(decoded_slurm, slurm_spec);
    assert!(serde_json::from_str::<ComputeProviderKind>("\"unknown_provider\"").is_err());

    let decision = AutoscaleDecision::ScaleUp {
        pool_id: String::from("pool-microvm-a"),
        delta: 2,
        current_workers: 1,
        target_workers: 3,
        estimated_hourly_cents: 150,
        reason: String::from("queue demand"),
    };
    let decision_json = serde_json::to_string(&decision)?;
    assert!(decision_json.contains("\"action\":\"scale_up\""));
    let decoded_decision: AutoscaleDecision = serde_json::from_str(&decision_json)?;
    assert_eq!(decoded_decision, decision);
    Ok(())
}
