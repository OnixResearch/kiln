//! Parsers for compute autoscaler plan and apply commands.

const DEFAULT_TARGET_QUEUE_PER_WORKER: u32 = 1;
const DEFAULT_SCALE_UP_COOLDOWN_MS: u64 = 60_000;
const DEFAULT_SCALE_DOWN_COOLDOWN_MS: u64 = 300_000;
const DEFAULT_MAX_SCALE_STEP: u32 = 4;

pub(in crate::service::cmd) fn parse_scale_request(
    arguments: &[String],
    path: &str,
) -> Result<super::super::args::ParsedRequest, super::super::args::Usage> {
    let parsed = super::super::args::flags(
        arguments,
        &[
            "--pool",
            "--provider",
            "--min",
            "--max",
            "--queue",
            "--active",
            "--idle",
        ],
        &[
            "--draining",
            "--pressure",
            "--target-queue",
            "--max-step",
            "--up-cooldown-ms",
            "--down-cooldown-ms",
            "--unit-cost-cents",
            "--budget-cents",
            "--last-scale-ms",
            "--server",
        ],
    )?;
    let spec = build_scale_spec(&parsed)?;
    let observation = build_scale_observation(&parsed)?;
    Ok(super::super::args::ParsedRequest {
        server: parsed.get("--server").cloned(),
        method: "POST",
        path: path.to_owned(),
        body: Some(serde_json::json!({
            "spec": spec,
            "observation": observation,
        })),
    })
}

fn build_scale_spec(
    parsed: &super::super::args::Flags,
) -> Result<serde_json::Value, super::super::args::Usage> {
    let pool_id = super::super::args::required(parsed, "--pool")?;
    if pool_id.is_empty()
        || pool_id.len() > kiln_fleet_core::autoscaler::MAX_POOL_ID_BYTES
        || !pool_id.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(super::super::args::Usage(
            "--pool must be a bounded non-empty ASCII token".into(),
        ));
    }
    let provider = super::super::args::required(parsed, "--provider")?;
    if !matches!(
        provider.as_str(),
        "micro_vm_pool" | "cloud_api" | "bare_metal_wake" | "slurm" | "dry_run"
    ) {
        return Err(super::super::args::Usage(
            "--provider must be micro_vm_pool, cloud_api, bare_metal_wake, slurm, or dry_run"
                .into(),
        ));
    }
    let min_workers = super::super::args::u32_flag(parsed, "--min")?;
    let max_workers = super::super::args::u32_flag(parsed, "--max")?;
    if max_workers > kiln_fleet_core::autoscaler::MAX_POOL_WORKERS || min_workers > max_workers {
        return Err(super::super::args::Usage(format!(
            "--min must be <= --max and --max must not exceed {}",
            kiln_fleet_core::autoscaler::MAX_POOL_WORKERS
        )));
    }
    let target_queue_per_worker = parse_bounded_u32_flag(
        parsed,
        "--target-queue",
        DEFAULT_TARGET_QUEUE_PER_WORKER,
        None,
    )?;
    let max_scale_step = parse_bounded_u32_flag(
        parsed,
        "--max-step",
        DEFAULT_MAX_SCALE_STEP,
        Some(kiln_fleet_core::autoscaler::MAX_SCALE_STEP),
    )?;
    let scale_up_cooldown_ms =
        parse_cooldown(parsed, "--up-cooldown-ms", DEFAULT_SCALE_UP_COOLDOWN_MS)?;
    let scale_down_cooldown_ms =
        parse_cooldown(parsed, "--down-cooldown-ms", DEFAULT_SCALE_DOWN_COOLDOWN_MS)?;
    let unit_cost_cents_per_hour = if parsed.contains_key("--unit-cost-cents") {
        super::super::args::number(parsed, "--unit-cost-cents")?
    } else {
        0
    };
    let max_hourly_budget_cents = parse_hourly_budget(parsed)?;
    Ok(serde_json::json!({
        "pool_id": pool_id,
        "provider": provider,
        "min_workers": min_workers,
        "max_workers": max_workers,
        "target_queue_per_worker": target_queue_per_worker,
        "scale_up_cooldown_ms": scale_up_cooldown_ms,
        "scale_down_cooldown_ms": scale_down_cooldown_ms,
        "max_scale_step": max_scale_step,
        "unit_cost_cents_per_hour": unit_cost_cents_per_hour,
        "max_hourly_budget_cents": max_hourly_budget_cents,
    }))
}

