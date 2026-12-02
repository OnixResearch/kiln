//! CAS artifact updates, dependency graph mutations, and archival operations.

/// Atomically write one markdown artifact (`proposal.md`, `design.md`, or `tasks.md`).
///
/// # Errors
/// Returns `Invalid` for oversized/invalid inputs, `NotFound` when the change
/// does not exist, or `Internal` on I/O failure.
pub fn update_artifact(
    project: &crate::projects::ProjectRecord,
    raw_change_id: &str,
    artifact: super::super::model::CairnArtifactKind,
    content: &str,
) -> Result<super::super::model::CairnChangeSummary, super::super::model::CairnError> {
    update_artifact_cas(project, raw_change_id, artifact, content, None).map(|(summary, _)| summary)
}

/// Atomically write one markdown artifact with optional optimistic concurrency
/// verification (`expected_blake3`), returning `(summary, new_content_blake3)`.
///
/// # Errors
/// Returns `CasConflict` when `expected_blake3` is supplied and does not match
/// the current on-disk BLAKE3 digest, `Invalid` for invalid inputs, `NotFound`
/// when the change is missing, or `Internal` on I/O failure.
pub fn update_artifact_cas(
    project: &crate::projects::ProjectRecord,
    raw_change_id: &str,
    artifact: super::super::model::CairnArtifactKind,
    content: &str,
    expected_blake3: Option<&str>,
) -> Result<(super::super::model::CairnChangeSummary, String), super::super::model::CairnError> {
    let change_id = super::super::guards::validate_change_id(raw_change_id)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_change_id_invalid", msg))?;
    super::super::guards::validate_artifact_content(content)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_artifact_invalid", msg))?;
    let checkout = super::super::storage::fsops::require_checkout(project)?;
    let change_dir = super::super::storage::disk::resolve_change_dir(checkout, &change_id, false)?;
    let target = change_dir.join(artifact.filename());
    if let Some(expected_raw) = expected_blake3 {
        let expected = expected_raw.trim();
        let existing = super::super::storage::fsops::read_optional_bounded(&target)?;
        let current_blake3 = blake3::hash(existing.as_deref().unwrap_or("").as_bytes())
            .to_hex()
            .to_string();
        if !current_blake3.eq_ignore_ascii_case(expected) {
            return Err(super::super::model::CairnError::CasConflict {
                code: "cairn_cas_conflict",
                message: format!(
                    "cairn artifact `{}` was modified concurrently (expected {expected}, current {current_blake3})",
                    artifact.filename()
                ),
                expected_blake3: expected.to_owned(),
                current_blake3,
            });
        }
    }
    super::super::storage::disk::write_file_atomic(&target, content.as_bytes())?;
    let new_blake3 = blake3::hash(content.as_bytes()).to_hex().to_string();
    let (summary, _) = super::super::storage::loader::read_change_dir(
        &project.repository,
        &change_id,
        &change_dir,
        false,
    )?;
    Ok((summary, new_blake3))
}

/// Add or remove a dependency in `<change_id>/dependencies.json`, rejecting
/// self-dependencies, missing targets, and dependency cycles.
///
/// # Errors
/// Returns `Invalid`, `NotFound`, `Conflict` (cycle), or `Internal` on I/O failure.
pub fn update_dependency(
    project: &crate::projects::ProjectRecord,
    raw_change_id: &str,
    raw_dependency: &str,
    action: super::super::model::CairnDependAction,
) -> Result<Vec<String>, super::super::model::CairnError> {
    let change_id = super::super::guards::validate_change_id(raw_change_id)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_change_id_invalid", msg))?;
    let dependency = super::super::guards::validate_change_id(raw_dependency)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_dependency_invalid", msg))?;
    let checkout = super::super::storage::fsops::require_checkout(project)?;
    let change_dir = super::super::storage::disk::resolve_change_dir(checkout, &change_id, false)?;

    let all_items = super::super::storage::index::scan_repo_changes(project, false)?;
    let mut active_graph: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for (_, detail) in all_items {
        if active_graph.len() >= super::super::model::MAX_CAIRN_CHANGES_SCAN * 2 {
            break;
        }
        active_graph.insert(detail.change_id, detail.depends_on);
    }

    let mut current_deps: std::collections::BTreeSet<String> = match active_graph.get(&change_id) {
        Some(existing) => existing.iter().cloned().collect(),
        None => std::collections::BTreeSet::new(),
    };

    match action {
        super::super::model::CairnDependAction::Add => {
            apply_dependency_add(&change_id, dependency, &mut current_deps, &mut active_graph)?;
        }
        super::super::model::CairnDependAction::Remove => {
            current_deps.remove(&dependency);
        }
    }

    let updated: Vec<String> = current_deps.into_iter().collect();
    let encoded = serde_json::to_vec_pretty(&serde_json::json!({ "depends_on": updated }))
        .map_err(|err| {
            super::super::model::CairnError::internal("cairn_write_failed", err.to_string())
        })?;
    super::super::storage::disk::write_file_atomic(
        &change_dir.join("dependencies.json"),
        &encoded,
    )?;
    Ok(updated)
}

