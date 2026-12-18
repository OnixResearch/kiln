//! Project registry listing, enrollment, Cairn auto-sync, and removal endpoints.

/// Leader-resolved project enrollment command committed to Raft: local checkout
/// `.cairn/changes/` scanning and git `HEAD` lookups happen ONCE on the leader.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedProjectEnrollPayload {
    repository: String,
    project: Option<String>,
    checkout: Option<String>,
    mode: kiln_fleet_core::wire_types::ProjectMode,
    expected_rv: Option<u64>,
    actor: String,
    cairn_sync: Option<crate::cairn_dag_slurm::PlannedCairnSync>,
}

/// Leader-resolved Cairn sync batch committed to Raft: local checkout scans
/// happen ONCE on the leader; replicas only admit the resolved work items.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedSyncCairnsPayload {
    repository: Option<String>,
    include_incomplete: bool,
    actor: String,
    plans: Vec<crate::cairn_dag_slurm::PlannedCairnSync>,
}

impl crate::gateway::core::Service {
    /// Resolve project enrollment and scan any local `.cairn/changes/` ONCE on
    /// the leader before proposing to Raft.
    pub(in crate::gateway) fn prepare_replicated_project_enroll(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let parsed: kiln_fleet_core::wire_types::ProjectEnrollRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::ProjectManage,
            Some(parsed.repository.as_str()),
        )?;
        let actor = principal.display_name();
        let checkout_path = parsed.checkout.as_deref().map(std::path::PathBuf::from);
        let cairn_sync = if let Some(ref checkout) = checkout_path {
            let probe_project = crate::projects::ProjectRecord {
                repository: parsed.repository.as_str().to_owned(),
                project: parsed
                    .project
                    .clone()
                    .unwrap_or_else(|| parsed.repository.as_str().to_owned()),
                checkout: Some(checkout.clone()),
                mode: super::wire_project_mode(parsed.mode),
                source: crate::projects::ProjectSource::Dynamic,
                enabled: true,
                cairn_detected: checkout.join(".cairn").is_dir(),
                added_at_ms: now_ms,
            };
            if probe_project.cairn_detected {
                self.read_work_ledger_readonly()
                    .ok()
                    .and_then(|ledger| {
                        crate::cairn_dag_slurm::plan_project_cairn_sync(
                            &probe_project,
                            &ledger,
                            crate::cairn_dag_slurm::CairnSyncOptions {
                                enrolled_actors: &self.store.enrollment.actors,
                                caller_actor: &actor,
                                include_incomplete: false,
                                now_ms,
                                capture: self.config.capture.as_ref(),
                            },
                        )
                        .ok()
                    })
            } else {
                None
            }
        } else {
            None
        };
        let payload = ResolvedProjectEnrollPayload {
            repository: parsed.repository.as_str().to_owned(),
            project: parsed.project,
            checkout: parsed.checkout,
            mode: parsed.mode,
            expected_rv: parsed.expected_rv,
            actor,
            cairn_sync,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved project enroll command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for `POST /v1/projects/enroll`: persists the
    /// project overlay and admits pre-planned Cairn work with zero local
    /// checkout scanning.
    pub(in crate::gateway) fn apply_resolved_project_enroll(
        &self,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let payload: ResolvedProjectEnrollPayload = crate::gateway::core::diag::parse_body(body)?;
        if payload.expected_rv.is_some() {
            let current_rv = self.current_fleet_rv()?;
            self.check_fleet_cas(payload.expected_rv, current_rv)?;
        }
        let checkout = payload.checkout.as_deref().map(std::path::Path::new);
        let project = self
            .projects
            .enroll(
                &payload.repository,
                payload.project.as_deref(),
                checkout,
                super::wire_project_mode(payload.mode),
                now_ms,
            )
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let cairn_import = if let Some(ref plan) = payload.cairn_sync {
            let mut pool = self.open("POST /v1/projects/enroll")?;
            let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
            Some(crate::cairn_dag_slurm::admit_planned_cairn_sync(
                plan,
                implementer,
                now_ms,
            ))
        } else {
            None
        };
        crate::log::info(
            "api.project_enrolled",
            serde_json::json!({
                "actor": payload.actor,
                "repository": project.repository,
                "mode": project.mode,
                "source": project.source,
                "cairn_imported": cairn_import.as_ref().map_or(0, |summary| summary.imported.len()),
            }),
        );
        let mut response_payload = serde_json::json!({
            "project": project,
            "outcome": "enrolled",
        });
        if let (Some(summary), Some(obj)) = (cairn_import, response_payload.as_object_mut()) {
            obj.insert("cairn_import".to_owned(), serde_json::json!(summary));
        }
        Ok(crate::http::Response::new(201, response_payload))
    }

    /// Scan local checkouts ONCE on the leader for `POST /v1/projects/sync-cairns`
    /// and embed all resolved work items into the replicated entry.
    pub(in crate::gateway) fn prepare_replicated_projects_sync_cairns(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let parsed: kiln_fleet_core::wire_types::ProjectsSyncCairnsRequest =
            if body.trim_ascii().is_empty() {
                kiln_fleet_core::wire_types::ProjectsSyncCairnsRequest {
                    repository: None,
                    include_incomplete: false,
                }
            } else {
                crate::gateway::core::diag::parse_body(body)?
            };
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::ProjectManage,
            parsed.repository.as_deref(),
        )?;
        let actor = principal.display_name();
        let ledger = self.read_work_ledger_readonly()?;
        let options = crate::cairn_dag_slurm::CairnSyncOptions {
            enrolled_actors: &self.store.enrollment.actors,
            caller_actor: &actor,
            include_incomplete: parsed.include_incomplete,
            now_ms,
            capture: self.config.capture.as_ref(),
        };
        let mut plans = Vec::new();
        if let Some(raw_repo) = parsed.repository.as_deref() {
            let project = self
                .projects
                .get(raw_repo)
                .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
            plans.push(
                crate::cairn_dag_slurm::plan_project_cairn_sync(&project, &ledger, options)
                    .map_err(crate::gateway::core::diag::mappers::cairn_dag_error_response)?,
            );
        } else {
            let all = self
                .projects
                .list()
                .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
            for project in all {
                plans.push(
                    crate::cairn_dag_slurm::plan_project_cairn_sync(&project, &ledger, options)
                        .map_err(crate::gateway::core::diag::mappers::cairn_dag_error_response)?,
                );
            }
        }
        let payload = ResolvedSyncCairnsPayload {
            repository: parsed.repository,
            include_incomplete: parsed.include_incomplete,
            actor,
            plans,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved cairn sync command: {error}"),
            )
        })
    }

    /// Plan and replicate periodic Cairn auto-import across enrolled projects
    /// through Raft when cluster mode is active. Skips proposing a Raft entry
    /// when zero new work items are discovered.
    pub(crate) fn replicate_cairn_auto_import(
        &self,
        now_ms: u64,
    ) -> Result<Option<kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse>, String> {
        let ledger = self
            .read_work_ledger_readonly()
            .map_err(|err| err.into_response().body.to_string())?;
        let options = crate::cairn_dag_slurm::CairnSyncOptions {
            enrolled_actors: &self.store.enrollment.actors,
            caller_actor: &self.config.machine,
            include_incomplete: false,
            now_ms,
            capture: self.config.capture.as_ref(),
        };
        let all = self
            .projects
            .list()
            .map_err(|err| format!("{err:?}"))?;
        let mut plans = Vec::with_capacity(all.len());
        for project in all {
            plans.push(
                crate::cairn_dag_slurm::plan_project_cairn_sync(&project, &ledger, options)
                    .map_err(|err| err.message().to_owned())?,
            );
        }
        if plans.iter().all(|plan| plan.works.is_empty()) {
            return Ok(None);
        }
        const MAX_REPLICATED_CAIRN_SYNC_BYTES: usize = 24 * 1024;
        let encoded_batches = encode_chunked_cairn_sync_batches(
            &self.config.machine,
            plans,
            MAX_REPLICATED_CAIRN_SYNC_BYTES,
        )?;
        let mut combined = kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse {
            summaries: Vec::new(),
            total_imported: 0,
            total_skipped: 0,
            total_failed: 0,
        };
        let mut replicated_any = false;
        for encoded in encoded_batches {
            let Some(response) =
                self.replicate_internal("POST", "/v1/projects/sync-cairns", &encoded, now_ms)?
            else {
                return Ok(if replicated_any { Some(combined) } else { None });
            };
            if !(200..300).contains(&response.status) {
                return Err(response.body.to_string());
            }
            let parsed: kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse =
                serde_json::from_value(response.body)
                    .map_err(|err| format!("cannot decode auto-import cairn sync response: {err}"))?;
            replicated_any = true;
            combined.total_imported = combined.total_imported.saturating_add(parsed.total_imported);
            combined.total_skipped = combined.total_skipped.saturating_add(parsed.total_skipped);
            combined.total_failed = combined.total_failed.saturating_add(parsed.total_failed);
            combined.summaries.extend(parsed.summaries);
        }
        Ok(if replicated_any { Some(combined) } else { None })
    }

    /// Deterministic replica apply for `POST /v1/projects/sync-cairns`: admits
    /// pre-planned work items into SQLite with zero checkout scanning.
    pub(in crate::gateway) fn apply_resolved_projects_sync_cairns(
        &self,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let payload: ResolvedSyncCairnsPayload = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/projects/sync-cairns")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let mut summaries = Vec::with_capacity(payload.plans.len());
        let mut total_imported = 0usize;
        let mut total_skipped = 0usize;
        let mut total_failed = 0usize;
        for plan in &payload.plans {
            let summary =
                crate::cairn_dag_slurm::admit_planned_cairn_sync(plan, implementer, now_ms);
            total_imported = total_imported.saturating_add(summary.imported.len());
            total_skipped = total_skipped.saturating_add(summary.skipped.len());
            total_failed = total_failed.saturating_add(summary.failed.len());
            summaries.push(summary);
        }
        let response = kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse {
            summaries,
            total_imported,
            total_skipped,
            total_failed,
        };
        crate::log::info(
            "api.projects_cairns_synced",
            serde_json::json!({
                "actor": payload.actor,
                "repository": payload.repository,
                "include_incomplete": payload.include_incomplete,
                "total_imported": response.total_imported,
                "total_skipped": response.total_skipped,
                "total_failed": response.total_failed,
            }),
        );
        Ok(crate::http::Response::new(200, serde_json::json!(response)))
    }

    fn read_work_ledger_readonly(
        &self,
    ) -> Result<kiln_impl_core::WorkLedger, crate::gateway::core::ReplyErr> {
        if let Ok(mut reader) = self.store.open_read_only_snapshot()
            && let Ok(ledger) = reader.work()
        {
            return Ok(ledger);
        }
        let mut reader = self
            .store
            .open_coordinator()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        reader
            .work()
            .map_err(|error| crate::gateway::core::diag::store_error(&error).into())
    }

    pub(in crate::gateway) fn list_projects(
        &self,
        request: &crate::http::Request,
    ) -> crate::gateway::core::Handled {
        let projects = self
            .projects
            .list()
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let payload = serde_json::json!({ "projects": projects });
        let rv = self.current_fleet_rv().unwrap_or(0);
        let etag = crate::gateway::core::diag::compute_json_etag("proj", rv, &payload);
        if request.matches_etag(&etag) {
            return Ok(crate::http::Response::not_modified(etag));
        }
        Ok(crate::http::Response::new(200, payload).with_etag(etag))
    }

    pub(in crate::gateway) fn enroll_project(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::ProjectEnrollRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::ProjectManage,
            Some(parsed.repository.as_str()),
        )?;
        if parsed.expected_rv.is_some() {
            let current_rv = self.current_fleet_rv()?;
            self.check_fleet_cas(parsed.expected_rv, current_rv)?;
        }
        let checkout = parsed.checkout.as_deref().map(std::path::Path::new);
        let project = self
            .projects
            .enroll(
                parsed.repository.as_str(),
                parsed.project.as_deref(),
                checkout,
                super::wire_project_mode(parsed.mode),
                now_ms,
            )
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let actor = principal.display_name();
        let cairn_import = self.import_enrolled_cairns(&project, &actor, now_ms);
        crate::log::info(
            "api.project_enrolled",
            serde_json::json!({
                "actor": actor,
                "repository": project.repository,
                "mode": project.mode,
                "source": project.source,
                "cairn_imported": cairn_import.as_ref().map_or(0, |summary| summary.imported.len()),
            }),
        );
        let mut payload = serde_json::json!({
            "project": project,
            "outcome": "enrolled",
        });
        if let (Some(summary), Some(obj)) = (cairn_import, payload.as_object_mut()) {
            obj.insert("cairn_import".to_owned(), serde_json::json!(summary));
        }
        Ok(crate::http::Response::new(201, payload))
    }

    fn import_enrolled_cairns(
        &self,
        project: &crate::projects::ProjectRecord,
        actor: &str,
        now_ms: u64,
    ) -> Option<kiln_fleet_core::wire_types::CairnAutoImportSummaryDto> {
        if !project.cairn_detected {
            return None;
        }
        let Ok(mut pool) = self.open("POST /v1/projects/enroll") else {
            return None;
        };
        let Ok(implementer) = crate::gateway::core::checked_out_mut(&mut pool) else {
            return None;
        };
        match crate::cairn_dag_slurm::sync_project_cairns(
            project,
            implementer,
            crate::cairn_dag_slurm::CairnSyncOptions {
                enrolled_actors: &self.store.enrollment.actors,
                caller_actor: actor,
                include_incomplete: false,
                now_ms,
                capture: self.config.capture.as_ref(),
            },
        ) {
            Ok(summary) => Some(summary),
            Err(err) => {
                crate::log::warn(
                    "api.project_enroll_cairn_import_failed",
                    serde_json::json!({
                        "repository": project.repository,
                        "error": err.message(),
                    }),
                );
                None
            }
        }
    }

    pub(in crate::gateway) fn projects_sync_cairns(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::ProjectsSyncCairnsRequest =
            if body.trim_ascii().is_empty() {
                kiln_fleet_core::wire_types::ProjectsSyncCairnsRequest {
                    repository: None,
                    include_incomplete: false,
                }
            } else {
                crate::gateway::core::diag::parse_body(body)?
            };
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::ProjectManage,
            parsed.repository.as_deref(),
        )?;
        let actor = principal.display_name();
        let response = self.sync_cairns_scope(&parsed, &actor, now_ms)?;
        crate::log::info(
            "api.projects_cairns_synced",
            serde_json::json!({
                "actor": actor,
                "repository": parsed.repository,
                "include_incomplete": parsed.include_incomplete,
                "total_imported": response.total_imported,
                "total_skipped": response.total_skipped,
                "total_failed": response.total_failed,
            }),
        );
        Ok(crate::http::Response::new(200, serde_json::json!(response)))
    }

    fn sync_cairns_scope(
        &self,
        parsed: &kiln_fleet_core::wire_types::ProjectsSyncCairnsRequest,
        actor: &str,
        now_ms: u64,
    ) -> Result<
        kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse,
        crate::gateway::core::ReplyErr,
    > {
        let mut pool = self.open("POST /v1/projects/sync-cairns")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        if let Some(raw_repo) = parsed.repository.as_deref() {
            let project = self
                .projects
                .get(raw_repo)
                .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
            let summary = crate::cairn_dag_slurm::sync_project_cairns(
                &project,
                implementer,
                crate::cairn_dag_slurm::CairnSyncOptions {
                    enrolled_actors: &self.store.enrollment.actors,
                    caller_actor: actor,
                    include_incomplete: parsed.include_incomplete,
                    now_ms,
                    capture: self.config.capture.as_ref(),
                },
            )
            .map_err(crate::gateway::core::diag::mappers::cairn_dag_error_response)?;
            let total_imported = summary.imported.len();
            let total_skipped = summary.skipped.len();
            let total_failed = summary.failed.len();
            return Ok(kiln_fleet_core::wire_types::ProjectsSyncCairnsResponse {
                summaries: vec![summary],
                total_imported,
                total_skipped,
                total_failed,
            });
        }
        crate::cairn_dag_slurm::sync_all_enrolled_cairns(
            &self.projects,
            implementer,
            crate::cairn_dag_slurm::CairnSyncOptions {
                enrolled_actors: &self.store.enrollment.actors,
                caller_actor: actor,
                include_incomplete: parsed.include_incomplete,
                now_ms,
                capture: self.config.capture.as_ref(),
            },
        )
        .map_err(|error| {
            crate::gateway::core::diag::mappers::cairn_dag_error_response(error).into()
        })
    }

    pub(in crate::gateway) fn remove_project(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::ProjectRemoveRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::ProjectManage,
            Some(parsed.repository.as_str()),
        )?;
        if parsed.expected_rv.is_some() {
            let current_rv = self.current_fleet_rv()?;
            self.check_fleet_cas(parsed.expected_rv, current_rv)?;
        }
        let canonical = parsed.repository.as_str();
        let cancelled_work = if parsed.cancel_queued_work {
            self.cancel_project_work(canonical, now_ms)?
        } else {
            0
        };
        let repository = self
            .projects
            .remove(canonical)
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let actor = principal.display_name();
        crate::log::info(
            "api.project_removed",
            serde_json::json!({
                "actor": actor,
                "repository": repository,
                "cancelled_work": cancelled_work,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "repository": repository,
                "outcome": "removed",
                "cancelled_work": cancelled_work,
            }),
        ))
    }

    fn cancel_project_work(
        &self,
        canonical: &str,
        now_ms: u64,
    ) -> Result<usize, crate::gateway::core::ReplyErr> {
        let mut pool = self.open("POST /v1/projects/remove")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let ledger = implementer
            .work()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let mut matching_ids = Vec::with_capacity(ledger.current().count());
        for work in ledger.current() {
            if work.repository.eq_ignore_ascii_case(canonical) {
                let work_id = work.identity().map_err(|diag| {
                    crate::gateway::core::diag::store_error(&format!(
                        "{}: {}",
                        diag.code, diag.message
                    ))
                })?;
                matching_ids.push(work_id);
            }
        }
        let mut cancelled_work: usize = 0;
        for work_id in &matching_ids {
            match implementer.cancel_work(work_id, "project removed", now_ms) {
                Ok(_) => cancelled_work = cancelled_work.saturating_add(1),
                Err(err) if crate::store::error_code(&err) == Some("work_not_found") => {}
                Err(err) => {
                    return Err(
                        crate::gateway::core::diag::mappers::work_mutation_error(&err).into(),
                    );
                }
            }
        }
        Ok(cancelled_work)
    }
}