fn parse_bounded_u32_flag(
    parsed: &super::super::args::Flags,
    flag: &str,
    default: u32,
    max: Option<u32>,
) -> Result<u32, super::super::args::Usage> {
    if !parsed.contains_key(flag) {
        return Ok(default);
    }
    let value = super::super::args::u32_flag(parsed, flag)?;
    match max {
        Some(limit) if value == 0 || value > limit => Err(super::super::args::Usage(format!(
            "{flag} must be between 1 and {limit}"
        ))),
        None if value == 0 => Err(super::super::args::Usage(format!(
            "{flag} must be at least 1"
        ))),
        _ => Ok(value),
    }
}

fn parse_cooldown(
    parsed: &super::super::args::Flags,
    flag: &str,
    default_ms: u64,
) -> Result<u64, super::super::args::Usage> {
    if parsed.contains_key(flag) {
        let value = super::super::args::number(parsed, flag)?;
        if !(kiln_fleet_core::autoscaler::MIN_COOLDOWN_MS
            ..=kiln_fleet_core::autoscaler::MAX_COOLDOWN_MS)
            .contains(&value)
        {
            return Err(super::super::args::Usage(format!(
                "{flag} must be between {} and {}",
                kiln_fleet_core::autoscaler::MIN_COOLDOWN_MS,
                kiln_fleet_core::autoscaler::MAX_COOLDOWN_MS
            )));
        }
        Ok(value)
    } else {
        Ok(default_ms)
    }
}

fn parse_hourly_budget(
    parsed: &super::super::args::Flags,
) -> Result<u64, super::super::args::Usage> {
    if parsed.contains_key("--budget-cents") {
        let value = super::super::args::number(parsed, "--budget-cents")?;
        if value > kiln_fleet_core::autoscaler::MAX_HOURLY_BUDGET_CENTS {
            return Err(super::super::args::Usage(format!(
                "--budget-cents must not exceed {}",
                kiln_fleet_core::autoscaler::MAX_HOURLY_BUDGET_CENTS
            )));
        }
        Ok(value)
    } else {
        Ok(0)
    }
}

fn build_scale_observation(
    parsed: &super::super::args::Flags,
) -> Result<serde_json::Value, super::super::args::Usage> {
    let queue_depth = super::super::args::u32_flag(parsed, "--queue")?;
    let active_workers = super::super::args::u32_flag(parsed, "--active")?;
    let idle_workers = super::super::args::u32_flag(parsed, "--idle")?;
    if active_workers.checked_add(idle_workers).is_none() {
        return Err(super::super::args::Usage(
            "--active + --idle overflows u32".into(),
        ));
    }
    let draining_workers = if parsed.contains_key("--draining") {
        super::super::args::u32_flag(parsed, "--draining")?
    } else {
        0
    };
    let pressure_permille = if parsed.contains_key("--pressure") {
        let raw = super::super::args::number(parsed, "--pressure")?;
        let limit = kiln_fleet_core::autoscaler::MAX_PRESSURE_PERMILLE;
        let pressure = u16::try_from(raw)
            .map_err(|_| super::super::args::Usage(format!("--pressure must be 0..={limit}")))?;
        if pressure > limit {
            return Err(super::super::args::Usage(format!(
                "--pressure must be 0..={limit}"
            )));
        }
        pressure
    } else {
        0
    };
    let mut observation = serde_json::json!({
        "queue_depth": queue_depth,
        "active_workers": active_workers,
        "idle_workers": idle_workers,
        "draining_workers": draining_workers,
        "pressure_permille": pressure_permille,
    });
    if parsed.contains_key("--last-scale-ms") {
        let last_ms = super::super::args::number(parsed, "--last-scale-ms")?;
        if let Some(object) = observation.as_object_mut() {
            object.insert("last_scale_ms".into(), serde_json::json!(last_ms));
        }
    }
    Ok(observation)
}
