//! Cairn promotion into fleet work and archival endpoints.

/// Leader-resolved Cairn promotion command committed to Raft: validation,
/// witness proof, proposal parsing, and git `HEAD` resolution happen ONCE on
/// the leader so replicas only admit `work` into SQLite.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedCairnPromotePayload {
    repository: String,
    change_id: String,
    actor: String,
    work: kiln_impl_core::ImplementationWork,
}

/// Leader-resolved Cairn archive command committed to Raft: filesystem archive
/// happens ONCE on the leader, and every replica cancels matching SQLite work.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ResolvedCairnArchivePayload {
    repository: String,
    change_id: String,
    archived_id: String,
    reason: String,
    actor: String,
}

fn prove_promote_witness(
    principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
    project: &crate::projects::ProjectRecord,
    validation: &crate::cairn_lifecycle::CairnValidationResult,
    parsed: &kiln_fleet_core::wire_types::CairnPromoteRequest,
) -> Result<kiln_fleet_core::action_witnesses::VerifiedCairnPromote, crate::gateway::core::ReplyErr>
{
    let caller_display = principal.display_name();
    let auth_ctx = kiln_fleet_core::action_witnesses::CallerAuthContext {
        connected: true,
        role: principal.role,
        is_peer_operator: principal.is_admin() && principal.token_id.is_none(),
        principal: caller_display.as_str(),
        machine: principal.machine.as_str(),
        allowed_repos: principal.allowed_repos.as_slice(),
    };
    kiln_fleet_core::action_witnesses::prove_cairn_promote(
        &auth_ctx,
        &kiln_fleet_core::action_witnesses::CairnPromoteInput {
            repository: project.repository.as_str(),
            change_id: validation.change_id.as_str(),
            project_has_checkout: project.checkout.is_some(),
            is_dispatchable: project.mode == crate::projects::ProjectMode::Dispatchable,
            archived: false,
            validation_passed: validation.passed,
            task_done: validation.task_done,
            task_total: validation.task_total,
            priority: parsed.priority.as_u16(),
            budget_attempts: parsed.budget_attempts.get(),
        },
    )
    .map_err(|block| match block {
        kiln_fleet_core::action_witnesses::ActionBlock::CairnTasksAlreadyCompleted => {
            crate::gateway::core::err_reply(
                409,
                block.error_code(),
                format!(
                    "cairn change `{}` already has all {}/{} tasks complete — archive instead",
                    validation.change_id, validation.task_done, validation.task_total
                ),
            )
        }
        other => {
            crate::gateway::core::err_reply(other.http_status(), other.error_code(), other.reason())
        }
    })
}

fn promoted_cairn_response(
    actor: &str,
    repository: &str,
    change_id: &str,
    work_id: &kiln_types::ContentId,
    work: &kiln_impl_core::ImplementationWork,
) -> crate::http::Response {
    let is_interactive = work
        .permitted_effects
        .contains(kiln_impl_core::INTERACTIVE_AGENT_EFFECT);
    let base_commit = crate::dispatch::git_base(work);
    crate::log::info(
        "api.cairn_promoted",
        serde_json::json!({
            "actor": actor,
            "repository": repository,
            "change_id": change_id,
            "work_id": work_id,
            "interactive": is_interactive,
            "priority": work.priority,
            "base_commit": base_commit,
        }),
    );
    crate::http::Response::new(
        201,
        serde_json::json!({
            "work_id": work_id,
            "repository": repository,
            "change_id": change_id,
            "interactive": is_interactive,
            "priority": work.priority,
            "base_commit": base_commit,
            "outcome": "promoted",
        }),
    )
}

