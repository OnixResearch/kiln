/// Render the Slurm Cluster & Queue cockpit panel (pure HTML, strict escaping,
/// zero inline JS).
#[must_use]
pub fn render_slurm_section(slurm_json: Option<&serde_json::Value>) -> String {
    let Some(slurm) = slurm_json.and_then(serde_json::Value::as_object) else {
        return "<section class=\"card\"><div class=\"card-title\">SLURM CLUSTER &amp; QUEUE</div><div class=\"muted\">Slurm cluster not configured.</div></section>".to_owned();
    };
    let is_configured = slurm
        .get("configured")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if !is_configured {
        return "<section class=\"card\"><div class=\"card-title\">SLURM CLUSTER &amp; QUEUE</div><div class=\"row\"><div class=\"row-head\"><span class=\"pill\">UNCONFIGURED</span></div></div><div class=\"muted\">Slurm cluster not configured.</div></section>".to_owned();
    }
    let jobs = slurm.get("jobs").and_then(serde_json::Value::as_array);
    let mut body = render_slurm_header(slurm, jobs);
    body.push_str(&render_slurm_partitions(slurm));
    body.push_str(&render_slurm_jobs(jobs));
    format!(
        "<section class=\"card\"><div class=\"card-title\">SLURM CLUSTER &amp; QUEUE</div>{body}</section>"
    )
}

fn render_slurm_header(
    slurm: &serde_json::Map<String, serde_json::Value>,
    jobs: Option<&Vec<serde_json::Value>>,
) -> String {
    let cluster = slurm
        .get("cluster")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("slurm");
    let is_enabled = slurm
        .get("enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    let enabled_cls = if is_enabled { "pill ok" } else { "pill warn" };
    let enabled_txt = if is_enabled { "ENABLED" } else { "DISABLED" };
    let default_partition_badge = slurm
        .get("default_partition")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(|p| {
            format!(
                " <span class=\"pill\">DEFAULT: {}</span>",
                crate::cockpit::core::util::escape_html(p),
            )
        })
        .unwrap_or_default();
    let active_jobs = slurm
        .get("active_jobs")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or_else(|| jobs.map_or(0, |arr| arr.len() as u64));
    let max_in_flight = slurm
        .get("max_in_flight")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let jobs_cls = if max_in_flight > 0 && active_jobs >= max_in_flight {
        "pill warn"
    } else {
        "pill ok"
    };
    let capacity_badge = if max_in_flight > 0 {
        format!("<span class=\"{jobs_cls}\">ACTIVE JOBS {active_jobs}/{max_in_flight}</span>")
    } else {
        format!("<span class=\"{jobs_cls}\">ACTIVE JOBS {active_jobs}</span>")
    };
    let error_html = slurm
        .get("error")
        .and_then(serde_json::Value::as_str)
        .filter(|e| !e.trim().is_empty())
        .map(|err| {
            format!(
                "<div class=\"pill danger pill-banner\">{}</div>",
                crate::cockpit::core::util::escape_html(err),
            )
        })
        .unwrap_or_default();
    format!(
        "<div class=\"row\"><div class=\"row-main\"><div class=\"row-head\"><strong>{}</strong><span class=\"pill ok\">CONFIGURED</span><span class=\"{enabled_cls}\">{enabled_txt}</span>{default_partition_badge}</div></div><div class=\"actions\">{capacity_badge}</div></div>{error_html}",
        crate::cockpit::core::util::escape_html(cluster),
    )
}

fn render_slurm_partitions(slurm: &serde_json::Map<String, serde_json::Value>) -> String {
    let Some(partitions) = slurm
        .get("partitions")
        .and_then(serde_json::Value::as_array)
        .filter(|arr| !arr.is_empty())
    else {
        return "<div class=\"muted\">No Slurm partitions reported.</div>".to_owned();
    };
    let mut body = String::from(
        "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Partition</th><th>State</th><th>Nodes</th><th>CPUs</th><th>GPUs</th></tr></thead><tbody>",
    );
    for part in partitions
        .iter()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_SLURM_PARTITIONS)
    {
        let pname = part
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let pstate = part
            .get("state")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let pstate_cls = super::batchfmt::slurm_partition_state_class(pstate);
        let nodes_txt = super::batchfmt::format_slurm_nodes(part);
        let cpus_txt =
            super::batchfmt::format_slurm_resource_pair(part, "cpus_idle", "cpus_total", "cpus");
        let gpus_txt =
            super::batchfmt::format_slurm_resource_pair(part, "gpus_idle", "gpus_total", "gpus");
        body.push_str(&format!(
            "<tr><td><strong>{}</strong></td><td><span class=\"{pstate_cls}\">{}</span></td><td>{}</td><td>{}</td><td>{}</td></tr>",
            crate::cockpit::core::util::escape_html(pname),
            crate::cockpit::core::util::escape_html(pstate),
            crate::cockpit::core::util::escape_html(&nodes_txt),
            crate::cockpit::core::util::escape_html(&cpus_txt),
            crate::cockpit::core::util::escape_html(&gpus_txt),
        ));
    }
    body.push_str("</tbody></table></div>");
    body
}

fn render_slurm_jobs(jobs: Option<&Vec<serde_json::Value>>) -> String {
    let Some(job_rows) = jobs.filter(|arr| !arr.is_empty()) else {
        return "<div class=\"muted\">No active or recent Slurm jobs.</div>".to_owned();
    };
    let mut body = String::from(
        "<div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Job ID</th><th>Name</th><th>Partition</th><th>State</th><th>User</th><th>Elapsed / Limit</th></tr></thead><tbody>",
    );
    for job in job_rows
        .iter()
        .take(crate::cockpit::core::constants::MAX_DISPLAYED_SLURM_JOBS)
    {
        let job_id = super::batchfmt::json_id_string(
            job.get("external_ref")
                .or_else(|| job.get("job_id"))
                .or_else(|| job.get("id")),
        );
        let jname = job
            .get("name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("-");
        let jpart = job
            .get("partition")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("-");
        let jstate = job
            .get("state")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unknown");
        let jstate_cls = super::batchfmt::slurm_job_state_class(jstate);
        let juser = job
            .get("user")
            .or_else(|| job.get("tenant"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("-");
        let elapsed = super::batchfmt::format_slurm_elapsed(job);
        let limit = super::batchfmt::format_slurm_time_limit(job);
        body.push_str(&format!(
            "<tr><td class=\"col-nowrap\">{}</td><td>{}</td><td>{}</td><td class=\"col-nowrap\"><span class=\"{jstate_cls}\">{}</span></td><td class=\"col-nowrap\">{}</td><td class=\"col-nowrap\">{} / {}</td></tr>",
            crate::cockpit::core::util::escape_html(&job_id),
            crate::cockpit::core::util::escape_html(jname),
            crate::cockpit::core::util::escape_html(jpart),
            crate::cockpit::core::util::escape_html(jstate),
            crate::cockpit::core::util::escape_html(juser),
            crate::cockpit::core::util::escape_html(&elapsed),
            crate::cockpit::core::util::escape_html(&limit),
        ));
    }
    body.push_str("</tbody></table></div>");
    body
}
