//! Machine control, self-healing remediation, and pool autoscaling request builders.

pub(super) fn build_machine_pause(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let host = super::super::codec::valid_machine_label(&super::require_str(
        arguments,
        "kiln_machine_pause",
        "machine",
    )?)?;
    let mut body = serde_json::json!({
        "reason": super::require_str(arguments, "kiln_machine_pause", "reason")?,
    });
    if arguments.get("force").and_then(serde_json::Value::as_bool) == Some(true)
        && let Some(object) = body.as_object_mut()
    {
        object.insert("force".into(), serde_json::json!(true));
    }
    Ok(super::json_post(format!("/v1/machines/{host}/pause"), body))
}

pub(super) fn build_machine_resume(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let host = super::super::codec::valid_machine_label(&super::require_str(
        arguments,
        "kiln_machine_resume",
        "machine",
    )?)?;
    let is_forced = arguments.get("force").and_then(serde_json::Value::as_bool) == Some(true);
    let body = if is_forced {
        serde_json::json!({ "force": true })
    } else {
        serde_json::json!({})
    };
    Ok(super::json_post(
        format!("/v1/machines/{host}/resume"),
        body,
    ))
}

pub(super) fn build_machine_forget(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let host = super::super::codec::valid_machine_label(&super::require_str(
        arguments,
        "kiln_machine_forget",
        "machine",
    )?)?;
    Ok(super::json_post(
        format!("/v1/machines/{host}/forget"),
        serde_json::json!({}),
    ))
}

pub(super) fn build_remediate_plan(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let body = build_remediate_body("kiln_remediate_plan", arguments, true)?;
    Ok(super::json_post("/v1/remediate/plan".to_owned(), body))
}

pub(super) fn build_remediate_apply(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let body = build_remediate_body("kiln_remediate_apply", arguments, false)?;
    Ok(super::json_post("/v1/remediate/apply".to_owned(), body))
}

pub(super) fn build_scale_plan(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let body = build_scale_body("kiln_scale_plan", arguments)?;
    Ok(super::json_post("/v1/compute/scale/plan".to_owned(), body))
}

pub(super) fn build_scale_apply(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let body = build_scale_body("kiln_scale_apply", arguments)?;
    Ok(super::json_post("/v1/compute/scale/apply".to_owned(), body))
}

pub(super) fn build_speculative_plan(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let Some(obj) = arguments.as_object() else {
        return Err("kiln_speculative_plan requires a JSON object".to_owned());
    };
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "commit"
                | "builders"
                | "use_live_fleet"
                | "cached_closures"
                | "default_cas_publish_target"
        ) {
            return Err(format!(
                "kiln_speculative_plan does not accept unknown parameter `{key}`"
            ));
        }
    }
    let commit = obj
        .get("commit")
        .filter(|value| value.is_object())
        .ok_or("kiln_speculative_plan needs an object commit")?;
    let use_live_fleet = match obj.get("use_live_fleet") {
        Some(value) => value
            .as_bool()
            .ok_or("kiln_speculative_plan use_live_fleet must be a boolean")?,
        None => false,
    };
    let mut body = serde_json::json!({
        "commit": commit,
    });
    if let Some(target) = body.as_object_mut() {
        if let Some(builders) = obj.get("builders") {
            if !builders.is_array() {
                return Err("kiln_speculative_plan needs an array builders".to_owned());
            }
            target.insert("builders".into(), builders.clone());
        } else if !use_live_fleet {
            return Err(
                "kiln_speculative_plan needs an array builders unless use_live_fleet is true"
                    .to_owned(),
            );
        }
        if obj.contains_key("use_live_fleet") {
            target.insert("use_live_fleet".into(), serde_json::json!(use_live_fleet));
        }
        if let Some(cached) = obj.get("cached_closures") {
            if !cached.is_array() {
                return Err("kiln_speculative_plan cached_closures must be an array".to_owned());
            }
            target.insert("cached_closures".into(), cached.clone());
        }
        if let Some(cas) = obj.get("default_cas_publish_target") {
            if !cas.is_null() && !cas.is_string() {
                return Err(
                    "kiln_speculative_plan default_cas_publish_target must be a string or null"
                        .to_owned(),
                );
            }
            target.insert("default_cas_publish_target".into(), cas.clone());
        }
    }
    Ok(super::json_post(
        "/v1/fleet/speculative-plan".to_owned(),
        body,
    ))
}