fn encode_cairn_sync_batch(
    actor: &str,
    repository: String,
    works: Vec<(String, kiln_impl_core::ImplementationWork)>,
) -> Result<Vec<u8>, String> {
    let payload = ResolvedSyncCairnsPayload {
        repository: None,
        include_incomplete: false,
        actor: actor.to_owned(),
        plans: vec![crate::cairn_dag_slurm::PlannedCairnSync {
            repository,
            total_scanned: works.len(),
            works,
            skipped: Vec::new(),
            failed: Vec::new(),
        }],
    };
    serde_json::to_vec(&payload)
        .map_err(|err| format!("cannot encode auto-import cairn sync payload: {err}"))
}

/// Split leader-planned Cairn sync work items into serialized
/// [`ResolvedSyncCairnsPayload`] batches that each fit within `max_bytes` so
/// Raft replication never exceeds the replicated command size bound.
fn encode_chunked_cairn_sync_batches(
    actor: &str,
    plans: Vec<crate::cairn_dag_slurm::PlannedCairnSync>,
    max_bytes: usize,
) -> Result<Vec<Vec<u8>>, String> {
    let mut batches = Vec::new();
    for plan in plans {
        if plan.works.is_empty() {
            continue;
        }
        let mut current_works = Vec::new();
        let mut current_encoded: Option<Vec<u8>> = None;
        for work_entry in plan.works {
            let mut trial_works = current_works.clone();
            trial_works.push(work_entry.clone());
            let trial_encoded =
                encode_cairn_sync_batch(actor, plan.repository.clone(), trial_works)?;
            if trial_encoded.len() <= max_bytes || current_works.is_empty() {
                current_works.push(work_entry);
                current_encoded = Some(trial_encoded);
            } else {
                if let Some(encoded) = current_encoded.take() {
                    batches.push(encoded);
                }
                current_works.clear();
                current_works.push(work_entry);
                current_encoded = Some(encode_cairn_sync_batch(
                    actor,
                    plan.repository.clone(),
                    current_works.clone(),
                )?);
            }
        }
        if let Some(encoded) = current_encoded.take() {
            batches.push(encoded);
        }
    }
    Ok(batches)
}

