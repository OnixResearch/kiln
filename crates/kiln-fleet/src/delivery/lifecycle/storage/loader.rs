//! Single change directory loading, digest calculation, and summary construction.

struct LoadedChange {
    summary: super::super::model::CairnChangeSummary,
    proposal: String,
    design: String,
    tasks: String,
    task_items: Vec<super::super::model::TaskItem>,
    depends_on: Vec<String>,
    external_depends_on: Vec<String>,
    metadata_json: Option<String>,
}

fn load_change_core(
    repository: &str,
    change_id: &str,
    dir: &std::path::Path,
    is_archived: bool,
) -> Result<LoadedChange, super::super::model::CairnError> {
    let proposal_path = dir.join("proposal.md");
    let design_path = dir.join("design.md");
    let tasks_path = dir.join("tasks.md");
    let deps_path = dir.join("dependencies.json");
    let metadata_path = dir.join("metadata.json");

    let proposal = read_text_or_empty(&proposal_path)?;
    let design = read_text_or_empty(&design_path)?;
    let tasks = read_text_or_empty(&tasks_path)?;
    let deps_raw = super::fsops::read_optional_bounded(&deps_path)?;
    let meta_raw = super::fsops::read_optional_bounded(&metadata_path)?;

    let task_items = super::super::markdown::parse_task_items(&tasks);
    let (task_done, task_total) = super::super::rules::count_task_progress(&task_items);
    let stage =
        super::super::markdown::classify_stage(is_archived, &proposal, &design, &tasks, task_total);
    let (parsed_meta, _) =
        cairn_core::verified::repo::parse_change_metadata(change_id, meta_raw.as_deref());
    let external_depends_on = parsed_meta.external_depends_on;
    let depends_on = super::super::rules::parse_dependencies(
        deps_raw.as_deref(),
        &proposal,
        meta_raw.as_deref(),
    );
    let summary_text = super::super::markdown::extract_summary(&proposal, change_id);
    let updated_ms = super::fsops::latest_mtime_ms(&[
        dir,
        &proposal_path,
        &design_path,
        &tasks_path,
        &deps_path,
        &metadata_path,
    ]);
    let is_tasks_complete =
        kiln_fleet_core::cairn_dag::cairn_change_tasks_complete(task_done, task_total);
    let (is_launchable, launch_block_reason) =
        compute_launchability(is_archived, is_tasks_complete);

    let summary = super::super::model::CairnChangeSummary {
        repository: repository.to_owned(),
        change_id: change_id.to_owned(),
        stage,
        archived: is_archived,
        has_proposal: !proposal.trim().is_empty(),
        has_design: !design.trim().is_empty(),
        has_tasks: !tasks.trim().is_empty(),
        task_done,
        task_total,
        tasks_complete: is_tasks_complete,
        launchable: is_launchable,
        root_ready: is_launchable,
        incomplete_ancestors: 0,
        launch_block_reason,
        depends_on: depends_on.clone(),
        summary: summary_text,
        updated_ms,
    };

    Ok(LoadedChange {
        summary,
        proposal,
        design,
        tasks,
        task_items,
        depends_on,
        external_depends_on,
        metadata_json: meta_raw,
    })
}

fn read_text_or_empty(path: &std::path::Path) -> Result<String, super::super::model::CairnError> {
    if let Some(text) = super::fsops::read_optional_bounded(path)? {
        return Ok(text);
    }
    Ok(String::new())
}

fn compute_launchability(is_archived: bool, is_tasks_complete: bool) -> (bool, Option<String>) {
    if is_archived {
        (
            false,
            kiln_fleet_core::cairn_dag::CairnDagLaunchability::RootArchived
                .block_reason()
                .map(str::to_owned),
        )
    } else if is_tasks_complete {
        (
            false,
            kiln_fleet_core::cairn_dag::CairnDagLaunchability::AllTasksCompleted {
                active_nodes: 1,
            }
            .block_reason()
            .map(str::to_owned),
        )
    } else {
        (true, None)
    }
}

fn compute_digests(proposal: &str, design: &str, tasks: &str) -> (String, String, String, String) {
    let proposal_blake3 = blake3::hash(proposal.as_bytes()).to_hex().to_string();
    let design_blake3 = blake3::hash(design.as_bytes()).to_hex().to_string();
    let tasks_blake3 = blake3::hash(tasks.as_bytes()).to_hex().to_string();
    let mut combined = blake3::Hasher::new();
    combined.update(proposal_blake3.as_bytes());
    combined.update(b"\n");
    combined.update(design_blake3.as_bytes());
    combined.update(b"\n");
    combined.update(tasks_blake3.as_bytes());
    let content_blake3 = combined.finalize().to_hex().to_string();
    (proposal_blake3, design_blake3, tasks_blake3, content_blake3)
}

pub(in crate::delivery::lifecycle) fn read_change_summary(
    repository: &str,
    change_id: &str,
    dir: &std::path::Path,
    is_archived: bool,
) -> Result<super::super::model::CairnChangeSummary, super::super::model::CairnError> {
    load_change_core(repository, change_id, dir, is_archived).map(|loaded| loaded.summary)
}

pub(in crate::delivery::lifecycle) fn read_change_dir(
    repository: &str,
    change_id: &str,
    dir: &std::path::Path,
    is_archived: bool,
) -> Result<
    (
        super::super::model::CairnChangeSummary,
        super::super::model::CairnChangeDetail,
    ),
    super::super::model::CairnError,
> {
    let loaded = load_change_core(repository, change_id, dir, is_archived)?;
    let specs = super::fsops::collect_specs(dir);
    let delta_spec_docs = super::fsops::collect_spec_docs(dir, &specs);
    let (proposal_blake3, design_blake3, tasks_blake3, content_blake3) =
        compute_digests(&loaded.proposal, &loaded.design, &loaded.tasks);

    let detail = super::super::model::CairnChangeDetail {
        repository: repository.to_owned(),
        change_id: change_id.to_owned(),
        stage: loaded.summary.stage,
        archived: is_archived,
        tasks_complete: loaded.summary.tasks_complete,
        proposal: loaded.proposal,
        design: loaded.design,
        tasks: loaded.tasks,
        task_items: loaded.task_items,
        depends_on: loaded.depends_on,
        external_depends_on: loaded.external_depends_on,
        specs,
        metadata_json: loaded.metadata_json,
        delta_spec_docs,
        proposal_blake3,
        design_blake3,
        tasks_blake3,
        content_blake3,
    };

    Ok((loaded.summary, detail))
}