pub(super) fn build_canary_plan(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let Some(obj) = arguments.as_object() else {
        return Err("kiln_canary_plan requires a JSON object".to_owned());
    };
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "plan" | "events" | "watchdog_probes" | "watchdog_policy" | "use_live_fleet"
        ) {
            return Err(format!(
                "kiln_canary_plan does not accept unknown parameter `{key}`"
            ));
        }
    }
    let plan = obj
        .get("plan")
        .filter(|value| value.is_object())
        .ok_or("kiln_canary_plan needs an object plan")?;
    let mut body = serde_json::json!({ "plan": plan });
    if let Some(target) = body.as_object_mut() {
        if let Some(events) = obj.get("events") {
            if !events.is_array() {
                return Err("kiln_canary_plan events must be an array".to_owned());
            }
            target.insert("events".into(), events.clone());
        }
        if let Some(probes) = obj.get("watchdog_probes") {
            if !probes.is_array() {
                return Err("kiln_canary_plan watchdog_probes must be an array".to_owned());
            }
            target.insert("watchdog_probes".into(), probes.clone());
        }
        if let Some(policy) = obj.get("watchdog_policy") {
            if !policy.is_object() {
                return Err("kiln_canary_plan watchdog_policy must be an object".to_owned());
            }
            target.insert("watchdog_policy".into(), policy.clone());
        }
        if let Some(use_live) = obj.get("use_live_fleet") {
            let flag = use_live
                .as_bool()
                .ok_or("kiln_canary_plan use_live_fleet must be a boolean")?;
            target.insert("use_live_fleet".into(), serde_json::json!(flag));
        }
    }
    Ok(super::json_post("/v1/fleet/canary-plan".to_owned(), body))
}

pub(super) fn build_watchdog_probe(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    if !arguments.is_object() {
        return Err("kiln_watchdog_probe requires a JSON object".to_owned());
    }
    let serialized = serde_json::to_string(arguments)
        .map_err(|error| format!("kiln_watchdog_probe failed to encode arguments: {error}"))?;
    if let Err(error) =
        crate::service::cmd::decode::rollout_plan::parse_watchdog_probe_str(&serialized)
    {
        let detail = error
            .body
            .get("error")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("invalid watchdog probe payload");
        return Err(format!("kiln_watchdog_probe: {detail}"));
    }
    Ok(super::json_post(
        "/v1/fleet/watchdog-probe".to_owned(),
        arguments.clone(),
    ))
}

pub(super) fn build_watchdog_probes(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    if !arguments.is_null() {
        let Some(obj) = arguments.as_object() else {
            return Err("kiln_watchdog_probes requires a JSON object".to_owned());
        };
        if let Some(unknown) = obj.keys().next() {
            return Err(format!(
                "kiln_watchdog_probes does not accept unknown parameter `{unknown}`"
            ));
        }
    }
    Ok(super::json_get("/v1/fleet/watchdog-probes".to_owned()))
}

pub(super) fn build_rollout_status(
    arguments: &serde_json::Value,
) -> Result<super::PreparedRequest, String> {
    let mut since_seq: Option<u64> = None;
    if !arguments.is_null() {
        let Some(obj) = arguments.as_object() else {
            return Err("kiln_rollout_status requires a JSON object".to_owned());
        };
        for (key, value) in obj {
            match key.as_str() {
                "since_seq" => {
                    let parsed = value.as_u64().ok_or_else(|| {
                        "kiln_rollout_status since_seq must be a non-negative integer".to_owned()
                    })?;
                    since_seq = Some(parsed);
                }
                unknown => {
                    return Err(format!(
                        "kiln_rollout_status does not accept unknown parameter `{unknown}`"
                    ));
                }
            }
        }
    }
    let path = match since_seq {
        Some(seq) => format!("/v1/fleet/rollout/status?since_seq={seq}"),
        None => "/v1/fleet/rollout/status".to_owned(),
    };
    Ok(super::json_get(path))
}

fn build_remediate_body(
    operation: &str,
    arguments: &serde_json::Value,
    allow_history: bool,
) -> Result<serde_json::Value, String> {
    let report = arguments
        .get("report")
        .filter(|value| value.is_object())
        .ok_or_else(|| format!("{operation} needs an object report"))?;
    for key in [
        "repository",
        "branch",
        "revision",
        "candidate_id",
        "error_summary",
    ] {
        if report
            .get(key)
            .and_then(serde_json::Value::as_str)
            .is_none()
        {
            return Err(format!("{operation} report needs a string {key}"));
        }
    }
    if !report
        .get("source")
        .is_some_and(serde_json::Value::is_object)
    {
        return Err(format!("{operation} report needs an object source"));
    }
    let mut body = serde_json::json!({ "report": report });
    if let Some(object) = body.as_object_mut() {
        if let Some(policy) = arguments.get("policy") {
            if !policy.is_object() {
                return Err(format!("{operation} policy must be an object"));
            }
            object.insert("policy".into(), policy.clone());
        }
        if allow_history && let Some(history) = arguments.get("history") {
            if !history.is_array() {
                return Err(format!("{operation} history must be an array"));
            }
            object.insert("history".into(), history.clone());
        }
    }
    Ok(body)
}