impl crate::gateway::core::Service {
    /// Validate, prove witness, read proposal details, and build the promoted
    /// `ImplementationWork` ONCE on the leader before committing to Raft.
    pub(in crate::gateway) fn prepare_replicated_cairn_promote(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let parsed: kiln_fleet_core::wire_types::CairnPromoteRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::WorkMutate,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        if project.mode != crate::projects::ProjectMode::Dispatchable {
            return Err(crate::gateway::core::err_reply(
                400,
                "cairn_project_observed",
                format!(
                    "project `{}` is in observed mode; enroll as dispatchable to promote work",
                    project.repository
                ),
            ));
        }
        let enrolled_projects = self
            .projects
            .list()
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let validation = crate::cairn_lifecycle::validate_change_with_projects(
            &project,
            &enrolled_projects,
            parsed.change_id.as_str(),
            self.config.cairn_executable.as_deref(),
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        if !validation.passed {
            return Err(crate::gateway::core::err_reply(
                400,
                "cairn_gates_failed",
                format!(
                    "cairn change `{}` failed validation gates: {}",
                    validation.change_id,
                    validation.errors.join("; ")
                ),
            ));
        }
        let witness = prove_promote_witness(principal, &project, &validation, &parsed)?;
        let verified_promote = witness.into_inner();
        let detail = crate::cairn_lifecycle::get_detail(
            &project,
            verified_promote.change_id.as_str(),
            false,
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        let summary = crate::cairn_lifecycle::extract_summary(&detail.proposal, &detail.change_id);
        let priority = verified_promote.priority.get();
        let budget_attempts =
            u8::try_from(verified_promote.budget_attempts.get()).map_err(|_| {
                crate::gateway::core::err_reply(
                    400,
                    "work_budget_invalid",
                    format!(
                        "budget_attempts must be between 1 and {}",
                        kiln_impl_core::MAX_ATTEMPTS_BOUND
                    ),
                )
            })?;
        let actor = principal.display_name();
        let ledger = match self.store.open_read_only_snapshot() {
            Ok(mut reader) => reader
                .work()
                .map_err(|error| crate::gateway::core::diag::store_error(&error))?,
            Err(_) => {
                let mut reader = self
                    .store
                    .open_coordinator()
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
                reader
                    .work()
                    .map_err(|error| crate::gateway::core::diag::store_error(&error))?
            }
        };
        let verification_profile = self.configured_verification_profile(&project.repository);
        let work = crate::cairn_dag_slurm::plan_promoted_cairn_work(
            &project,
            crate::cairn_dag_slurm::PromoteCairnChangeRequest {
                change_id: &detail.change_id,
                summary: &summary,
                priority,
                permitted_paths: parsed.permitted_paths,
                interactive: parsed.interactive,
                budget_attempts,
                caller_actor: &actor,
                verification_profile,
            },
            &ledger,
            &self.store.enrollment.actors,
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_dag_error_response)?;
        let payload = ResolvedCairnPromotePayload {
            repository: project.repository,
            change_id: detail.change_id,
            actor,
            work,
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved cairn promote command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for a leader-resolved `POST /v1/cairn/promote`
    /// entry: zero `cairn` subprocess or checkout I/O.
    pub(in crate::gateway) fn apply_resolved_cairn_promote(
        &self,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let payload: ResolvedCairnPromotePayload = crate::gateway::core::diag::parse_body(body)?;
        let mut pool = self.open("POST /v1/cairn/promote")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (work_id, _decision) =
            crate::cairn_dag_slurm::admit_promoted_cairn_work(&payload.work, implementer)
                .map_err(crate::gateway::core::diag::mappers::cairn_dag_error_response)?;
        self.record_work_meta(work_id.as_str(), None, payload.actor.clone());
        Ok(promoted_cairn_response(
            &payload.actor,
            &payload.repository,
            &payload.change_id,
            &work_id,
            &payload.work,
        ))
    }

    /// Execute local checkout archival ONCE on the leader before replicating
    /// the deterministic SQLite work-cancellation record to all voters.
    pub(in crate::gateway) fn prepare_replicated_cairn_archive(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> Result<Vec<u8>, crate::gateway::core::ReplyErr> {
        let parsed: kiln_fleet_core::wire_types::CairnArchiveRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let archived_id =
            crate::cairn_lifecycle::archive_change(&project, parsed.change_id.as_str(), now_ms)
                .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        let reason = parsed
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("cairn change archived")
            .to_owned();
        let payload = ResolvedCairnArchivePayload {
            repository: project.repository,
            change_id: parsed.change_id.as_str().to_owned(),
            archived_id,
            reason,
            actor: principal.display_name(),
        };
        serde_json::to_vec(&payload).map_err(|error| {
            crate::gateway::core::err_reply(
                500,
                "fleet_internal",
                format!("cannot encode resolved cairn archive command: {error}"),
            )
        })
    }

    /// Deterministic replica apply for a leader-resolved `POST /v1/cairn/archive`
    /// entry: cancels matching SQLite work with zero checkout filesystem I/O.
    pub(in crate::gateway) fn apply_resolved_cairn_archive(
        &self,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let payload: ResolvedCairnArchivePayload = crate::gateway::core::diag::parse_body(body)?;
        self.cancel_archived_cairn_work_by_repo(
            &payload.repository,
            &payload.change_id,
            &payload.reason,
            now_ms,
        )?;
        crate::log::info(
            "api.cairn_archived",
            serde_json::json!({
                "actor": payload.actor,
                "repository": payload.repository,
                "change_id": payload.change_id,
                "archived_id": payload.archived_id,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "repository": payload.repository,
                "change_id": payload.change_id,
                "archived_id": payload.archived_id,
                "outcome": "archived",
            }),
        ))
    }

    pub(in crate::gateway) fn cairn_promote(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        _now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::CairnPromoteRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::WorkMutate,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        if project.mode != crate::projects::ProjectMode::Dispatchable {
            return Err(crate::gateway::core::err_reply(
                400,
                "cairn_project_observed",
                format!(
                    "project `{}` is in observed mode; enroll as dispatchable to promote work",
                    project.repository
                ),
            ));
        }
        let enrolled_projects = self
            .projects
            .list()
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let validation = crate::cairn_lifecycle::validate_change_with_projects(
            &project,
            &enrolled_projects,
            parsed.change_id.as_str(),
            self.config.cairn_executable.as_deref(),
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        if !validation.passed {
            return Err(crate::gateway::core::err_reply(
                400,
                "cairn_gates_failed",
                format!(
                    "cairn change `{}` failed validation gates: {}",
                    validation.change_id,
                    validation.errors.join("; ")
                ),
            ));
        }
        let witness = prove_promote_witness(principal, &project, &validation, &parsed)?;
        self.dispatch_promoted_cairn(principal, &project, parsed, witness)
    }

    fn dispatch_promoted_cairn(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        project: &crate::projects::ProjectRecord,
        parsed: kiln_fleet_core::wire_types::CairnPromoteRequest,
        witness: kiln_fleet_core::action_witnesses::VerifiedCairnPromote,
    ) -> crate::gateway::core::Handled {
        let verified_promote = witness.into_inner();
        let detail =
            crate::cairn_lifecycle::get_detail(project, verified_promote.change_id.as_str(), false)
                .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        let summary = crate::cairn_lifecycle::extract_summary(&detail.proposal, &detail.change_id);
        let priority = verified_promote.priority.get();
        let budget_attempts =
            u8::try_from(verified_promote.budget_attempts.get()).map_err(|_| {
                crate::gateway::core::err_reply(
                    400,
                    "work_budget_invalid",
                    format!(
                        "budget_attempts must be between 1 and {}",
                        kiln_impl_core::MAX_ATTEMPTS_BOUND
                    ),
                )
            })?;
        let actor = principal.display_name();
        let mut pool = self.open("POST /v1/cairn/promote")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let verification_profile = self.configured_verification_profile(&project.repository);
        let (work_id, _decision, work) = crate::cairn_dag_slurm::promote_cairn_change_work(
            project,
            crate::cairn_dag_slurm::PromoteCairnChangeRequest {
                change_id: &detail.change_id,
                summary: &summary,
                priority,
                permitted_paths: parsed.permitted_paths,
                interactive: parsed.interactive,
                budget_attempts,
                caller_actor: &actor,
                verification_profile,
            },
            implementer,
            &self.store.enrollment.actors,
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_dag_error_response)?;
        self.record_work_meta(work_id.as_str(), None, actor.clone());
        Ok(promoted_cairn_response(
            &actor,
            &project.repository,
            &detail.change_id,
            &work_id,
            &work,
        ))
    }

    pub(in crate::gateway) fn cairn_archive(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::CairnArchiveRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let archived_id =
            crate::cairn_lifecycle::archive_change(&project, parsed.change_id.as_str(), now_ms)
                .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        let reason = parsed
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .unwrap_or("cairn change archived");
        self.cancel_archived_cairn_work(&project, parsed.change_id.as_str(), reason, now_ms)?;
        let actor = principal.display_name();
        crate::log::info(
            "api.cairn_archived",
            serde_json::json!({
                "actor": actor,
                "repository": project.repository,
                "change_id": parsed.change_id,
                "archived_id": archived_id,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "repository": project.repository,
                "change_id": parsed.change_id,
                "archived_id": archived_id,
                "outcome": "archived",
            }),
        ))
    }

    fn cancel_archived_cairn_work(
        &self,
        project: &crate::projects::ProjectRecord,
        change_id: &str,
        reason: &str,
        now_ms: u64,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        self.cancel_archived_cairn_work_by_repo(&project.repository, change_id, reason, now_ms)
    }

    fn cancel_archived_cairn_work_by_repo(
        &self,
        repository: &str,
        change_id: &str,
        reason: &str,
        now_ms: u64,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let change_prefix = format!("cairn:{change_id}");
        let auto_import_id =
            crate::cairn_dag_slurm::deterministic_cairn_auto_import_id(repository, change_id);
        let mut pool = self.open("POST /v1/cairn/archive")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let ledger = implementer
            .work()
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        let mut matching_ids = Vec::with_capacity(ledger.current().count());
        for work in ledger.current() {
            let is_matching_work = work.repository.eq_ignore_ascii_case(repository)
                && (work.title == change_prefix
                    || work.aliases.iter().any(|alias| {
                        alias.native_id == change_id || alias.native_id == auto_import_id
                    }));
            if is_matching_work {
                let work_id = work.identity().map_err(|diag| {
                    crate::gateway::core::diag::store_error(&format!(
                        "{}: {}",
                        diag.code, diag.message
                    ))
                })?;
                matching_ids.push(work_id);
            }
        }
        for work_id in &matching_ids {
            if let Err(err) = implementer.cancel_work(work_id, reason, now_ms) {
                crate::log::warn(
                    "api.cairn_archive_cancel_work_failed",
                    serde_json::json!({
                        "repository": repository,
                        "change_id": change_id,
                        "work_id": work_id,
                        "error": err,
                    }),
                );
            }
        }
        Ok(())
    }

    fn configured_verification_profile(&self, repository: &str) -> Option<kiln_types::ContentId> {
        let capture = self.config.capture.as_ref()?;
        match capture.load_repo_verification_profile(repository) {
            Ok(Some((_, id, _))) => Some(id),
            Ok(None) => None,
            Err(error) => {
                crate::log::warn(
                    "api.cairn_verification_profile_load_failed",
                    serde_json::json!({ "repository": repository, "error": error }),
                );
                None
            }
        }
    }
}
