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

fn scan_repo_entries<T>(
    project: &crate::projects::ProjectRecord,
    should_include_archived: bool,
    read_entry: impl Fn(
        &str,
        &str,
        &std::path::Path,
        bool,
    ) -> Result<T, super::super::model::CairnError>,
    sort_key: impl Fn(&T) -> (bool, &str),
) -> Result<Vec<T>, super::super::model::CairnError> {
    let checkout = super::fsops::require_checkout(project)?;
    let cairn_root = checkout.join(".cairn");
    if !super::fsops::is_plain_dir(&cairn_root) {
        return Ok(Vec::new());
    }

    let mut out = Vec::new();
    for (dir_name, is_archived) in [("changes", false), ("archive", true)] {
        if is_archived && !should_include_archived {
            continue;
        }
        let parent = cairn_root.join(dir_name);
        if !super::fsops::is_plain_dir(&parent) {
            continue;
        }
        let entries = scan_valid_change_dirs(&parent, is_archived)?;
        let mut collected = 0usize;
        for (change_id, path) in entries {
            if collected >= super::super::model::MAX_CAIRN_CHANGES_SCAN {
                break;
            }
            if let Ok(item) = read_entry(&project.repository, &change_id, &path, is_archived) {
                out.push(item);
                collected = collected.saturating_add(1);
            }
        }
    }
    out.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    Ok(out)
}

pub(in crate::delivery::lifecycle) fn scan_repo_change_summaries(
    project: &crate::projects::ProjectRecord,
    should_include_archived: bool,
) -> Result<Vec<super::super::model::CairnChangeSummary>, super::super::model::CairnError> {
    let mut out = scan_repo_entries(
        project,
        should_include_archived,
        super::loader::read_change_summary,
        |item| (item.archived, item.change_id.as_str()),
    )?;
    populate_repo_launchability(&project.repository, &mut out);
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
    scan_repo_entries(
        project,
        should_include_archived,
        super::loader::read_change_dir,
        |item| (item.0.archived, item.0.change_id.as_str()),
    )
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
