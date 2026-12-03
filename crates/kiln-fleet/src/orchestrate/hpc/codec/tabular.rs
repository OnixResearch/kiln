//! Pure parsers for `sinfo` partition tables and `squeue` job listings.

const MAX_PARSED_PARTITIONS: usize = 1_024;
const MAX_PARSED_JOBS: usize = 16_384;

/// Pure parser for `sinfo --noheader -o "%P|%a|%F|%C|%l|%G"`.
#[must_use]
pub fn parse_sinfo_partitions(stdout: &str) -> Vec<kiln_fleet_core::wire_types::SlurmPartitionDto> {
    let mut merged: std::collections::BTreeMap<
        String,
        kiln_fleet_core::wire_types::SlurmPartitionDto,
    > = std::collections::BTreeMap::new();
    for raw_line in stdout.lines() {
        let Some(row) = parse_sinfo_line(raw_line) else {
            continue;
        };
        if let Some(existing) = merged.get_mut(&row.name) {
            merge_partition_row(existing, row);
        } else if merged.len() < MAX_PARSED_PARTITIONS {
            merged.insert(row.name.clone(), row);
        }
    }
    merged.into_values().collect()
}

fn parse_sinfo_line(raw_line: &str) -> Option<kiln_fleet_core::wire_types::SlurmPartitionDto> {
    let line = raw_line.trim();
    if line.is_empty() {
        return None;
    }
    let parts: Vec<&str> = line.split('|').collect();
    if parts.len() < 6 {
        return None;
    }
    let name = parts
        .first()
        .map(|s| s.trim().trim_end_matches('*'))
        .unwrap_or_default();
    if name.is_empty() {
        return None;
    }
    let state = parts
        .get(1)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let (nodes_allocated, nodes_idle, _, nodes_total) =
        parse_quad_u32(parts.get(2).copied().unwrap_or_default());
    let (_, cpus_idle, _, cpus_total) = parse_quad_u32(parts.get(3).copied().unwrap_or_default());
    let max_time_minutes =
        super::units::parse_slurm_time_minutes(parts.get(4).copied().unwrap_or_default());
    let gpus_per_node =
        super::units::parse_gres_gpu_count(parts.get(5).copied().unwrap_or_default());
    Some(kiln_fleet_core::wire_types::SlurmPartitionDto {
        name: name.to_owned(),
        state,
        nodes_idle,
        nodes_allocated,
        nodes_total,
        cpus_idle,
        cpus_total,
        gpus_idle: gpus_per_node.saturating_mul(nodes_idle),
        gpus_total: gpus_per_node.saturating_mul(nodes_total),
        max_time_minutes,
    })
}

fn merge_partition_row(
    existing: &mut kiln_fleet_core::wire_types::SlurmPartitionDto,
    row: kiln_fleet_core::wire_types::SlurmPartitionDto,
) {
    if existing.state != "up" && row.state == "up" {
        existing.state = row.state;
    }
    existing.nodes_idle = existing.nodes_idle.saturating_add(row.nodes_idle);
    existing.nodes_allocated = existing.nodes_allocated.saturating_add(row.nodes_allocated);
    existing.nodes_total = existing.nodes_total.saturating_add(row.nodes_total);
    existing.cpus_idle = existing.cpus_idle.saturating_add(row.cpus_idle);
    existing.cpus_total = existing.cpus_total.saturating_add(row.cpus_total);
    existing.gpus_idle = existing.gpus_idle.saturating_add(row.gpus_idle);
    existing.gpus_total = existing.gpus_total.saturating_add(row.gpus_total);
    if existing.max_time_minutes.is_none() {
        existing.max_time_minutes = row.max_time_minutes;
    }
}

/// Pure parser for `squeue --noheader -o "%i|%j|%P|%T|%C|%m|%b|%M|%l|%N"`.
///
/// Preserves a deterministic BLAKE3 `correlation_id` as primary Kiln identity
/// and stores Slurm's native job ID as `external_ref = "slurm:<job_id>"`.
#[must_use]
pub fn parse_squeue_jobs(stdout: &str) -> Vec<kiln_fleet_core::wire_types::SlurmJobSummaryDto> {
    let capacity = stdout.lines().count().min(MAX_PARSED_JOBS);
    let mut jobs = Vec::with_capacity(capacity);
    for raw_line in stdout.lines() {
        if jobs.len() >= MAX_PARSED_JOBS {
            break;
        }
        if let Some(job) = parse_squeue_line(raw_line) {
            jobs.push(job);
        }
    }
    jobs
}

