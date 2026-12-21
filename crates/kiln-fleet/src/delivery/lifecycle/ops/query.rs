//! Read-only listing, detail inspection, and gate validation operations.

/// List Cairn changes across enrolled projects (or one filtered repository).
///
/// # Errors
/// Returns `Invalid` for a malformed repository filter, or `NotFound` if the
/// requested repository is not enrolled.
pub fn list_changes(
    projects: &[crate::projects::ProjectRecord],
    filter_repo: Option<&str>,
    should_include_archived: bool,
) -> Result<
    (Vec<super::super::model::CairnChangeSummary>, Vec<String>),
    super::super::model::CairnError,
> {
    let mut changes = Vec::new();
    let mut repositories = Vec::new();

    if let Some(raw_repo) = filter_repo {
        let canonical = crate::projects::validate_repo_name(raw_repo).map_err(|msg| {
            super::super::model::CairnError::invalid("cairn_repository_invalid", msg)
        })?;
        let Some(project) = projects.iter().find(|proj| proj.repository == canonical) else {
            return Err(super::super::model::CairnError::not_found(
                "cairn_repository_unknown",
                format!("project `{canonical}` is not enrolled"),
            ));
        };
        repositories.push(project.repository.clone());
        changes.extend(super::super::storage::index::scan_repo_change_summaries(
            project,
            should_include_archived,
        )?);
    } else {
        for project in projects.iter().take(super::super::model::MAX_PROJECTS_SCAN) {
            if project.checkout.is_none() {
                continue;
            }
            if let Ok(items) = super::super::storage::index::scan_repo_change_summaries(
                project,
                should_include_archived,
            ) {
                repositories.push(project.repository.clone());
                changes.extend(items);
            }
        }
    }

    changes.sort_by(|a, b| {
        a.repository
            .cmp(&b.repository)
            .then_with(|| a.archived.cmp(&b.archived))
            .then_with(|| a.change_id.cmp(&b.change_id))
    });

    Ok((changes, repositories))
}

/// Inspect one Cairn change in detail (`proposal.md`, `design.md`, `tasks.md`,
/// parsed task checklist, dependencies, and specs).
///
/// # Errors
/// Returns `Invalid` for bad inputs or unsafe paths, `NotFound` when missing.
pub fn get_detail(
    project: &crate::projects::ProjectRecord,
    raw_change_id: &str,
    is_archived: bool,
) -> Result<super::super::model::CairnChangeDetail, super::super::model::CairnError> {
    let change_id = super::super::guards::validate_change_id(raw_change_id)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_change_id_invalid", msg))?;
    let checkout = super::super::storage::fsops::require_checkout(project)?;
    let dir = super::super::storage::disk::resolve_change_dir(checkout, &change_id, is_archived)?;
    let (_, detail) = super::super::storage::loader::read_change_dir(
        &project.repository,
        &change_id,
        &dir,
        is_archived,
    )?;
    Ok(detail)
}

/// Validate structural gates, `cairn-core` policy rules, and dependency graph
/// (including `external_depends_on` blockers) for a Cairn change.
///
/// Uses the repository's `cairn-policy/generated/cairn-policy.json` when present,
/// or Cairn's embedded canonical default policy fallback otherwise.
/// If `cairn_executable` is configured, also runs `cairn validate --root <checkout> --strict`
/// and merges any diagnostics into the validation result.
///
/// # Errors
/// Returns `Invalid` for malformed identifiers or policy, or `NotFound` if the change is missing.
pub fn validate_change(
    project: &crate::projects::ProjectRecord,
    raw_change_id: &str,
    cairn_executable: Option<&std::path::Path>,
) -> Result<super::super::model::CairnValidationResult, super::super::model::CairnError> {
    validate_change_with_projects(
        project,
        std::slice::from_ref(project),
        raw_change_id,
        cairn_executable,
    )
}

