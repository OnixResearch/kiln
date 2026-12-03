//! Per-node DAG progression and live Slurm submission helpers.

pub(super) struct WaveSubmitContext<'a> {
    pub(super) slurm: &'a crate::slurm::SlurmClusterBridge,
    pub(super) repository: &'a str,
    pub(super) checkout: &'a std::path::Path,
    pub(super) agent_kind: &'static str,
    pub(super) resources: &'a super::bounds::DagResources,
    pub(super) is_dry_run: bool,
    pub(super) actor: &'a str,
    pub(super) now_ms: u64,
}

pub(super) struct WaveProgress {
    pub(super) nodes: Vec<kiln_fleet_core::wire_types::SlurmCairnDagNodeDto>,
    pub(super) submitted_count: usize,
    pub(super) skipped_count: usize,
    pub(super) active_dep_tokens: std::collections::BTreeMap<String, Vec<String>>,
}

struct LiveNodeSpec {
    change: crate::cairn_lifecycle::CairnChangeSummary,
    stage: String,
    command: Vec<String>,
    resolved_parents: Vec<String>,
    dependency_expr: Option<String>,
}

fn collect_parent_tokens(
    depends_on: &[String],
    active_dep_tokens: &std::collections::BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let max_parents = crate::slurm::MAX_SLURM_DEPENDS_ON_JOBS.saturating_add(1);
    let mut resolved_parents = Vec::new();
    let mut seen_parents = std::collections::BTreeSet::new();
    for dep in depends_on {
        if let Some(tokens) = active_dep_tokens.get(dep) {
            for tok in tokens {
                if resolved_parents.len() >= max_parents {
                    return resolved_parents;
                }
                if seen_parents.insert(tok.clone()) {
                    resolved_parents.push(tok.clone());
                }
            }
        }
    }
    resolved_parents
}

pub(super) fn process_dag_node(
    ctx: &WaveSubmitContext<'_>,
    change: crate::cairn_lifecycle::CairnChangeSummary,
    progress: &mut WaveProgress,
) -> Result<(), super::super::fault::CairnDagError> {
    let stage = super::super::shell::cairn_stage_str(change.stage).to_owned();
    let resolved_parents = collect_parent_tokens(&change.depends_on, &progress.active_dep_tokens);

    if kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(change.task_done, change.task_total)
    {
        progress.skipped_count = progress.skipped_count.saturating_add(1);
        progress
            .active_dep_tokens
            .insert(change.change_id.clone(), resolved_parents);
        progress
            .nodes
            .push(kiln_fleet_core::wire_types::SlurmCairnDagNodeDto {
                change_id: change.change_id,
                stage,
                depends_on: change.depends_on,
                slurm_job_id: None,
                correlation_id: None,
                dependency_expr: None,
                skipped_reason: Some("all_tasks_completed".to_owned()),
            });
        return Ok(());
    }

    if resolved_parents.len() > crate::slurm::MAX_SLURM_DEPENDS_ON_JOBS {
        return Err(super::super::fault::CairnDagError::InvalidInput {
            code: "slurm_dependency_invalid",
            message: format!(
                "cairn change `{}` has {} active parent jobs (max {})",
                change.change_id,
                resolved_parents.len(),
                crate::slurm::MAX_SLURM_DEPENDS_ON_JOBS
            ),
        });
    }

    let command = super::super::shell::build_cairn_agent_command(
        ctx.agent_kind,
        ctx.repository,
        &change.change_id,
        ctx.checkout,
    )?;
    let dependency_expr =
        (!resolved_parents.is_empty()).then(|| format!("afterok:{}", resolved_parents.join(":")));

    if ctx.is_dry_run {
        progress
            .active_dep_tokens
            .insert(change.change_id.clone(), vec![change.change_id.clone()]);
        progress
            .nodes
            .push(kiln_fleet_core::wire_types::SlurmCairnDagNodeDto {
                change_id: change.change_id,
                stage,
                depends_on: change.depends_on,
                slurm_job_id: None,
                correlation_id: None,
                dependency_expr,
                skipped_reason: None,
            });
        return Ok(());
    }

    submit_live_dag_node(
        ctx,
        LiveNodeSpec {
            change,
            stage,
            command,
            resolved_parents,
            dependency_expr,
        },
        progress,
    )
}

fn submit_live_dag_node(
    ctx: &WaveSubmitContext<'_>,
    spec: LiveNodeSpec,
    progress: &mut WaveProgress,
) -> Result<(), super::super::fault::CairnDagError> {
    let job_label: String = format!("cairn-{}", spec.change.change_id)
        .chars()
        .take(crate::slurm::MAX_SLURM_JOB_LABEL_BYTES)
        .collect();
    let submit_req = kiln_fleet_core::wire_types::SlurmSubmitRequest {
        partition: ctx.resources.partition.clone(),
        cpus: ctx.resources.cpus,
        memory_mb: ctx.resources.memory_mb,
        gpus: 0,
        time_limit_minutes: ctx.resources.time_limit_minutes,
        command: spec.command,
        work_id: None,
        tenant: None,
        job_label: Some(job_label),
        expected_rv: None,
        depends_on_job_ids: spec.resolved_parents,
        // Do not pin `--chdir` to the coordinator's local checkout path because
        // remote Slurm compute nodes (e.g. `aspen1`) may not have that checkout
        // locally; `shell.rs` resolves a worktree or clones the repo into `$WT`.
        working_dir: None,
        repository: Some(ctx.repository.to_owned()),
        change_id: Some(spec.change.change_id.clone()),
    };
    let submitted = ctx.slurm.submit_job(&submit_req, ctx.actor, ctx.now_ms)?;
    let numeric_job_id = match submitted.external_ref.strip_prefix("slurm:") {
        Some(stripped) => stripped.to_owned(),
        None => submitted.external_ref.clone(),
    };
    progress
        .active_dep_tokens
        .insert(spec.change.change_id.clone(), vec![numeric_job_id.clone()]);
    progress.submitted_count = progress.submitted_count.saturating_add(1);
    progress
        .nodes
        .push(kiln_fleet_core::wire_types::SlurmCairnDagNodeDto {
            change_id: spec.change.change_id,
            stage: spec.stage,
            depends_on: spec.change.depends_on,
            slurm_job_id: Some(numeric_job_id),
            correlation_id: Some(submitted.correlation_id),
            dependency_expr: spec.dependency_expr,
            skipped_reason: None,
        });
    Ok(())
}
