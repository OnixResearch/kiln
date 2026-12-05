pub(super) struct ChangesContext<'a> {
    pub(super) op_cap: Option<&'a kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    pub(super) candidates: &'a [kiln_core::fleet::cairn_dag::CairnLaunchCandidate<'a>],
    pub(super) slurm_readiness: Option<&'a kiln_core::fleet::action_witnesses::SlurmReadiness>,
    pub(super) partition_select: &'a str,
    pub(super) hidden_modules_input: &'a str,
}

fn cairn_change_activity_rank(ch: &serde_json::Value) -> u8 {
    let stage = ch
        .get("stage")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("open");
    let done = ch
        .get("task_done")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let total = ch
        .get("task_total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    if total > 0 && done >= total {
        return 3;
    }
    if matches!(
        stage.to_ascii_lowercase().as_str(),
        "in_progress" | "in-progress" | "active" | "implementing"
    ) || (done > 0 && done < total)
    {
        return 0;
    }
    if matches!(stage.to_ascii_lowercase().as_str(), "blocked" | "failed") {
        return 2;
    }
    1
}

pub(super) fn render_project_cairn_changes_details(
    repository: &str,
    has_checkout: bool,
    all_changes: Option<&[serde_json::Value]>,
    ctx: &ChangesContext<'_>,
    remaining_inline_budget: &mut usize,
) -> (String, usize) {
    let Some(changes) = all_changes else {
        return (String::new(), 0);
    };
    if repository.is_empty() {
        return (String::new(), 0);
    }
    let mut matching: Vec<&serde_json::Value> = changes
        .iter()
        .filter(|c| {
            !c.get("archived")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
                && c.get("repository")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(|r| r.eq_ignore_ascii_case(repository))
        })
        .collect();
    if matching.is_empty() {
        return (String::new(), 0);
    }
    matching.sort_by_key(|ch| cairn_change_activity_rank(ch));
    let limit = (*remaining_inline_budget)
        .min(crate::cockpit::core::constants::MAX_DISPLAYED_CAIRN_CHANGES_PER_PROJECT);
    if limit == 0 {
        return (
            format!(
                "<div class=\"muted mono\">{} open change(s) omitted (inline cap reached).</div>",
                matching.len(),
            ),
            0,
        );
    }
    let mut rows_html = String::new();
    let mut displayed = 0usize;
    for ch in matching.iter().take(limit) {
        let row = render_change_row(ch, repository, has_checkout, ctx);
        if !row.is_empty() {
            displayed += 1;
            rows_html.push_str(&row);
        }
    }
    *remaining_inline_budget = remaining_inline_budget.saturating_sub(displayed);
    let overflow_note = if matching.len() > displayed {
        format!(
            "<div class=\"muted mono\">Showing {displayed} of {} open changes.</div>",
            matching.len(),
        )
    } else {
        String::new()
    };
    (
        format!(
            "<details class=\"cairn-details\"><summary>Inspect {} open Cairn change(s) &amp; launch single change</summary><div class=\"tbl-wrap\"><table class=\"tbl\"><thead><tr><th>Change ID</th><th>Stage</th><th>Tasks</th><th>Depends On</th><th>Launch Change</th></tr></thead><tbody>{rows_html}</tbody></table></div>{overflow_note}</details>",
            matching.len(),
        ),
        displayed,
    )
}

fn render_change_row(
    ch: &serde_json::Value,
    repository: &str,
    has_checkout: bool,
    ctx: &ChangesContext<'_>,
) -> String {
    let change_id = ch
        .get("change_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    if change_id.is_empty() {
        return String::new();
    }
    let stage = ch
        .get("stage")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("open");
    let stage_cls = match stage {
        "ready" | "verified" => "pill ok",
        "blocked" | "failed" => "pill danger",
        _ => "pill warn",
    };
    let done = ch
        .get("task_done")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let total = ch
        .get("task_total")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let deps = format_change_deps(ch);
    let escaped_cid = crate::cockpit::core::util::escape_html(change_id);
    let launch_cell = render_change_launch_cell(repository, change_id, has_checkout, ctx);
    format!(
        "<tr><td class=\"cairn-change-id\"><strong>{escaped_cid}</strong></td><td class=\"col-nowrap\"><span class=\"{stage_cls}\">{}</span></td><td class=\"col-nowrap\">{done}/{total}</td><td>{deps}</td><td>{launch_cell}</td></tr>",
        crate::cockpit::core::util::escape_html(stage),
    )
}

fn format_change_deps(ch: &serde_json::Value) -> String {
    ch.get("depends_on")
        .and_then(serde_json::Value::as_array)
        .map(|arr| {
            let items: Vec<String> = arr
                .iter()
                .take(2)
                .filter_map(serde_json::Value::as_str)
                .map(crate::cockpit::core::util::escape_html)
                .collect();
            let extra = arr.len().saturating_sub(items.len());
            if items.is_empty() {
                "-".to_owned()
            } else if extra > 0 {
                format!("{}, +{extra}", items.join(", "))
            } else {
                items.join(", ")
            }
        })
        .unwrap_or_else(|| "-".to_owned())
}

fn render_change_launch_cell(
    repository: &str,
    change_id: &str,
    has_checkout: bool,
    ctx: &ChangesContext<'_>,
) -> String {
    let Some(cap) = ctx.op_cap else {
        return String::new();
    };
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    let dag_input = kiln_core::fleet::action_witnesses::SlurmCairnDagInput {
        candidates: ctx.candidates,
        repository,
        root_change_id: Some(change_id),
        project_has_checkout: has_checkout,
        agent_kind: Some("omp"),
        partition: None,
        cpus: None,
        memory_mb: None,
        time_limit_minutes: None,
        slurm: ctx.slurm_readiness,
    };
    match kiln_core::fleet::action_witnesses::prove_slurm_cairn_dag_launch(&web_auth, &dag_input) {
        Ok(witness) => crate::cockpit::controls::buttons::render_slurm_cairn_dag_form(
            cap,
            &witness,
            ctx.partition_select,
            ctx.hidden_modules_input,
            true,
        ),
        Err(kiln_core::fleet::action_witnesses::ActionBlock::InvalidInput { .. }) => String::new(),
        Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
    }
}