/// Validate a Cairn change with cross-project `external_depends_on` blocker
/// resolution across enrolled projects.
///
/// An `external_depends_on` entry `<owner>/<repo>:<change_id>` is considered
/// resolved ONLY when an enrolled project matching `<owner>/<repo>` (case-insensitive)
/// has a local checkout containing `<change_id>` in `.cairn/archive/`.
///
/// # Errors
/// Returns `Invalid` for malformed identifiers or unreadable repo policy, or
/// `NotFound` if the change is missing.
pub fn validate_change_with_projects(
    project: &crate::projects::ProjectRecord,
    enrolled_projects: &[crate::projects::ProjectRecord],
    raw_change_id: &str,
    cairn_executable: Option<&std::path::Path>,
) -> Result<super::super::model::CairnValidationResult, super::super::model::CairnError> {
    let change_id = super::super::guards::validate_change_id(raw_change_id)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_change_id_invalid", msg))?;
    let checkout = super::super::storage::fsops::require_checkout(project)?;
    super::super::storage::disk::resolve_change_dir(checkout, &change_id, false).map(|_| ())?;

    let policy = super::super::rules::load_effective_cairn_policy(checkout)
        .map_err(|msg| super::super::model::CairnError::invalid("cairn_policy_invalid", msg))?;

    let all_items = super::super::storage::index::scan_repo_changes(project, true)?;
    let mut active_graph: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut active_details: Vec<super::super::model::CairnChangeDetail> = Vec::new();
    let mut archived_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut target_pair = None;

    for (summary, detail) in all_items {
        if summary.archived {
            if archived_ids.len() < super::super::model::MAX_CAIRN_CHANGES_SCAN * 2 {
                archived_ids.insert(summary.change_id);
            }
        } else {
            if active_graph.len() < super::super::model::MAX_CAIRN_CHANGES_SCAN * 2 {
                active_graph.insert(summary.change_id.clone(), detail.depends_on.clone());
                active_details.push(detail.clone());
            }
            if summary.change_id == change_id {
                target_pair = Some((summary, detail));
            }
        }
    }

    let Some((summary, detail)) = target_pair else {
        return Err(super::super::model::CairnError::not_found(
            "cairn_change_unknown",
            format!("cairn change `{change_id}` was not found"),
        ));
    };

    let resolved_external_deps =
        resolve_external_dependencies(&detail.external_depends_on, enrolled_projects);
    let outcome = super::super::rules::validate_change_with_cairn_core(
        &detail,
        &active_details,
        &active_graph,
        &archived_ids,
        &resolved_external_deps,
        &policy,
    );
    let mut diagnostics = ValidationDiagnostics {
        errors: outcome.errors,
        warnings: outcome.warnings,
    };

    if let Some(cairn_bin) = cairn_executable {
        run_external_validate(cairn_bin, checkout, &mut diagnostics);
    }

    Ok(super::super::model::CairnValidationResult {
        repository: project.repository.clone(),
        change_id,
        passed: diagnostics.errors.is_empty(),
        stage: summary.stage,
        errors: diagnostics.errors,
        warnings: diagnostics.warnings,
        unresolved_external_deps: outcome.unresolved_external_deps,
        task_done: summary.task_done,
        task_total: summary.task_total,
        tasks_complete: summary.tasks_complete,
    })
}

fn resolve_external_dependencies(
    external_deps: &[String],
    enrolled_projects: &[crate::projects::ProjectRecord],
) -> std::collections::BTreeSet<String> {
    let mut resolved = std::collections::BTreeSet::new();
    for ext_ref in external_deps {
        let Some((repo_part, target_change)) = ext_ref.split_once(':') else {
            continue;
        };
        let normalized_repo = repo_part.trim().to_ascii_lowercase();
        let target_change = target_change.trim();
        let Some(peer_project) = enrolled_projects
            .iter()
            .find(|proj| proj.repository.eq_ignore_ascii_case(&normalized_repo))
        else {
            continue;
        };
        let Some(peer_checkout) = peer_project.checkout.as_deref() else {
            continue;
        };
        if super::super::storage::disk::find_existing_archived_dir(peer_checkout, target_change)
            .is_some()
        {
            resolved.insert(ext_ref.clone());
        }
    }
    resolved
}

struct ValidationDiagnostics {
    errors: Vec<String>,
    warnings: Vec<String>,
}

fn run_external_validate(
    cairn_bin: &std::path::Path,
    checkout: &std::path::Path,
    diagnostics: &mut ValidationDiagnostics,
) {
    let mut child = crate::exec::Child::new(
        cairn_bin,
        checkout,
        super::super::model::CAIRN_EXEC_TIMEOUT_MS,
        super::super::model::CAIRN_EXEC_MAX_OUTPUT_BYTES,
    )
    .arg("validate")
    .arg("--root")
    .arg(checkout)
    .arg("--strict");
    if let Some(path_env) = crate::runtime::env_var_os("PATH") {
        child = child.env("PATH", path_env);
    }
    if let Some(home_env) = crate::runtime::env_var_os("HOME") {
        child = child.env("HOME", home_env);
    }
    match child.run() {
        Ok(finished) if finished.succeeded() => {}
        Ok(finished) => {
            let has_stderr_error = collect_validate_output(&finished.stderr, diagnostics);
            let has_stdout_error = collect_validate_output(&finished.stdout, diagnostics);
            if !has_stderr_error
                && !has_stdout_error
                && diagnostics.errors.len() < super::super::model::MAX_VALIDATION_DIAGNOSTICS
            {
                diagnostics.errors.push(format!(
                    "cairn validate --strict exited with {:?}",
                    finished.exit_code
                ));
            }
        }
        Err(err) => {
            if diagnostics.errors.len() < super::super::model::MAX_VALIDATION_DIAGNOSTICS {
                diagnostics
                    .errors
                    .push(format!("cairn validate --strict failed: {err}"));
            }
        }
    }
}

fn collect_validate_output(raw_bytes: &[u8], diagnostics: &mut ValidationDiagnostics) -> bool {
    let mut has_added_error = false;
    let text = String::from_utf8_lossy(raw_bytes);
    for line in text.lines() {
        let clean = line.trim();
        if clean.is_empty() {
            continue;
        }
        if clean.to_ascii_lowercase().starts_with("warning:") {
            if diagnostics.warnings.len() < super::super::model::MAX_VALIDATION_DIAGNOSTICS {
                diagnostics.warnings.push(clean.to_owned());
            }
        } else {
            if diagnostics.errors.len() < super::super::model::MAX_VALIDATION_DIAGNOSTICS {
                diagnostics.errors.push(clean.to_owned());
            }
            has_added_error = true;
        }
    }
    has_added_error
}
