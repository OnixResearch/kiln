//! Idempotent Cairn auto-import sweeps for single projects and enrolled fleets.

struct SyncContext<'a> {
    project: &'a crate::projects::ProjectRecord,
    actor: &'a str,
    verification_profile: &'a kiln_types::ContentId,
    checkout_head: Option<&'a str>,
    include_incomplete: bool,
}

fn has_valid_changes_dir(checkout: &std::path::Path) -> bool {
    let changes_dir = checkout.join(".cairn").join("changes");
    std::fs::symlink_metadata(&changes_dir)
        .is_ok_and(|meta| !meta.file_type().is_symlink() && meta.is_dir())
}

type ExistingWorkMap = std::collections::BTreeMap<String, (u64, bool)>;

fn resolve_project_verification_profile(
    repository: &str,
    ledger: &kiln_impl_core::WorkLedger,
    capture: Option<&crate::config::CaptureConfig>,
) -> Result<kiln_types::ContentId, super::super::fault::CairnDagError> {
    if let Some(capture) = capture {
        match capture.load_repo_verification_profile(repository) {
            Ok(Some((_, id, _))) => return Ok(id),
            Ok(None) => {}
            Err(error) => {
                crate::log::warn(
                    "cairn.verification_profile_load_failed",
                    serde_json::json!({ "repository": repository, "error": error }),
                );
            }
        }
    }
    match ledger
        .current()
        .find(|existing| existing.repository == repository)
        .map(|existing| existing.verification_profile.clone())
    {
        Some(profile) => Ok(profile),
        None => super::super::draft::default_cairn_verification_profile(),
    }
}

fn load_existing_work_state(
    project: &crate::projects::ProjectRecord,
    implementer: &mut kiln_implementer::Implementer,
    capture: Option<&crate::config::CaptureConfig>,
) -> Result<(ExistingWorkMap, kiln_types::ContentId), super::super::fault::CairnDagError> {
    let ledger =
        implementer
            .work()
            .map_err(|err| super::super::fault::CairnDagError::Internal {
                code: "cairn_import_store",
                message: err,
            })?;
    let existing_by_key: std::collections::BTreeMap<String, (u64, bool)> = ledger
        .current()
        .filter_map(|work| {
            let key = work.canonical_key().ok()?.as_str().to_owned();
            let has_git_base = crate::dispatch::git_base(work).is_some();
            Some((key, (work.revision, has_git_base)))
        })
        .collect();
    let verification_profile =
        resolve_project_verification_profile(&project.repository, &ledger, capture)?;
    Ok((existing_by_key, verification_profile))
}

fn sync_one_change(
    ctx: &SyncContext<'_>,
    change: &crate::cairn_lifecycle::CairnChangeSummary,
    implementer: &mut kiln_implementer::Implementer,
    existing_by_key: &mut std::collections::BTreeMap<String, (u64, bool)>,
    summary: &mut kiln_fleet_core::wire_types::CairnAutoImportSummaryDto,
) -> Result<(), super::super::fault::CairnDagError> {
    if change.archived
        || !super::super::shell::is_cairn_change_eligible(
            change.stage,
            change.task_done,
            change.task_total,
            ctx.include_incomplete,
        )
    {
        if summary.skipped.len() < super::super::consts::MAX_SYNC_CHANGES {
            summary.skipped.push(change.change_id.clone());
        }
        return Ok(());
    }
    let probe = super::super::draft::build_cairn_auto_import_work_with_base(
        ctx.project,
        change,
        super::super::draft::AutoImportWorkOptions {
            actor: ctx.actor,
            verification_profile: ctx.verification_profile.clone(),
            base_commit: ctx.checkout_head,
            revision: 1,
        },
    )?;
    let canonical_key = match probe.canonical_key() {
        Ok(key) => key.as_str().to_owned(),
        Err(diag) => {
            if summary.failed.len() < super::super::consts::MAX_SYNC_CHANGES {
                summary.failed.push(format!(
                    "{}: {}: {}",
                    change.change_id, diag.code, diag.message
                ));
            }
            return Ok(());
        }
    };
    let work = match existing_by_key.get(&canonical_key).copied() {
        None => probe,
        Some((existing_rev, false)) if ctx.checkout_head.is_some() => {
            super::super::draft::build_cairn_auto_import_work_with_base(
                ctx.project,
                change,
                super::super::draft::AutoImportWorkOptions {
                    actor: ctx.actor,
                    verification_profile: ctx.verification_profile.clone(),
                    base_commit: ctx.checkout_head,
                    revision: existing_rev.saturating_add(1),
                },
            )?
        }
        Some(_) => {
            if summary.skipped.len() < super::super::consts::MAX_SYNC_CHANGES {
                summary.skipped.push(change.change_id.clone());
            }
            return Ok(());
        }
    };
    admit_synced_work(
        SyncedCandidate {
            change_id: &change.change_id,
            canonical_key,
            work: &work,
        },
        implementer,
        existing_by_key,
        summary,
    );
    Ok(())
}

