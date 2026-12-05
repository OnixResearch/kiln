/// Render the Cairn Projects cockpit panel (pure HTML, strict escaping, zero
/// inline JS).
#[must_use]
pub fn render_cairn_section(cairn_json: Option<&serde_json::Value>) -> String {
    let op_cap = kiln_core::fleet::action_witnesses::prove_operator_capability(true, true).ok();
    render_cairn_section_with_options(op_cap.as_ref(), cairn_json, None, &[], "")
}

fn render_partition_select(slurm_partitions: &[String]) -> String {
    if slurm_partitions.is_empty() {
        return String::new();
    }
    let mut opts = String::from("<option value=\"\" selected>partition: default</option>");
    for part in slurm_partitions {
        let ep = crate::cockpit::core::util::escape_html(part);
        opts.push_str(&format!("<option value=\"{ep}\">{ep}</option>"));
    }
    format!(
        "<select name=\"partition\" aria-label=\"Slurm partition\" class=\"field\">{opts}</select>"
    )
}

pub(in crate::cockpit) fn render_cairn_section_with_options(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    cairn_json: Option<&serde_json::Value>,
    slurm_readiness: Option<&kiln_core::fleet::action_witnesses::SlurmReadiness>,
    slurm_partitions: &[String],
    hidden_modules_input: &str,
) -> String {
    let projects: Option<&[serde_json::Value]> = cairn_json.and_then(|v| {
        v.get("projects")
            .and_then(serde_json::Value::as_array)
            .or_else(|| v.as_array())
            .map(Vec::as_slice)
    });
    let changes: Option<&[serde_json::Value]> = cairn_json
        .and_then(|v| v.get("changes"))
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice);
    let enrolled_count = projects.map_or(0, <[serde_json::Value]>::len);
    let sync_all_form = render_sync_all_control(op_cap, enrolled_count, hidden_modules_input);
    let Some(rows) = projects.filter(|arr| !arr.is_empty()) else {
        let empty_msg = if cairn_json.is_some() {
            "No Cairn projects reported."
        } else {
            "Cairn projects telemetry unavailable."
        };
        return format!(
            "<section class=\"card\"><div class=\"row\"><div class=\"card-title\">CAIRN PROJECTS (0)</div><div class=\"actions\">{sync_all_form}</div></div><div class=\"muted\">{empty_msg}</div></section>"
        );
    };
    let project_count = rows.len();
    let total_open_changes = count_open_changes(changes);
    let total_changes_badge = if total_open_changes > 0 {
        format!(" <span class=\"pill ok\">{total_open_changes} OPEN CHANGES</span>")
    } else {
        String::new()
    };
    let partition_select = render_partition_select(slurm_partitions);
    let owned_candidates = super::rollup::build_cairn_candidates(changes);
    let candidates: Vec<kiln_core::fleet::cairn_dag::CairnLaunchCandidate<'_>> = owned_candidates
        .iter()
        .map(super::rollup::OwnedCandidate::as_candidate)
        .collect();
    let ctx = super::ledger::ChangesContext {
        op_cap,
        candidates: &candidates,
        slurm_readiness,
        partition_select: &partition_select,
        hidden_modules_input,
    };
    let limit = crate::cockpit::core::constants::MAX_DISPLAYED_CAIRN_PROJECTS;
    let mut remaining_inline_changes = crate::cockpit::core::constants::MAX_INLINE_ROWS;
    let mut displayed_inline_changes = 0usize;
    let mut projects_html = String::new();
    for proj in rows.iter().take(limit) {
        let (row_html, shown) =
            render_project_row(proj, changes, &ctx, &mut remaining_inline_changes);
        displayed_inline_changes = displayed_inline_changes.saturating_add(shown);
        projects_html.push_str(&row_html);
    }
    if project_count > limit {
        projects_html.push_str(&format!(
            "<div class=\"muted mono\">Showing {limit} of {project_count} enrolled projects.</div>"
        ));
    }
    let changes_cap_badge = if total_open_changes > displayed_inline_changes {
        format!(
            " <span class=\"pill\">Showing {displayed_inline_changes} of {total_open_changes} total</span>"
        )
    } else {
        String::new()
    };
    format!(
        "<section class=\"card\"><div class=\"row\"><div class=\"row-head\"><div class=\"card-title\">CAIRN PROJECTS ({project_count})</div>{total_changes_badge}{changes_cap_badge}</div><div class=\"actions\">{sync_all_form}</div></div>{projects_html}</section>"
    )
}

