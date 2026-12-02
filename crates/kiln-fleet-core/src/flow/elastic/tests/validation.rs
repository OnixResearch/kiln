#[test]
fn enforces_scale_up_and_scale_down_cooldowns() -> Result<(), crate::types::Diagnostic> {
    let spec = super::sample_spec();

    let scale_up_cooling = super::super::AutoscaleObservation {
        queue_depth: 10,
        active_workers: 1,
        idle_workers: 0,
        now_ms: 500_000,
        last_scale_ms: Some(480_000),
        ..super::sample_obs()
    };
    assert!(matches!(
        super::super::plan_compute_scale(&spec, &scale_up_cooling)?,
        super::super::AutoscaleDecision::CooldownActive {
            retry_after_ms: 10_000,
            ..
        }
    ));

    let scale_up_ready = super::super::AutoscaleObservation {
        now_ms: 510_000,
        ..scale_up_cooling
    };
    assert!(matches!(
        super::super::plan_compute_scale(&spec, &scale_up_ready)?,
        super::super::AutoscaleDecision::ScaleUp { .. }
    ));

    let scale_down_cooling = super::super::AutoscaleObservation {
        queue_depth: 0,
        active_workers: 0,
        idle_workers: 4,
        now_ms: 520_000,
        last_scale_ms: Some(480_000),
        ..super::sample_obs()
    };
    assert!(matches!(
        super::super::plan_compute_scale(&spec, &scale_down_cooling)?,
        super::super::AutoscaleDecision::CooldownActive {
            retry_after_ms: 20_000,
            ..
        }
    ));

    let scale_down_ready = super::super::AutoscaleObservation {
        now_ms: 540_000,
        ..scale_down_cooling
    };
    assert!(matches!(
        super::super::plan_compute_scale(&spec, &scale_down_ready)?,
        super::super::AutoscaleDecision::ScaleDown {
            delta: 3,
            target_workers: 1,
            ..
        }
    ));
    Ok(())
}

#[test]
fn rejects_invalid_pool_specs() {
    let mut bad_pool_id = super::sample_spec();
    bad_pool_id.pool_id = alloc::string::String::new();
    assert!(matches!(
        super::super::validate_autoscale_spec(&bad_pool_id),
        Err(ref d) if d.field == "pool_id"
    ));

    let mut bad_min_max = super::sample_spec();
    bad_min_max.min_workers = 10;
    bad_min_max.max_workers = 8;
    assert!(matches!(
        super::super::validate_autoscale_spec(&bad_min_max),
        Err(ref d) if d.field == "min_workers"
    ));

    let mut over_max_workers = super::sample_spec();
    over_max_workers.max_workers = super::super::MAX_POOL_WORKERS + 1;
    assert!(matches!(
        super::super::validate_autoscale_spec(&over_max_workers),
        Err(ref d) if d.field == "max_workers"
    ));

    let mut zero_target = super::sample_spec();
    zero_target.target_queue_per_worker = 0;
    assert!(matches!(
        super::super::validate_autoscale_spec(&zero_target),
        Err(ref d) if d.field == "target_queue_per_worker"
    ));

    let mut zero_step = super::sample_spec();
    zero_step.max_scale_step = 0;
    assert!(matches!(
        super::super::validate_autoscale_spec(&zero_step),
        Err(ref d) if d.field == "max_scale_step"
    ));

    let mut over_step = super::sample_spec();
    over_step.max_scale_step = super::super::MAX_SCALE_STEP + 1;
    assert!(matches!(
        super::super::validate_autoscale_spec(&over_step),
        Err(ref d) if d.field == "max_scale_step"
    ));
}

#[test]
fn rejects_invalid_cooldowns_budget_and_observations() {
    let mut low_up_cooldown = super::sample_spec();
    low_up_cooldown.scale_up_cooldown_ms = super::super::MIN_COOLDOWN_MS - 1;
    assert!(matches!(
        super::super::validate_autoscale_spec(&low_up_cooldown),
        Err(ref d) if d.field == "scale_up_cooldown_ms"
    ));

    let mut high_down_cooldown = super::sample_spec();
    high_down_cooldown.scale_down_cooldown_ms = super::super::MAX_COOLDOWN_MS + 1;
    assert!(matches!(
        super::super::validate_autoscale_spec(&high_down_cooldown),
        Err(ref d) if d.field == "scale_down_cooldown_ms"
    ));

    let mut over_budget = super::sample_spec();
    over_budget.max_hourly_budget_cents = super::super::MAX_HOURLY_BUDGET_CENTS + 1;
    assert!(matches!(
        super::super::validate_autoscale_spec(&over_budget),
        Err(ref d) if d.field == "max_hourly_budget_cents"
    ));

    let bad_pressure = super::super::AutoscaleObservation {
        pressure_permille: super::super::MAX_PRESSURE_PERMILLE + 1,
        ..super::sample_obs()
    };
    assert!(matches!(
        super::super::plan_compute_scale(&super::sample_spec(), &bad_pressure),
        Err(ref d) if d.field == "pressure_permille"
    ));

    let overflow_workers = super::super::AutoscaleObservation {
        active_workers: u32::MAX,
        idle_workers: 1,
        ..super::sample_obs()
    };
    assert!(matches!(
        super::super::plan_compute_scale(&super::sample_spec(), &overflow_workers),
        Err(ref d) if d.field == "active_workers"
    ));
}

#[test]
fn serde_round_trip_preserves_tagged_decisions_and_providers() -> Result<(), serde_json::Error> {
    let spec = super::super::AutoscalePoolSpec {
        provider: super::super::ComputeProviderKind::CloudApi,
        ..super::sample_spec()
    };
    let spec_json = serde_json::to_string(&spec)?;
    assert!(spec_json.contains("\"provider\":\"cloud_api\""));
    let decoded_spec: super::super::AutoscalePoolSpec = serde_json::from_str(&spec_json)?;
    assert_eq!(decoded_spec, spec);

    let slurm_spec = super::super::AutoscalePoolSpec {
        pool_id: alloc::string::String::from("pool-slurm-gpu"),
        provider: super::super::ComputeProviderKind::Slurm,
        ..super::sample_spec()
    };
    let slurm_json = serde_json::to_string(&slurm_spec)?;
    assert!(slurm_json.contains("\"provider\":\"slurm\""));
    let decoded_slurm: super::super::AutoscalePoolSpec = serde_json::from_str(&slurm_json)?;
    assert_eq!(decoded_slurm, slurm_spec);
    assert!(
        serde_json::from_str::<super::super::ComputeProviderKind>("\"unknown_provider\"").is_err()
    );

    let decision = super::super::AutoscaleDecision::ScaleUp {
        pool_id: alloc::string::String::from("pool-microvm-a"),
        delta: 2,
        current_workers: 1,
        target_workers: 3,
        estimated_hourly_cents: 150,
        reason: alloc::string::String::from("queue demand"),
    };
    let decision_json = serde_json::to_string(&decision)?;
    assert!(decision_json.contains("\"action\":\"scale_up\""));
    let decoded_decision: super::super::AutoscaleDecision = serde_json::from_str(&decision_json)?;
    assert_eq!(decoded_decision, decision);
    Ok(())
}