struct SyncedCandidate<'a> {
    change_id: &'a str,
    canonical_key: String,
    work: &'a kiln_impl_core::ImplementationWork,
}

fn admit_synced_work(
    candidate: SyncedCandidate<'_>,
    implementer: &mut kiln_implementer::Implementer,
    existing_by_key: &mut std::collections::BTreeMap<String, (u64, bool)>,
    summary: &mut kiln_fleet_core::wire_types::CairnAutoImportSummaryDto,
) {
    let has_base = candidate.work.base.is_some();
    match implementer.admit(candidate.work, None) {
        Ok(
            kiln_impl_core::AdmissionDecision::Admitted { .. }
            | kiln_impl_core::AdmissionDecision::Superseded { .. },
        ) => {
            existing_by_key.insert(candidate.canonical_key, (candidate.work.revision, has_base));
            if summary.imported.len() < super::super::consts::MAX_SYNC_CHANGES {
                summary.imported.push(candidate.change_id.to_owned());
            }
        }
        Ok(
            kiln_impl_core::AdmissionDecision::Duplicate { .. }
            | kiln_impl_core::AdmissionDecision::Stale { .. },
        ) => {
            existing_by_key.insert(candidate.canonical_key, (candidate.work.revision, has_base));
            if summary.skipped.len() < super::super::consts::MAX_SYNC_CHANGES {
                summary.skipped.push(candidate.change_id.to_owned());
            }
        }
        Err(err) => {
            if summary.failed.len() < super::super::consts::MAX_SYNC_CHANGES {
                summary
                    .failed
                    .push(format!("{}: {err}", candidate.change_id));
            }
        }
    }
}

/// Leader-resolved Cairn sync batch for one project: all local checkout reads
/// and git `HEAD` lookups happen ONCE on the leader, and every replica admits
/// the resulting `works` deterministically into SQLite.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct PlannedCairnSync {
    pub repository: String,
    pub works: Vec<(String, kiln_impl_core::ImplementationWork)>,
    pub skipped: Vec<String>,
    pub failed: Vec<String>,
    pub total_scanned: usize,
}

