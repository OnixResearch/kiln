pub(in crate::cockpit) fn extract_slurm_partition_names(
    slurm_json: Option<&serde_json::Value>,
) -> Vec<String> {
    let Some(slurm) = slurm_json.and_then(serde_json::Value::as_object) else {
        return Vec::new();
    };
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_SLURM_PARTITIONS;
    let mut out = Vec::with_capacity(limit);
    if let Some(allowed) = slurm
        .get("allowed_partitions")
        .and_then(serde_json::Value::as_array)
    {
        for item in allowed.iter().take(limit) {
            if let Some(name) = item.as_str()
                && crate::cockpit::intake::validators::parse_optional_slurm_partition(Some(name))
                    .ok()
                    .flatten()
                    .is_some()
                && !out.iter().any(|existing: &String| existing == name)
            {
                out.push(name.to_owned());
            }
        }
    }
    out
}

fn u32_field(map: &serde_json::Map<String, serde_json::Value>, key: &str) -> u32 {
    map.get(key)
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

pub(in crate::cockpit) fn extract_slurm_readiness(
    slurm_json: Option<&serde_json::Value>,
) -> Option<kiln_core::fleet::action_witnesses::SlurmReadiness> {
    let slurm = slurm_json?.as_object()?;
    let is_configured = slurm
        .get("configured")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let is_enabled = slurm
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let active_jobs = slurm
        .get("active_jobs")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or_else(|| {
            slurm
                .get("jobs")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len)
        });
    let max_in_flight = slurm
        .get("max_in_flight")
        .and_then(serde_json::Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(0);
    let allowed_partitions = extract_slurm_partition_names(slurm_json);
    let default_partition = slurm
        .get("default_partition")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| allowed_partitions.first().cloned())
        .unwrap_or_default();
    Some(kiln_core::fleet::action_witnesses::SlurmReadiness {
        configured: is_configured,
        enabled: is_enabled,
        active_jobs,
        max_in_flight,
        default_partition,
        allowed_partitions,
        max_cpus: u32_field(slurm, "max_cpus"),
        max_gpus: u32_field(slurm, "max_gpus"),
        max_memory_mb: slurm
            .get("max_memory_mb")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0),
        max_time_limit_minutes: u32_field(slurm, "max_time_limit_minutes"),
    })
}

pub(super) fn slurm_partition_state_class(state: &str) -> &'static str {
    let lower = state.to_ascii_lowercase();
    if lower.starts_with("up")
        || lower.starts_with("idle")
        || lower.starts_with("alloc")
        || lower.starts_with("mix")
    {
        "pill ok"
    } else if lower.contains("down") || lower.contains("drain") || lower.contains("fail") {
        "pill danger"
    } else {
        "pill warn"
    }
}

pub(super) fn slurm_job_state_class(state: &str) -> &'static str {
    let upper = state.to_ascii_uppercase();
    if upper.starts_with("RUN") || upper.starts_with("COMPLET") {
        "pill ok"
    } else if upper.starts_with("PEND") || upper.starts_with("CONFIG") {
        "pill warn"
    } else if upper.starts_with("FAIL")
        || upper.starts_with("CANCEL")
        || upper.starts_with("TIME")
        || upper.starts_with("NODE_FAIL")
    {
        "pill danger"
    } else {
        "pill"
    }
}

pub(super) fn format_slurm_nodes(part: &serde_json::Value) -> String {
    let idle = part.get("nodes_idle").and_then(serde_json::Value::as_u64);
    let allocated = part
        .get("nodes_allocated")
        .and_then(serde_json::Value::as_u64);
    let total = part.get("nodes_total").and_then(serde_json::Value::as_u64);
    match (idle, allocated, total) {
        (Some(i), Some(a), Some(t)) => format!("{i} idle / {a} alloc / {t} total"),
        (Some(i), None, Some(t)) => format!("{i}/{t} idle"),
        (None, None, Some(t)) => format!("{t} total"),
        _ => part
            .get("nodes")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_else(|| "-".to_owned()),
    }
}

pub(super) fn format_slurm_resource_pair(
    part: &serde_json::Value,
    idle_key: &str,
    total_key: &str,
    fallback_key: &str,
) -> String {
    let idle = part.get(idle_key).and_then(serde_json::Value::as_u64);
    let total = part.get(total_key).and_then(serde_json::Value::as_u64);
    match (idle, total) {
        (Some(i), Some(t)) => format!("{i}/{t} idle"),
        (None, Some(t)) => format!("{t}"),
        _ => part
            .get(fallback_key)
            .and_then(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .or_else(|| v.as_u64().map(|n| n.to_string()))
            })
            .unwrap_or_else(|| "-".to_owned()),
    }
}

pub(super) fn json_id_string(val: Option<&serde_json::Value>) -> String {
    match val {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => "-".to_owned(),
    }
}

pub(super) fn format_slurm_elapsed(job: &serde_json::Value) -> String {
    if let Some(raw) = job.get("elapsed").and_then(serde_json::Value::as_str)
        && !raw.is_empty()
    {
        return raw.to_owned();
    }
    if let Some(secs) = job.get("elapsed_secs").and_then(serde_json::Value::as_u64) {
        let hours = secs / 3600;
        let mins = (secs % 3600) / 60;
        let rem = secs % 60;
        return format!("{hours:02}:{mins:02}:{rem:02}");
    }
    "-".to_owned()
}

pub(super) fn format_slurm_time_limit(job: &serde_json::Value) -> String {
    if let Some(raw) = job.get("time_limit").and_then(serde_json::Value::as_str)
        && !raw.is_empty()
    {
        return raw.to_owned();
    }
    if let Some(mins) = job
        .get("time_limit_minutes")
        .and_then(serde_json::Value::as_u64)
    {
        let hours = mins / 60;
        let rem = mins % 60;
        return format!("{hours:02}:{rem:02}:00");
    }
    "-".to_owned()
}