#[cfg(test)]
mod tests {
    use super::{ResolvedSyncCairnsPayload, encode_chunked_cairn_sync_batches};

    fn sample_work(
        repo: &str,
        id: &str,
        outcome_pad: usize,
    ) -> Result<(String, kiln_impl_core::ImplementationWork), String> {
        let mut outcome = format!("{id} done ");
        outcome.extend(std::iter::repeat_n('x', outcome_pad));
        let work = kiln_impl_core::ImplementationWork {
            schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
            revision: 1,
            actor: "britton-desktop".to_owned(),
            repository: repo.to_owned(),
            project: repo.to_owned(),
            base: Some(
                kiln_types::ExternalRef::new("git", "commit", &"a".repeat(40))
                    .map_err(|err| err.message)?,
            ),
            title: id.to_owned(),
            requested_outcome: outcome,
            acceptance: vec![kiln_impl_core::AcceptanceObligation {
                id: "case".to_owned(),
                statement: format!("{id} passes"),
            }],
            dependencies: Vec::new(),
            permitted_paths: vec!["crates/kiln-fleet".to_owned()],
            permitted_effects: std::collections::BTreeSet::new(),
            verification_profile: crate::base::test_content_id('b')?,
            budget: kiln_impl_core::WorkBudget {
                attempts: 2,
                minutes_per_attempt: 15,
            },
            terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
            priority: 50,
            aliases: vec![kiln_impl_core::SourceRef {
                kind: kiln_impl_core::WorkSourceKind::CairnTask,
                source: kiln_types::ExternalRef::new("cairn", "task", id)
                    .map_err(|err| err.message)?,
                native_id: id.to_owned(),
                version: crate::base::test_content_id('c')?,
            }],
        };
        Ok((id.to_owned(), work))
    }