fn apply_dependency_add(
    change_id: &str,
    dependency: String,
    current_deps: &mut std::collections::BTreeSet<String>,
    active_graph: &mut std::collections::BTreeMap<String, Vec<String>>,
) -> Result<(), super::super::model::CairnError> {
    if change_id == dependency {
        return Err(super::super::model::CairnError::invalid(
            "cairn_depend_self",
            format!("change `{change_id}` cannot depend on itself"),
        ));
    }
    if !active_graph.contains_key(&dependency) {
        return Err(super::super::model::CairnError::invalid(
            "cairn_depend_missing",
            format!("dependency target `{dependency}` does not exist in active changes"),
        ));
    }
    if current_deps.len() >= super::super::model::MAX_CAIRN_DEPS
        && !current_deps.contains(&dependency)
    {
        return Err(super::super::model::CairnError::invalid(
            "cairn_depend_limit",
            format!(
                "dependencies cannot exceed {}",
                super::super::model::MAX_CAIRN_DEPS
            ),
        ));
    }
    current_deps.insert(dependency);
    let updated: Vec<String> = current_deps.iter().cloned().collect();
    active_graph.insert(change_id.to_owned(), updated);
    if super::super::rules::has_dependency_cycle(active_graph, change_id) {
        return Err(super::super::model::CairnError::conflict(
            "cairn_depend_cycle",
            format!("adding dependency would introduce a cycle on `{change_id}`"),
        ));
    }
    Ok(())
}

/// Atomically archive `<checkout>/.cairn/changes/<change_id>` to
/// `<checkout>/.cairn/archive/<YYYY-MM-DD>-<change_id>`.
///
/// # Errors
/// Returns `Conflict` if already archived, `NotFound` if missing, or `Internal`
/// on filesystem failure.
pub fn archive_change(
    project: &crate::projects::ProjectRecord,
    raw_change_id: &str,
    now_ms: u64,
) -> Result<String, super::super::model::CairnError> {
    let change_id = super::super::guards::validate_change_id(raw_change_id)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_change_id_invalid", msg))?;
    let checkout = super::super::storage::fsops::require_checkout(project)?;
    let src_dir = checkout.join(".cairn").join("changes").join(&change_id);

    if !super::super::storage::fsops::is_plain_dir(&src_dir) {
        if let Some(existing) =
            super::super::storage::disk::find_existing_archived_dir(checkout, &change_id)
        {
            return Err(super::super::model::CairnError::conflict(
                "cairn_already_archived",
                format!("cairn change `{change_id}` is already archived as `{existing}`"),
            ));
        }
        return Err(super::super::model::CairnError::not_found(
            "cairn_change_unknown",
            format!("cairn change `{change_id}` was not found"),
        ));
    }

    if let Some(existing) =
        super::super::storage::disk::find_existing_archived_dir(checkout, &change_id)
    {
        return Err(super::super::model::CairnError::conflict(
            "cairn_already_archived",
            format!("cairn change `{change_id}` is already archived as `{existing}`"),
        ));
    }

    let date_prefix = super::super::rules::format_archive_date_utc(now_ms);
    let archived_id = format!("{date_prefix}-{change_id}");
    let archive_root = checkout.join(".cairn").join("archive");
    std::fs::create_dir_all(&archive_root).map_err(|err| {
        super::super::storage::disk::map_io_write_error(
            "cairn_archive_failed",
            format!("cannot create archive dir `{}`", archive_root.display()),
            &err,
        )
    })?;
    let dst_dir = archive_root.join(&archived_id);
    if std::fs::symlink_metadata(&dst_dir).is_ok() {
        return Err(super::super::model::CairnError::conflict(
            "cairn_already_archived",
            format!("archive target `{archived_id}` already exists"),
        ));
    }
    std::fs::rename(&src_dir, &dst_dir).map_err(|err| {
        super::super::storage::disk::map_io_write_error(
            "cairn_archive_failed",
            "cannot move change into archive".to_owned(),
            &err,
        )
    })?;
    Ok(archived_id)
}
