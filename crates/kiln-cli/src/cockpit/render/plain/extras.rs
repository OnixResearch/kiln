//! Extended plain-text snapshot sections (fair-share, Slurm, Cairn, merge queue, Egglog).

const MAX_SLURM_JOBS: usize = 8;
const MAX_CAIRN_PROJECTS: usize = 8;
const MAX_MERGE_ENTRIES: usize = 8;

fn format_fairness(fair: &crate::cockpit::core::model::FairnessSummaryRow) -> String {
    format!(
        "FAIR-SHARE: slots {}/{} · gpu {}/{} · {} tenants\n",
        fair.active_attempts,
        fair.total_attempt_slots,
        fair.active_gpu_slots,
        fair.total_gpu_slots,
        fair.tenants.len(),
    )
}

fn format_slurm(slurm: &crate::cockpit::core::model::SlurmStatusRow) -> String {
    let status_label = if slurm.is_enabled {
        "enabled"
    } else {
        "disabled"
    };
    let mut out = format!(
        "SLURM ({}, {status_label}, jobs {}/{}):\n",
        crate::cockpit::core::text::clean_inline(&slurm.cluster),
        slurm.active_jobs,
        slurm.max_in_flight,
    );
    for part in &slurm.partitions {
        out.push_str(&format!(
            "  - {:<12} {:<8} nodes {}/{}/{} · cpus {}/{}\n",
            crate::cockpit::core::text::clean_inline(&part.name),
            crate::cockpit::core::text::clean_inline(&part.state),
            part.nodes_idle,
            part.nodes_allocated,
            part.nodes_total,
            part.cpus_idle,
            part.cpus_total
        ));
    }
    for job in slurm.jobs.iter().take(MAX_SLURM_JOBS) {
        out.push_str(&format!(
            "  - job {} [{}] {} ({}) {}/{} {}\n",
            crate::cockpit::core::text::clean_inline(&job.job_id),
            crate::cockpit::core::text::clean_inline(&job.state),
            crate::cockpit::core::text::clean_inline(&job.partition),
            crate::cockpit::core::text::clean_inline(&job.user),
            crate::cockpit::core::text::clean_inline(&job.elapsed),
            crate::cockpit::core::text::clean_inline(&job.time_limit),
            crate::cockpit::core::text::clean_inline(&job.name),
        ));
    }
    out
}

fn format_cairn(
    projects: &[crate::cockpit::core::model::CairnProjectRow],
    change_count: usize,
) -> String {
    if projects.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "CAIRN ({} projects, {change_count} open changes):\n",
        projects.len(),
    );
    for proj in projects.iter().take(MAX_CAIRN_PROJECTS) {
        out.push_str(&format!(
            "  - {:<24} {:<32} {} open · {}/{} tasks\n",
            crate::cockpit::core::text::clean_inline(&proj.name),
            crate::cockpit::core::text::clean_inline(&proj.repository),
            proj.open_changes,
            proj.tasks_done,
            proj.tasks_total
        ));
    }
    if projects.len() > MAX_CAIRN_PROJECTS {
        out.push_str(&format!(
            "  ... (+{} more projects)\n",
            projects.len().saturating_sub(MAX_CAIRN_PROJECTS)
        ));
    }
    out
}

fn format_merge_queue(mq: &crate::cockpit::core::model::MergeQueueStatusRow) -> String {
    let state_label = if mq.is_paused { "PAUSED" } else { "ACTIVE" };
    let mut out = format!(
        "MERGE QUEUE ({} -> {} @ {} · {state_label} · {} entries · enqueued:{} landed:{}):\n",
        crate::cockpit::core::text::clean_inline(&mq.repository),
        crate::cockpit::core::text::clean_inline(&mq.target_branch),
        crate::cockpit::core::text::clean_inline(&mq.target_base_sha),
        mq.entries.len(),
        mq.enqueued_total,
        mq.landed_total,
    );
    for entry in mq.entries.iter().take(MAX_MERGE_ENTRIES) {
        out.push_str(&format!(
            "  - [{}] #{} by {} (skips={}) {}\n",
            crate::cockpit::core::text::clean_inline(&entry.state),
            entry.pr_number,
            crate::cockpit::core::text::clean_inline(&entry.author),
            entry.fifo_skips,
            crate::cockpit::core::text::clean_inline(&entry.paths_summary),
        ));
    }
    out
}

#[must_use]
pub(crate) fn format_snapshot_full(
    url: &str,
    snap: &kiln_ui_core::fleet_snapshot::CockpitSnapshot,
    drift_map: &std::collections::BTreeMap<
        String,
        crate::cockpit::core::model::MachineDriftSummary,
    >,
    extras: &crate::cockpit::core::model::TelemetryExtras,
) -> String {
    let mut out = super::core::format_snapshot_with_drift(url, snap, drift_map);
    if snap.error.is_some() {
        return out;
    }
    if let Some(fair) = &extras.fairness {
        out.push_str(&format_fairness(fair));
    }
    if let Some(slurm) = &extras.slurm {
        out.push_str(&format_slurm(slurm));
    }
    out.push_str(&format_cairn(
        &extras.cairn_projects,
        extras.cairn_changes.len(),
    ));
    if let Some(mq) = &extras.merge_queue {
        out.push_str(&format_merge_queue(mq));
    }
    out.push_str("EGGLOG: ready (kiln-adapter-egglog bounded equality saturation)\n");
    out
}