/// Scan `project`'s local checkout `.cairn/changes/` and build the exact
/// `ImplementationWork` items to admit, without writing to SQLite.
///
/// # Errors
/// Returns [`super::super::fault::CairnDagError`] if listing Cairn changes or
/// resolving actors fails.
pub fn plan_project_cairn_sync(
    project: &crate::projects::ProjectRecord,
    ledger: &kiln_impl_core::WorkLedger,
    options: super::CairnSyncOptions<'_>,
) -> Result<PlannedCairnSync, super::super::fault::CairnDagError> {
    let mut plan = PlannedCairnSync {
        repository: project.repository.clone(),
        works: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
        total_scanned: 0,
    };
    if !project.enabled {
        return Ok(plan);
    }
    let Some(checkout) = project.checkout.as_deref() else {
        return Ok(plan);
    };
    if !has_valid_changes_dir(checkout) {
        return Ok(plan);
    }
    let (changes, _) = crate::cairn_lifecycle::list_changes(
        std::slice::from_ref(project),
        Some(&project.repository),
        false,
    )?;
    plan.total_scanned = changes.len();
    if changes.is_empty() {
        return Ok(plan);
    }
    if project.mode != crate::projects::ProjectMode::Dispatchable {
        for change in changes
            .into_iter()
            .take(super::super::consts::MAX_SYNC_CHANGES)
        {
            plan.skipped.push(change.change_id);
        }
        return Ok(plan);
    }
    let mut existing_by_key: ExistingWorkMap = ledger
        .current()
        .filter_map(|work| {
            let key = work.canonical_key().ok()?.as_str().to_owned();
            let has_git_base = crate::dispatch::git_base(work).is_some();
            Some((key, (work.revision, has_git_base)))
        })
        .collect();
    let verification_profile =
        resolve_project_verification_profile(&project.repository, ledger, options.capture)?;
    let actor =
        super::super::draft::resolve_enrolled_actor(options.enrolled_actors, options.caller_actor)?;
    let checkout_head = super::super::shell::resolve_checkout_git_head(checkout);
    for change in changes.iter().take(super::super::consts::MAX_SYNC_CHANGES) {
        if change.archived
            || !super::super::shell::is_cairn_change_eligible(
                change.stage,
                change.task_done,
                change.task_total,
                options.include_incomplete,
            )
        {
            if plan.skipped.len() < super::super::consts::MAX_SYNC_CHANGES {
                plan.skipped.push(change.change_id.clone());
            }
            continue;
        }
        let probe = super::super::draft::build_cairn_auto_import_work_with_base(
            project,
            change,
            super::super::draft::AutoImportWorkOptions {
                actor: &actor,
                verification_profile: verification_profile.clone(),
                base_commit: checkout_head.as_deref(),
                revision: 1,
            },
        )?;
        let canonical_key = match probe.canonical_key() {
            Ok(key) => key.as_str().to_owned(),
            Err(diag) => {
                if plan.failed.len() < super::super::consts::MAX_SYNC_CHANGES {
                    plan.failed.push(format!(
                        "{}: {}: {}",
                        change.change_id, diag.code, diag.message
                    ));
                }
                continue;
            }
        };
        let work = match existing_by_key.get(&canonical_key).copied() {
            None => probe,
            Some((existing_rev, false)) if checkout_head.is_some() => {
                super::super::draft::build_cairn_auto_import_work_with_base(
                    project,
                    change,
                    super::super::draft::AutoImportWorkOptions {
                        actor: &actor,
                        verification_profile: verification_profile.clone(),
                        base_commit: checkout_head.as_deref(),
                        revision: existing_rev.saturating_add(1),
                    },
                )?
            }
            Some(_) => {
                if plan.skipped.len() < super::super::consts::MAX_SYNC_CHANGES {
                    plan.skipped.push(change.change_id.clone());
                }
                continue;
            }
        };
        existing_by_key.insert(canonical_key, (work.revision, work.base.is_some()));
        plan.works.push((change.change_id.clone(), work));
    }
    Ok(plan)
}

/// Deterministically admit a leader-planned [`PlannedCairnSync`] into SQLite
/// with zero local checkout or subprocess reads.
pub fn admit_planned_cairn_sync(
    plan: &PlannedCairnSync,
    implementer: &mut kiln_implementer::Implementer,
    now_ms: u64,
) -> kiln_fleet_core::wire_types::CairnAutoImportSummaryDto {
    let mut summary = kiln_fleet_core::wire_types::CairnAutoImportSummaryDto {
        repository: plan.repository.clone(),
        imported: Vec::new(),
        skipped: plan.skipped.clone(),
        failed: plan.failed.clone(),
        total_scanned: plan.total_scanned,
        imported_at_ms: now_ms,
    };
    for (change_id, work) in &plan.works {
        match implementer.admit(work, None) {
            Ok(
                kiln_impl_core::AdmissionDecision::Admitted { .. }
                | kiln_impl_core::AdmissionDecision::Superseded { .. },
            ) => {
                if summary.imported.len() < super::super::consts::MAX_SYNC_CHANGES {
                    summary.imported.push(change_id.clone());
                }
            }
            Ok(
                kiln_impl_core::AdmissionDecision::Duplicate { .. }
                | kiln_impl_core::AdmissionDecision::Stale { .. },
            ) => {
                if summary.skipped.len() < super::super::consts::MAX_SYNC_CHANGES {
                    summary.skipped.push(change_id.clone());
                }
            }
            Err(err) => {
                if summary.failed.len() < super::super::consts::MAX_SYNC_CHANGES {
                    summary.failed.push(format!("{change_id}: {err}"));
                }
            }
        }
    }
    summary
}