fn build_scale_body(
    operation: &str,
    arguments: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let spec = arguments
        .get("spec")
        .filter(|value| value.is_object())
        .ok_or_else(|| format!("{operation} needs an object spec"))?;
    let observation = arguments
        .get("observation")
        .filter(|value| value.is_object())
        .ok_or_else(|| format!("{operation} needs an object observation"))?;
    validate_scale_spec(operation, spec)?;
    validate_scale_observation(operation, observation)?;
    Ok(serde_json::json!({
        "spec": spec,
        "observation": observation,
    }))
}

fn validate_scale_spec(operation: &str, spec: &serde_json::Value) -> Result<(), String> {
    let max_pool_id = kiln_fleet_core::autoscaler::MAX_POOL_ID_BYTES;
    let _pool_id = spec
        .get("pool_id")
        .and_then(serde_json::Value::as_str)
        .filter(|value| {
            !value.is_empty()
                && value.len() <= max_pool_id
                && value.bytes().all(|byte| byte.is_ascii_graphic())
        })
        .ok_or_else(|| format!("{operation} spec needs a valid string pool_id"))?;
    let provider = spec
        .get("provider")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| format!("{operation} spec needs a string provider"))?;
    if !matches!(
        provider,
        "micro_vm_pool" | "cloud_api" | "bare_metal_wake" | "slurm" | "dry_run"
    ) {
        return Err(format!(
            "{operation} spec.provider must be micro_vm_pool, cloud_api, bare_metal_wake, slurm, or dry_run"
        ));
    }
    validate_scale_bounds(operation, spec)
}

fn validate_scale_bounds(operation: &str, spec: &serde_json::Value) -> Result<(), String> {
    let spec_u64 = |key: &str| -> Result<u64, String> {
        spec.get(key)
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| format!("{operation} spec needs an integer {key}"))
    };
    let min_workers = spec_u64("min_workers")?;
    let max_workers = spec_u64("max_workers")?;
    let max_pool_workers = kiln_fleet_core::autoscaler::MAX_POOL_WORKERS;
    if max_workers > u64::from(max_pool_workers) || min_workers > max_workers {
        return Err(format!(
            "{operation} spec requires min_workers <= max_workers <= {max_pool_workers}"
        ));
    }
    if spec_u64("target_queue_per_worker")? == 0 {
        return Err(format!(
            "{operation} spec.target_queue_per_worker must be at least 1"
        ));
    }
    let up_cooldown = spec_u64("scale_up_cooldown_ms")?;
    let down_cooldown = spec_u64("scale_down_cooldown_ms")?;
    let min_cd = kiln_fleet_core::autoscaler::MIN_COOLDOWN_MS;
    let max_cd = kiln_fleet_core::autoscaler::MAX_COOLDOWN_MS;
    if !(min_cd..=max_cd).contains(&up_cooldown) || !(min_cd..=max_cd).contains(&down_cooldown) {
        return Err(format!(
            "{operation} spec cooldowns must be within {min_cd}..={max_cd}"
        ));
    }
    let max_step = spec_u64("max_scale_step")?;
    let step_cap = kiln_fleet_core::autoscaler::MAX_SCALE_STEP;
    if max_step == 0 || max_step > u64::from(step_cap) {
        return Err(format!(
            "{operation} spec.max_scale_step must be within 1..={step_cap}"
        ));
    }
    let _unit_cost = spec_u64("unit_cost_cents_per_hour")?;
    let budget = spec_u64("max_hourly_budget_cents")?;
    let max_budget = kiln_fleet_core::autoscaler::MAX_HOURLY_BUDGET_CENTS;
    if budget > max_budget {
        return Err(format!(
            "{operation} spec.max_hourly_budget_cents exceeds {max_budget}"
        ));
    }
    Ok(())
}

fn validate_scale_observation(
    operation: &str,
    observation: &serde_json::Value,
) -> Result<(), String> {
    let obs_u64 = |key: &str| -> Result<u64, String> {
        observation
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| format!("{operation} observation needs an integer {key}"))
    };
    let _queue = obs_u64("queue_depth")?;
    let _active = obs_u64("active_workers")?;
    let _idle = obs_u64("idle_workers")?;
    let pressure = obs_u64("pressure_permille")?;
    let max_pressure = kiln_fleet_core::autoscaler::MAX_PRESSURE_PERMILLE;
    if pressure > u64::from(max_pressure) {
        return Err(format!(
            "{operation} observation.pressure_permille must not exceed {max_pressure}"
        ));
    }
    if let Some(raw_draining) = observation.get("draining_workers")
        && raw_draining.as_u64().is_none()
    {
        return Err(format!(
            "{operation} observation.draining_workers must be an integer"
        ));
    }
    if let Some(raw_now) = observation.get("now_ms")
        && !raw_now.is_null()
        && raw_now.as_u64().is_none()
    {
        return Err(format!("{operation} observation.now_ms must be an integer"));
    }
    if let Some(raw_last) = observation.get("last_scale_ms")
        && !raw_last.is_null()
        && raw_last.as_u64().is_none()
    {
        return Err(format!(
            "{operation} observation.last_scale_ms must be an integer or null"
        ));
    }
    Ok(())
}