fn render_sync_all_control(
    op_cap: Option<&kiln_core::fleet::action_witnesses::VerifiedOperatorCapability>,
    enrolled_count: usize,
    hidden_modules_input: &str,
) -> String {
    let Some(cap) = op_cap else {
        return String::new();
    };
    let web_auth = kiln_core::fleet::action_witnesses::CallerAuthContext::peer_operator(
        "web-operator",
        "web-service",
    );
    match kiln_core::fleet::action_witnesses::prove_projects_sync_cairns(
        &web_auth,
        enrolled_count,
        None,
    ) {
        Ok(w) => crate::cockpit::controls::buttons::render_cairn_sync_all_form(
            cap,
            &w,
            hidden_modules_input,
        ),
        Err(kiln_core::fleet::action_witnesses::ActionBlock::NoEnrolledProjects) => String::new(),
        Err(block) => crate::cockpit::controls::buttons::render_action_block_badge(&block),
    }
}

fn count_open_changes(changes: Option<&[serde_json::Value]>) -> usize {
    changes.map_or(0usize, |arr| {
        arr.iter()
            .filter(|c| {
                !c.get("archived")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false)
            })
            .count()
    })
}

fn format_project_mode_badge(proj: &serde_json::Value) -> String {
    proj.get("mode")
        .and_then(serde_json::Value::as_str)
        .map(|mode| {
            let cls = if mode.eq_ignore_ascii_case("dispatchable") {
                "pill ok"
            } else {
                "pill"
            };
            format!(
                " <span class=\"{cls}\">{}</span>",
                crate::cockpit::core::util::escape_html(mode),
            )
        })
        .unwrap_or_default()
}

fn render_project_row(
    proj: &serde_json::Value,
    changes: Option<&[serde_json::Value]>,
    ctx: &super::ledger::ChangesContext<'_>,
    remaining_inline_changes: &mut usize,
) -> (String, usize) {
    let repository = proj
        .get("repository")
        .or_else(|| proj.get("repo"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let has_checkout = proj
        .get("checkout")
        .and_then(serde_json::Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let name = proj
        .get("project")
        .or_else(|| proj.get("name"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(if repository.is_empty() {
            "project"
        } else {
            repository
        });
    let mode_badge = format_project_mode_badge(proj);
    let (open_changes, spec_count, tasks_done, tasks_total) =
        super::rollup::summarize_cairn_project(proj, repository, changes);
    let open_cls = if open_changes > 0 { "pill ok" } else { "pill" };
    let open_label = if open_changes == 1 {
        "1 OPEN CHANGE".to_owned()
    } else {
        format!("{open_changes} OPEN CHANGES")
    };
    let progress_txt = proj
        .get("progress_summary")
        .or_else(|| proj.get("progress"))
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            super::rollup::format_cairn_progress(spec_count, tasks_done, tasks_total)
        });
    let repo_html = if !repository.is_empty() && repository != name {
        format!(
            " <span class=\"muted mono\">{}</span>",
            crate::cockpit::core::util::escape_html(repository),
        )
    } else {
        String::new()
    };
    let launch_form = render_project_launch_form(repository, has_checkout, open_changes, ctx);
    let (changes_details_html, shown) = super::ledger::render_project_cairn_changes_details(
        repository,
        has_checkout,
        changes,
        ctx,
        remaining_inline_changes,
    );
    (
        format!(
            "<div class=\"row row-cairn\"><div class=\"cairn-top\"><div class=\"row-head\"><strong>{}</strong>{repo_html}{mode_badge}</div><div class=\"actions\"><span class=\"{open_cls}\">{open_label}</span><span class=\"pill\">{}</span></div></div><div class=\"cairn-controls\">{launch_form}</div>{changes_details_html}</div>",
            crate::cockpit::core::util::escape_html(name),
            crate::cockpit::core::util::escape_html(&progress_txt),
        ),
        shown,
    )
}

fn render_project_launch_form(
    repository: &str,
    has_checkout: bool,
    open_changes: u64,
    ctx: &super::ledger::ChangesContext<'_>,
) -> String {
    if kiln_core::fleet::wire_types::RepoSlug::parse(repository).is_err() {
        return String::new();
    }
    if open_changes == 0 {
        return "<span class=\"muted mono\">No open Cairn changes to launch.</span>".to_owned();
    }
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
        root_change_id: None,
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
            false,
        ),
        Err(block) => format!(
            "{} <span class=\"muted mono\">{}</span>",
            crate::cockpit::controls::buttons::render_action_block_badge(&block),
            crate::cockpit::core::util::escape_html(&block.reason()),
        ),
    }
}