/// Idempotently import eligible active Cairn changes for one enrolled project
/// into `implementer`'s durable `WorkLedger`.
///
/// Repeated sweeps NEVER duplicate existing work items because each change uses
/// a deterministic BLAKE3 canonical key (`kiln.cairn-auto-import.v1 || repo || change_id`).
///
/// # Errors
/// Returns [`super::super::fault::CairnDagError`] if listing Cairn changes or reading the work ledger fails.
pub fn sync_project_cairns(
    project: &crate::projects::ProjectRecord,
    implementer: &mut kiln_implementer::Implementer,
    options: super::CairnSyncOptions<'_>,
) -> Result<
    kiln_fleet_core::wire_types::CairnAutoImportSummaryDto,
    super::super::fault::CairnDagError,
> {
    let mut summary = kiln_fleet_core::wire_types::CairnAutoImportSummaryDto {
        repository: project.repository.clone(),
        imported: Vec::new(),
        skipped: Vec::new(),
        failed: Vec::new(),
        total_scanned: 0,
        imported_at_ms: options.now_ms,
    };
    if !project.enabled {
        return Ok(summary);
    }
    let Some(checkout) = project.checkout.as_deref() else {
        return Ok(summary);
    };
    if !has_valid_changes_dir(checkout) {
        return Ok(summary);
    }

    let (changes, _) = crate::cairn_lifecycle::list_changes(
        std::slice::from_ref(project),
        Some(&project.repository),
        false,
    )?;
    summary.total_scanned = changes.len();
    if changes.is_empty() {
        return Ok(summary);
    }
    if project.mode != crate::projects::ProjectMode::Dispatchable {
        for change in changes
            .into_iter()
            .take(super::super::consts::MAX_SYNC_CHANGES)
        {
            summary.skipped.push(change.change_id);
        }
        return Ok(summary);
    }

    let (mut existing_by_key, verification_profile) =
        load_existing_work_state(project, implementer, options.capture)?;
    let actor =
        super::super::draft::resolve_enrolled_actor(options.enrolled_actors, options.caller_actor)?;
    let checkout_head = super::super::shell::resolve_checkout_git_head(checkout);
    let ctx = SyncContext {
        project,
        actor: &actor,
        verification_profile: &verification_profile,
        checkout_head: checkout_head.as_deref(),
        include_incomplete: options.include_incomplete,
    };

    for change in changes.iter().take(super::super::consts::MAX_SYNC_CHANGES) {
        sync_one_change(
            &ctx,
            change,
            implementer,
            &mut existing_by_key,
            &mut summary,
        )?;
    }
    Ok(summary)
}

/// Sweep all enabled enrolled projects with a `.cairn/changes/` directory and
/// idempotently import their eligible active changes into `implementer`.
///
/// # Errors
/// Returns [`super::super::fault::CairnDagError`] if listing projects fails.
pub fn sync_all_enrolled_cairns(
    projects: &crate::projects::ProjectRegistry,
    implementer: &mut kiln_implementer::Implementer,
    options: super::CairnSyncOptions<'_>,
) -> Result<
    kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse,
    super::super::fault::CairnDagError,
> {
    let all = projects.list()?;
    let mut summaries = Vec::new();
    let mut total_imported = 0usize;
    let mut total_skipped = 0usize;
    let mut total_failed = 0usize;

    for project in &all {
        if summaries.len() >= super::super::consts::MAX_SYNC_PROJECTS {
            break;
        }
        if !project.enabled {
            continue;
        }
        let Some(checkout) = project.checkout.as_deref() else {
            continue;
        };
        if !has_valid_changes_dir(checkout) {
            continue;
        }
        let summary = sync_project_cairns(project, implementer, options)?;
        total_imported = total_imported.saturating_add(summary.imported.len());
        total_skipped = total_skipped.saturating_add(summary.skipped.len());
        total_failed = total_failed.saturating_add(summary.failed.len());
        summaries.push(summary);
    }

    Ok(kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse {
        summaries,
        total_imported,
        total_skipped,
        total_failed,
    })
}