    fn decode_batches(batches: &[Vec<u8>]) -> Result<Vec<ResolvedSyncCairnsPayload>, String> {
        batches
            .iter()
            .map(|raw| {
                serde_json::from_slice(raw)
                    .map_err(|err| format!("decode batch failed: {err}"))
            })
            .collect()
    }

    #[test]
    fn chunked_cairn_sync_skips_empty_plans() -> Result<(), String> {
        let plans = vec![crate::cairn_dag_slurm::PlannedCairnSync {
            repository: "onixresearch/kiln".to_owned(),
            works: Vec::new(),
            skipped: vec!["already-imported".to_owned()],
            failed: Vec::new(),
            total_scanned: 1,
        }];
        let batches = encode_chunked_cairn_sync_batches("britton-desktop", plans, 24 * 1024)?;
        assert!(batches.is_empty());
        Ok(())
    }

    #[test]
    fn chunked_cairn_sync_splits_at_exact_byte_boundary_and_preserves_order() -> Result<(), String>
    {
        let works = vec![
            sample_work("onixresearch/kiln", "chg-1", 400)?,
            sample_work("onixresearch/kiln", "chg-2", 400)?,
            sample_work("onixresearch/kiln", "chg-3", 400)?,
            sample_work("onixresearch/kiln", "chg-4", 400)?,
            sample_work("onixresearch/kiln", "chg-5", 400)?,
        ];
        // Measure exact size of a 2-work batch to force deterministic 2+2+1 splitting.
        let first_two = works
            .get(..2)
            .ok_or_else(|| "expected at least 2 sample works".to_owned())?
            .to_vec();
        let two_item_size = super::encode_cairn_sync_batch(
            "britton-desktop",
            "onixresearch/kiln".to_owned(),
            first_two,
        )?
        .len();
        let plan = crate::cairn_dag_slurm::PlannedCairnSync {
            repository: "onixresearch/kiln".to_owned(),
            works,
            skipped: Vec::new(),
            failed: Vec::new(),
            total_scanned: 5,
        };
        let batches =
            encode_chunked_cairn_sync_batches("britton-desktop", vec![plan], two_item_size)?;
        assert_eq!(batches.len(), 3, "expected 2+2+1 split at exact boundary");
        for batch in &batches {
            assert!(
                batch.len() <= two_item_size,
                "batch size {} exceeded limit {two_item_size}",
                batch.len()
            );
        }

        let decoded = decode_batches(&batches)?;
        let counts: Vec<usize> = decoded
            .iter()
            .map(|p| p.plans.iter().map(|pl| pl.works.len()).sum())
            .collect();
        assert_eq!(counts, vec![2, 2, 1]);
        let ids: Vec<String> = decoded
            .into_iter()
            .flat_map(|p| p.plans)
            .flat_map(|pl| pl.works)
            .map(|(id, _)| id)
            .collect();
        assert_eq!(ids, vec!["chg-1", "chg-2", "chg-3", "chg-4", "chg-5"]);
        Ok(())
    }

