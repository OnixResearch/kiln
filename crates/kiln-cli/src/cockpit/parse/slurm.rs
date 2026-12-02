//! Pure JSON parsers and response formatters for Slurm status and Cairn DAG launches.

const SECS_PER_HOUR: u64 = 3_600;
const SECS_PER_MINUTE: u64 = 60;
const MINS_PER_HOUR: u64 = 60;

fn clean_or(item: &serde_json::Value, key: &str, fallback: &str) -> String {
    item.get(key)
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .unwrap_or_else(|| fallback.to_owned())
}

fn u64_field(item: &serde_json::Value, key: &str) -> u64 {
    item.get(key)
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0)
}

fn partition_row(item: &serde_json::Value) -> crate::cockpit::core::model::SlurmPartitionRow {
    crate::cockpit::core::model::SlurmPartitionRow {
        name: clean_or(item, "name", "unknown"),
        state: clean_or(item, "state", "unknown"),
        nodes_idle: u64_field(item, "nodes_idle"),
        nodes_allocated: u64_field(item, "nodes_allocated"),
        nodes_total: u64_field(item, "nodes_total"),
        cpus_idle: u64_field(item, "cpus_idle"),
        cpus_total: u64_field(item, "cpus_total"),
        gpus_idle: u64_field(item, "gpus_idle"),
        gpus_total: u64_field(item, "gpus_total"),
    }
}

fn job_id_text(job: &serde_json::Value) -> String {
    let field = job
        .get("external_ref")
        .or_else(|| job.get("job_id"))
        .or_else(|| job.get("id"));
    match field {
        Some(serde_json::Value::String(text)) => crate::cockpit::core::text::clean_inline(text),
        Some(serde_json::Value::Number(num)) => num.to_string(),
        Some(
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Array(_)
            | serde_json::Value::Object(_),
        )
        | None => "-".to_owned(),
    }
}

fn format_elapsed_secs(secs: u64) -> String {
    let hours = secs.checked_div(SECS_PER_HOUR).unwrap_or(0);
    let rem = secs.checked_rem(SECS_PER_HOUR).unwrap_or(0);
    let mins = rem.checked_div(SECS_PER_MINUTE).unwrap_or(0);
    let rem_secs = secs.checked_rem(SECS_PER_MINUTE).unwrap_or(0);
    format!("{hours:02}:{mins:02}:{rem_secs:02}")
}

fn elapsed_text(job: &serde_json::Value) -> String {
    job.get("elapsed")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            job.get("elapsed_secs")
                .and_then(serde_json::Value::as_u64)
                .map(format_elapsed_secs)
        })
        .unwrap_or_else(|| "-".to_owned())
}

fn format_limit_mins(mins: u64) -> String {
    let hours = mins.checked_div(MINS_PER_HOUR).unwrap_or(0);
    let rem_mins = mins.checked_rem(MINS_PER_HOUR).unwrap_or(0);
    format!("{hours:02}:{rem_mins:02}:00")
}

fn time_limit_text(job: &serde_json::Value) -> String {
    job.get("time_limit")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
        .or_else(|| {
            job.get("time_limit_minutes")
                .and_then(serde_json::Value::as_u64)
                .map(format_limit_mins)
        })
        .unwrap_or_else(|| "-".to_owned())
}

fn job_row(job: &serde_json::Value) -> crate::cockpit::core::model::SlurmJobRow {
    let user = job
        .get("user")
        .or_else(|| job.get("tenant"))
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .unwrap_or_else(|| "-".to_owned());
    crate::cockpit::core::model::SlurmJobRow {
        job_id: job_id_text(job),
        name: clean_or(job, "name", "-"),
        partition: clean_or(job, "partition", "-"),
        state: clean_or(job, "state", "unknown"),
        user,
        elapsed: elapsed_text(job),
        time_limit: time_limit_text(job),
    }
}

fn allowed_partitions_list(obj: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    obj.get("allowed_partitions")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| {
            arr.iter()
                .filter_map(serde_json::Value::as_str)
                .map(crate::cockpit::core::text::clean_inline)
                .filter(|text| !text.is_empty())
                .collect()
        })
}

/// Pure parser for `/v1/slurm/status` JSON.
#[must_use]
pub(crate) fn status(raw: &str) -> Option<crate::cockpit::core::model::SlurmStatusRow> {
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    let obj = val.as_object()?;
    let is_configured = obj
        .get("configured")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let is_enabled = obj
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let cluster = obj
        .get("cluster")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| "slurm".to_owned());
    let default_partition = obj
        .get("default_partition")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .unwrap_or_default();
    let allowed_partitions = allowed_partitions_list(obj);
    let partitions = obj
        .get("partitions")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| arr.iter().map(partition_row).collect());
    let jobs: Vec<crate::cockpit::core::model::SlurmJobRow> = obj
        .get("jobs")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |arr| arr.iter().map(job_row).collect());
    let jobs_count = jobs.iter().fold(0u64, |acc, _| acc.saturating_add(1));
    let active_jobs = obj
        .get("active_jobs")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(jobs_count);
    let max_in_flight = obj
        .get("max_in_flight")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let error = obj
        .get("error")
        .and_then(serde_json::Value::as_str)
        .map(crate::cockpit::core::text::clean_inline)
        .filter(|text| !text.is_empty());
    Some(crate::cockpit::core::model::SlurmStatusRow {
        is_configured,
        is_enabled,
        cluster,
        default_partition,
        allowed_partitions,
        active_jobs,
        max_in_flight,
        error,
        partitions,
        jobs,
    })
}

/// Pure formatter for `POST /v1/slurm/cairn-dag/launch` responses (handles dry-run
/// planned counts accurately when `submitted_count == 0`).
#[must_use]
pub(crate) fn format_dag_response(val: &serde_json::Value) -> String {
    let wave = val
        .get("wave_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("wave");
    let repo = val
        .get("repository")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("repo");
    let agent = val
        .get("agent_kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("omp");
    let part = val
        .get("partition")
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .map_or_else(String::new, |partition| format!(" part={partition}"));
    let is_dry_run = val
        .get("dry_run")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let submitted = u64_field(val, "submitted_count");
    let skipped = u64_field(val, "skipped_count");
    if is_dry_run {
        let planned_count = val
            .get("nodes")
            .and_then(serde_json::Value::as_array)
            .map_or(0u64, |nodes| {
                nodes
                    .iter()
                    .filter(|node| {
                        node.get("skipped_reason")
                            .and_then(serde_json::Value::as_str)
                            .is_none_or(str::is_empty)
                    })
                    .fold(0u64, |acc, _| acc.saturating_add(1))
            });
        let planned_nodes = planned_count.max(submitted);
        format!(
            "Slurm DAG (dry-run) {wave}: {planned_nodes} planned, {skipped} skipped ({repo} agent={agent}{part})"
        )
    } else {
        format!(
            "Slurm DAG {wave}: {submitted} submitted, {skipped} skipped ({repo} agent={agent}{part})"
        )
    }
}
