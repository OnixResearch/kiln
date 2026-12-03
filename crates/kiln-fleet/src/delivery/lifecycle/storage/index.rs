//! Repository-level change directory enumeration and launchability derivation.

fn populate_repo_launchability(
    repository: &str,
    items: &mut [super::super::model::CairnChangeSummary],
) {
    let verdicts: Vec<(bool, bool, u32, Option<String>)> = {
        let candidates: Vec<kiln_fleet_core::cairn_dag::CairnLaunchCandidate<'_>> = items
            .iter()
            .map(|change| kiln_fleet_core::cairn_dag::CairnLaunchCandidate {
                repository: change.repository.as_str(),
                change_id: change.change_id.as_str(),
                archived: change.archived,
                task_done: change.task_done,
                task_total: change.task_total,
                depends_on: change.depends_on.as_slice(),
            })
            .collect();
        items
            .iter()
            .map(|change| {
                let verdict = kiln_fleet_core::cairn_dag::evaluate_cairn_dag_launchability(
                    &candidates,
                    repository,
                    Some(change.change_id.as_str()),
                );
                let incomplete_ancestors =
                    u32::try_from(verdict.incomplete_ancestors()).unwrap_or(u32::MAX);
                (
                    verdict.is_launchable(),
                    verdict.root_ready(),
                    incomplete_ancestors,
                    verdict.block_reason().map(str::to_owned),
                )
            })
            .collect()
    };
    for (item, (is_launchable, is_root_ready, incomplete_ancestors, reason)) in
        items.iter_mut().zip(verdicts)
    {
        item.launchable = is_launchable;
        item.root_ready = is_root_ready;
        item.incomplete_ancestors = incomplete_ancestors;
        item.launch_block_reason = reason;
    }
}

pub(in crate::delivery::lifecycle) fn scan_repo_change_summaries(
    project: &crate::projects::ProjectRecord,
    should_include_archived: bool,
) -> Result<Vec<super::super::model::CairnChangeSummary>, super::super::model::CairnError> {
    let checkout = super::fsops::require_checkout(project)?;
    let cairn_root = checkout.join(".cairn");
    if !super::fsops::is_plain_dir(&cairn_root) {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let changes_dir = cairn_root.join("changes");
    if super::fsops::is_plain_dir(&changes_dir) {
        out.extend(collect_dir_change_summaries(
            &project.repository,
            &changes_dir,
            false,
        )?);
    }
    if should_include_archived {
        let archive_dir = cairn_root.join("archive");
        if super::fsops::is_plain_dir(&archive_dir) {
            out.extend(collect_dir_change_summaries(
                &project.repository,
                &archive_dir,
                true,
            )?);
        }
    }
    out.sort_by(|a, b| {
        a.archived
            .cmp(&b.archived)
            .then_with(|| a.change_id.cmp(&b.change_id))
    });
    populate_repo_launchability(&project.repository, &mut out);
    Ok(out)
}

fn collect_dir_change_summaries(
    repository: &str,
    parent: &std::path::Path,
    is_archived: bool,
) -> Result<Vec<super::super::model::CairnChangeSummary>, super::super::model::CairnError> {
    let entries = scan_valid_change_dirs(parent, is_archived)?;
    let mut out = Vec::with_capacity(
        entries
            .len()
            .min(super::super::model::MAX_CAIRN_CHANGES_SCAN),
    );
    for (change_id, path) in entries {
        if out.len() >= super::super::model::MAX_CAIRN_CHANGES_SCAN {
            break;
        }
        if let Ok(summary) =
            super::loader::read_change_summary(repository, &change_id, &path, is_archived)
        {
            out.push(summary);
        }
    }
    Ok(out)
}

pub(in crate::delivery::lifecycle) fn scan_repo_changes(
    project: &crate::projects::ProjectRecord,
    should_include_archived: bool,
) -> Result<
    Vec<(
        super::super::model::CairnChangeSummary,
        super::super::model::CairnChangeDetail,
    )>,
    super::super::model::CairnError,
> {
    let checkout = super::fsops::require_checkout(project)?;
    let cairn_root = checkout.join(".cairn");
    if !super::fsops::is_plain_dir(&cairn_root) {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    let changes_dir = cairn_root.join("changes");
    if super::fsops::is_plain_dir(&changes_dir) {
        out.extend(collect_dir_changes(
            &project.repository,
            &changes_dir,
            false,
        )?);
    }
    if should_include_archived {
        let archive_dir = cairn_root.join("archive");
        if super::fsops::is_plain_dir(&archive_dir) {
            out.extend(collect_dir_changes(
                &project.repository,
                &archive_dir,
                true,
            )?);
        }
    }
    out.sort_by(|a, b| {
        a.0.archived
            .cmp(&b.0.archived)
            .then_with(|| a.0.change_id.cmp(&b.0.change_id))
    });
    Ok(out)
}

fn collect_dir_changes(
    repository: &str,
    parent: &std::path::Path,
    is_archived: bool,
) -> Result<
    Vec<(
        super::super::model::CairnChangeSummary,
        super::super::model::CairnChangeDetail,
    )>,
    super::super::model::CairnError,
> {
    let entries = scan_valid_change_dirs(parent, is_archived)?;
    let mut out = Vec::with_capacity(
        entries
            .len()
            .min(super::super::model::MAX_CAIRN_CHANGES_SCAN),
    );
    for (change_id, path) in entries {
        if out.len() >= super::super::model::MAX_CAIRN_CHANGES_SCAN {
            break;
        }
        if let Ok(parsed) =
            super::loader::read_change_dir(repository, &change_id, &path, is_archived)
        {
            out.push(parsed);
        }
    }
    Ok(out)
}

fn scan_valid_change_dirs(
    parent: &std::path::Path,
    is_archived: bool,
) -> Result<Vec<(String, std::path::PathBuf)>, super::super::model::CairnError> {
    let entries = std::fs::read_dir(parent).map_err(|err| {
        super::super::model::CairnError::internal(
            "cairn_scan_failed",
            format!("cannot read `{}`: {err}", parent.display()),
        )
    })?;
    let mut dirs: Vec<std::path::PathBuf> = entries
        .take(super::super::model::MAX_CAIRN_CHANGES_SCAN)
        .filter_map(|entry| entry.ok().map(|val| val.path()))
        .collect();
    dirs.sort();
    let mut valid = Vec::with_capacity(dirs.len());
    for path in dirs {
        if !super::fsops::is_plain_dir(&path) {
            continue;
        }
        let Some(name) = path.file_name().and_then(|val| val.to_str()) else {
            continue;
        };
        let raw_id = if is_archived {
            super::super::rules::strip_archive_date_prefix(name)
        } else {
            name
        };
        if let Ok(change_id) = super::super::guards::validate_change_id(raw_id) {
            valid.push((change_id, path));
        }
    }
    Ok(valid)
}