    #[test]
    fn chunked_cairn_sync_isolates_oversized_single_entry_and_chunks_multiple_repos()
    -> Result<(), String> {
        let oversized = sample_work("onixresearch/kiln", "chg-huge", 3000)?;
        let small_a = sample_work("onixresearch/kiln", "chg-a", 100)?;
        let small_b = sample_work("onixresearch/kiln", "chg-b", 100)?;
        let repo2_a = sample_work("onixcomputer/onix-core", "core-1", 100)?;

        let plans = vec![
            crate::cairn_dag_slurm::PlannedCairnSync {
                repository: "onixresearch/kiln".to_owned(),
                works: vec![oversized, small_a, small_b],
                skipped: Vec::new(),
                failed: Vec::new(),
                total_scanned: 3,
            },
            crate::cairn_dag_slurm::PlannedCairnSync {
                repository: "onixresearch/empty".to_owned(),
                works: Vec::new(),
                skipped: Vec::new(),
                failed: Vec::new(),
                total_scanned: 0,
            },
            crate::cairn_dag_slurm::PlannedCairnSync {
                repository: "onixcomputer/onix-core".to_owned(),
                works: vec![repo2_a],
                skipped: Vec::new(),
                failed: Vec::new(),
                total_scanned: 1,
            },
        ];

        // Limit big enough for two small items (~2 KiB) but smaller than `chg-huge`.
        let limit = 2500;
        let batches = encode_chunked_cairn_sync_batches("britton-desktop", plans, limit)?;
        assert_eq!(batches.len(), 3);
        let [b0, b1, b2] = batches.as_slice() else {
            return Err(format!("expected 3 batches, got {}", batches.len()));
        };
        assert!(b0.len() > limit, "oversized entry emitted alone");
        assert!(b1.len() <= limit);
        assert!(b2.len() <= limit);

        let decoded = decode_batches(&batches)?;
        let grouped: Vec<(String, Vec<String>)> = decoded
            .into_iter()
            .flat_map(|p| {
                assert_eq!(p.actor, "britton-desktop");
                p.plans
            })
            .map(|pl| {
                assert_eq!(pl.total_scanned, pl.works.len());
                (
                    pl.repository,
                    pl.works.into_iter().map(|(id, _)| id).collect(),
                )
            })
            .collect();
        assert_eq!(
            grouped,
            vec![
                ("onixresearch/kiln".to_owned(), vec!["chg-huge".to_owned()]),
                (
                    "onixresearch/kiln".to_owned(),
                    vec!["chg-a".to_owned(), "chg-b".to_owned()]
                ),
                (
                    "onixcomputer/onix-core".to_owned(),
                    vec!["core-1".to_owned()]
                ),
            ]
        );
        Ok(())
    }
}
