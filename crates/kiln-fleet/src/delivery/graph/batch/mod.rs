//! Slurm coding-agent DAG wave planning and topological job submission.

mod bounds;
mod steps;

fn load_ordered_changes(
    project: &crate::projects::ProjectRecord,
    req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
) -> Result<Vec<crate::cairn_lifecycle::CairnChangeSummary>, super::fault::CairnDagError> {
    let (changes, _) = crate::cairn_lifecycle::list_changes(
        std::slice::from_ref(project),
        Some(&project.repository),
        false,
    )?;
    let ordered = match super::topo::plan_cairn_dag_order(&changes, req.root_change_id.as_deref()) {
        Ok(ordered) => ordered,
        Err(super::fault::CairnDagError::NotFound { code, message }) => {
            if let Some(raw_root) = req.root_change_id.as_deref()
                && let Ok(valid_root) = crate::cairn_lifecycle::validate_change_id(raw_root)
                && crate::cairn_lifecycle::get_detail(project, &valid_root, true).is_ok()
            {
                return Err(super::fault::CairnDagError::InvalidInput {
                    code: "cairn_dag_root_archived",
                    message: format!(
                        "cairn change `{valid_root}` is archived and cannot be launched"
                    ),
                });
            }
            return Err(super::fault::CairnDagError::NotFound { code, message });
        }
        Err(err) => return Err(err),
    };
    if ordered.is_empty() {
        return Err(super::fault::CairnDagError::InvalidInput {
            code: "cairn_dag_empty",
            message: format!(
                "repository `{}` has no active cairn changes to launch",
                project.repository
            ),
        });
    }
    if !req.dry_run
        && ordered.iter().all(|change| {
            kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(
                change.task_done,
                change.task_total,
            )
        })
    {
        return Err(super::fault::CairnDagError::InvalidInput {
            code: "cairn_dag_no_launchable_changes",
            message: format!(
                "all {} active cairn changes in `{}` already have completed tasks",
                ordered.len(),
                project.repository
            ),
        });
    }
    if !req.dry_run
        && let Some(raw_root) = req.root_change_id.as_deref()
        && let Ok(valid_root) = crate::cairn_lifecycle::validate_change_id(raw_root)
        && ordered.iter().any(|change| {
            change.change_id == valid_root
                && kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(
                    change.task_done,
                    change.task_total,
                )
        })
    {
        return Err(super::fault::CairnDagError::Conflict {
            code: "cairn_dag_root_completed",
            message: format!(
                "cairn change `{valid_root}` already has all tasks complete — archive it or launch its incomplete prerequisites directly"
            ),
        });
    }
    Ok(ordered)
}

/// Plan and optionally launch a Slurm coding-agent DAG wave for one enrolled
/// project's active Cairn changes in topological order.
///
/// - When `req.dry_run == true`, validates every input, plans the topological
///   DAG order, validates command construction, and returns planned nodes with
///   simulated `afterok:<parent_change_id>` dependencies WITHOUT invoking `sbatch`.
/// - When `req.dry_run == false`, submits each non-completed change in
///   topological order via [`crate::slurm::SlurmClusterBridge::submit_job`], chaining parent
///   numeric Slurm job IDs with `--dependency=afterok:<parent_ids>` and setting
///   `--chdir=<checkout>`.
///
/// # Errors
/// Returns [`super::fault::CairnDagError`] on unknown/invalid project, missing checkout,
/// invalid agent kind or resource bounds, missing `root_change_id`, dependency
/// cycle, unconfigured Slurm (live launch), or `sbatch` failure.
pub fn launch_slurm_cairn_dag(
    projects: &crate::projects::ProjectRegistry,
    slurm: &crate::slurm::SlurmClusterBridge,
    req: &kiln_fleet_core::wire_types::SlurmCairnDagLaunchRequest,
    actor: &str,
    now_ms: u64,
) -> Result<kiln_fleet_core::wire_types::SlurmCairnDagLaunchResponse, super::fault::CairnDagError> {
    let agent_kind = super::topo::validate_cairn_agent_kind(req.agent_kind.as_deref())?;
    let project = projects.get(&req.repository)?;
    let checkout =
        project
            .checkout
            .as_deref()
            .ok_or_else(|| super::fault::CairnDagError::InvalidInput {
                code: "cairn_checkout_missing",
                message: format!(
                    "project `{}` has no configured local checkout path",
                    project.repository
                ),
            })?;
    let ordered = load_ordered_changes(&project, req)?;
    let resources = bounds::resolve_dag_resources(slurm, req)?;
    let ordered_ids: Vec<String> = ordered.iter().map(|c| c.change_id.clone()).collect();
    let wave_id = super::topo::deterministic_cairn_wave_id(
        &project.repository,
        agent_kind,
        &ordered_ids,
        now_ms,
    );

    let ctx = steps::WaveSubmitContext {
        slurm,
        repository: &project.repository,
        checkout,
        agent_kind,
        resources: &resources,
        is_dry_run: req.dry_run,
        actor,
        now_ms,
    };
    let mut progress = steps::WaveProgress {
        nodes: Vec::with_capacity(ordered.len()),
        submitted_count: 0,
        skipped_count: 0,
        active_dep_tokens: std::collections::BTreeMap::new(),
    };
    for change in ordered {
        steps::process_dag_node(&ctx, change, &mut progress)?;
    }

    crate::log::info(
        "slurm.cairn_dag_launched",
        serde_json::json!({
            "actor": actor,
            "wave_id": wave_id,
            "repository": project.repository,
            "agent_kind": agent_kind,
            "partition": resources.partition,
            "dry_run": req.dry_run,
            "submitted_count": progress.submitted_count,
            "skipped_count": progress.skipped_count,
            "total_nodes": progress.nodes.len(),
        }),
    );

    Ok(kiln_fleet_core::wire_types::SlurmCairnDagLaunchResponse {
        wave_id,
        repository: project.repository,
        agent_kind: agent_kind.to_owned(),
        partition: resources.partition,
        dry_run: req.dry_run,
        submitted_count: progress.submitted_count,
        skipped_count: progress.skipped_count,
        nodes: progress.nodes,
    })
}
