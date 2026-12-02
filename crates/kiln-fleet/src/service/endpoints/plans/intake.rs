//! Project registry listing, enrollment, Cairn auto-sync, and removal endpoints.

impl crate::gateway::core::Service {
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