fn parse_squeue_line(raw_line: &str) -> Option<kiln_fleet_core::wire_types::SlurmJobSummaryDto> {
    let line = raw_line.trim();
    if line.is_empty() {
        return None;
    }
    let parts: Vec<&str> = line.split('|').collect();
    if parts.len() < 5 {
        return None;
    }
    let job_id = parts.first().map(|s| s.trim()).unwrap_or_default();
    if job_id.is_empty() {
        return None;
    }
    let name = parts
        .get(1)
        .map(|s| s.trim())
        .unwrap_or_default()
        .to_owned();
    let partition = parts
        .get(2)
        .map(|s| s.trim())
        .unwrap_or_default()
        .to_owned();
    let state = parts
        .get(3)
        .map(|s| s.trim())
        .unwrap_or_default()
        .to_owned();
    let phase = slurm_state_to_phase(&state).to_owned();
    let cpus = parts
        .get(4)
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    let memory_mb = super::units::parse_slurm_memory_mb(parts.get(5).copied().unwrap_or_default());
    let gpus = super::units::parse_gres_gpu_count(parts.get(6).copied().unwrap_or_default());
    let elapsed_secs =
        super::units::parse_slurm_duration_secs(parts.get(7).copied().unwrap_or_default());
    let time_limit_minutes =
        super::units::parse_slurm_time_minutes(parts.get(8).copied().unwrap_or_default());
    let node_list = parts
        .get(9)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && *s != "(null)" && *s != "N/A")
        .map(str::to_owned);
    let reason = parts
        .get(10)
        .map(|s| s.trim())
        .filter(|s| {
            !s.is_empty()
                && !s.eq_ignore_ascii_case("none")
                && *s != "(null)"
                && *s != "N/A"
        })
        .map(str::to_owned);

    Some(kiln_fleet_core::wire_types::SlurmJobSummaryDto {
        correlation_id: deterministic_observed_correlation_id(job_id),
        external_ref: format!("slurm:{job_id}"),
        name,
        partition,
        state,
        phase,
        cpus,
        memory_mb,
        gpus,
        tenant: None,
        work_id: None,
        elapsed_secs,
        time_limit_minutes,
        node_list,
        exit_code: None,
        reason,
    })
}

/// Deterministic BLAKE3 correlation identity for an observed external Slurm job ID.
#[must_use]
pub fn deterministic_observed_correlation_id(job_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.slurm.job.v1\0");
    hasher.update(job_id.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Normalize a Slurm job state string to a canonical Kiln execution phase.
#[must_use]
pub fn slurm_state_to_phase(state: &str) -> &'static str {
    let base = state.split_whitespace().next().unwrap_or_default();
    match base {
        "PENDING" | "CONFIGURING" | "REQUEUED" | "RESIZING" => "queued",
        "RUNNING" | "COMPLETING" | "STAGE_OUT" => "running",
        "COMPLETED" => "succeeded",
        "CANCELLED" | "CANCELLED+" | "PREEMPTED" => "cancelled",
        "FAILED" | "TIMEOUT" | "NODE_FAIL" | "OUT_OF_MEMORY" | "BOOT_FAIL" | "DEADLINE" => "failed",
        _ => "unknown",
    }
}

/// Parse a Slurm `A/I/O/T` counter quadruple (e.g. `1/3/0/4`).
fn parse_quad_u32(raw: &str) -> (u32, u32, u32, u32) {
    let mut iter = raw
        .trim()
        .split('/')
        .map(|s| s.trim().parse::<u32>().unwrap_or(0));
    let a = iter.next().unwrap_or(0);
    let i = iter.next().unwrap_or(0);
    let o = iter.next().unwrap_or(0);
    let t = iter.next().unwrap_or(0);
    (a, i, o, t)
}
