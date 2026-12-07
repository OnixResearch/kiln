//! Engine methods for untrusted pull-request approval, attachment, and supersession.

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ApprovalRequest {
    request_id: String,
    source_commit: String,
}

fn rejection_status(rejection: kiln_ci_core::untrusted::ApprovalRejection) -> u16 {
    match rejection {
        kiln_ci_core::untrusted::ApprovalRejection::Unauthorized => 403,
        kiln_ci_core::untrusted::ApprovalRejection::InvalidActor
        | kiln_ci_core::untrusted::ApprovalRejection::InvalidCommit => 400,
        kiln_ci_core::untrusted::ApprovalRejection::RunMismatch
        | kiln_ci_core::untrusted::ApprovalRejection::StaleCommit
        | kiln_ci_core::untrusted::ApprovalRejection::Superseded
        | kiln_ci_core::untrusted::ApprovalRejection::AlreadyApproved => 409,
    }
}

enum ApprovalDecision {
    Approved(kiln_ci_core::untrusted::UntrustedApproval),
    Rejected(crate::engine::ApiResponse),
}

fn evaluate_approval(
    service: &crate::engine::Engine,
    id: &str,
    request: &ApprovalRequest,
    principal: &crate::access::Principal,
) -> Result<ApprovalDecision, String> {
    let run = service.state.runs.get(id).ok_or("run missing")?;
    let command = kiln_ci_core::untrusted::ApproveUntrustedRun {
        actor: kiln_ci_core::untrusted::Approver {
            id: principal.id.clone(),
            label: principal.label.clone(),
            authority: super::authority(principal),
        },
        run: id.to_owned(),
        source_commit: request.source_commit.clone(),
    };
    if command.actor.authority != kiln_ci_core::untrusted::APPROVER_AUTHORITY {
        return Ok(ApprovalDecision::Rejected(crate::engine::api::error(
            403,
            kiln_ci_core::untrusted::ApprovalRejection::Unauthorized.code(),
        )?));
    }
    let Some(untrusted) = &run.untrusted else {
        return Ok(ApprovalDecision::Rejected(crate::engine::api::error(
            409,
            "untrusted_gate_missing",
        )?));
    };
    let approval = match kiln_ci_core::untrusted::decide_approval(
        id,
        untrusted,
        &command,
        crate::engine::host_time_ms()?,
    ) {
        Ok(approval) => approval,
        Err(rejection) => {
            return Ok(ApprovalDecision::Rejected(crate::engine::api::error(
                rejection_status(rejection),
                rejection.code(),
            )?));
        }
    };
    if run.phase != super::AWAITING_APPROVAL {
        return Ok(ApprovalDecision::Rejected(crate::engine::api::error(
            409,
            kiln_ci_core::untrusted::ApprovalRejection::AlreadyApproved.code(),
        )?));
    }
    if !service
        .profile
        .projects
        .iter()
        .any(|project| project.id == run.project_id && project.untrusted_capable)
    {
        return Ok(ApprovalDecision::Rejected(crate::engine::api::error(
            409,
            "untrusted_runner_unavailable",
        )?));
    }
    Ok(ApprovalDecision::Approved(approval))
}

impl crate::engine::Engine {
    /// Attach the pending gate to a new run before it is stored: blocked runs
    /// wait for approval; an inherited approval (exact retry) stays approved.
    pub(crate) fn attach_untrusted(
        &mut self,
        record: &mut crate::engine::model::RunRecord,
    ) -> Result<(), String> {
        let Some(untrusted) = self.pending_untrusted.take() else {
            return Ok(());
        };
        if untrusted.source_commit != record.source.exact_revision.native_id.as_str() {
            return Err("untrusted gate does not bind the run's exact source".into());
        }
        match untrusted.state() {
            kiln_ci_core::untrusted::UntrustedState::AwaitingApproval => {
                record.phase = super::AWAITING_APPROVAL.into();
            }
            kiln_ci_core::untrusted::UntrustedState::Approved => {}
            kiln_ci_core::untrusted::UntrustedState::Superseded => {
                return Err("superseded untrusted gate reused".into());
            }
        }
        record.untrusted = Some(untrusted);
        Ok(())
    }

    // r[impl kiln.untrusted.blocked]
    /// A new commit on the same pull request supersedes every older unapproved
    /// gate of the same repository; those runs never dispatch. A retry re-runs
    /// its parent's exact commit, so it never supersedes another commit's gate.
    pub(crate) fn supersede_untrusted(&mut self, newer_id: &str) -> Result<(), String> {
        let newer = self.state.runs.get(newer_id).ok_or("run missing")?;
        let Some(untrusted) = newer
            .untrusted
            .clone()
            .filter(|_| newer.parent_run_id.is_none())
        else {
            return Ok(());
        };
        let repository = newer.source.repository.clone();
        let older: Vec<String> =
            self.state
                .runs
                .values()
                .filter(|run| {
                    run.id != newer_id
                        && run.phase == super::AWAITING_APPROVAL
                        && run.source.repository == repository
                        && run.untrusted.as_ref().is_some_and(|prior| {
                            kiln_ci_core::untrusted::supersedes(&untrusted, prior)
                        })
                })
                .map(|run| run.id.clone())
                .collect();
        let now = crate::engine::host_time_ms()?;
        for id in older {
            let run = self.state.runs.get_mut(&id).ok_or("run missing")?;
            if let Some(prior) = run.untrusted.as_mut() {
                prior.superseded_by = Some(newer_id.to_owned());
            }
            run.complete(kiln_ci_core::domain::Outcome::Cancelled, None)?;
            run.phase = "terminal".into();
            run.error_code = Some(super::SUPERSEDED.into());
            run.completed_at_ms = Some(now);
        }
        Ok(())
    }

    /// Dispatch only approved gates, and only to declared untrusted-capable targets.
    pub(crate) fn untrusted_dispatchable(&self, run: &crate::engine::model::RunRecord) -> bool {
        run.untrusted.as_ref().is_none_or(|untrusted| {
            untrusted.may_dispatch()
                && self
                    .profile
                    .projects
                    .iter()
                    .any(|project| project.id == run.project_id && project.untrusted_capable)
        })
    }

    // r[impl kiln.untrusted.approval]
    pub(crate) fn approve_untrusted(
        &mut self,
        id: &str,
        body: &[u8],
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        let request: ApprovalRequest = match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return crate::engine::api::error(400, "untrusted_approval_invalid"),
        };
        if !crate::profile::identifier(&request.request_id) {
            return crate::engine::api::error(400, "request_id_invalid");
        }
        let fingerprint =
            crate::engine::identity(&("untrusted-approval", id, &principal.id, &request))?;
        if let Some(response) = self.request_replay(&request.request_id, &fingerprint)? {
            return Ok(response);
        }
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return crate::engine::api::error(409, "request_retention");
        }
        let approval = match evaluate_approval(self, id, &request, principal)? {
            ApprovalDecision::Approved(approval) => approval,
            ApprovalDecision::Rejected(response) => return Ok(response),
        };
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        if let Some(untrusted) = run.untrusted.as_mut() {
            untrusted.approval = Some(approval);
        }
        run.phase = "queued".into();
        self.reserve_request(
            request.request_id.clone(),
            fingerprint,
            id.to_owned(),
            crate::engine::model::RequestKind::Control,
        )?;
        if self.defer_port_io {
            self.pending_finishes
                .push(crate::engine::PendingRequestFinish::UntrustedApprove {
                    request_id: request.request_id,
                    run_id: id.to_owned(),
                });
            let value =
                serde_json::to_value(self.state.runs.get(id).ok_or("run missing")?.view())
                    .map_err(|_| "run view encoding failed")?;
            return crate::engine::api::json_response(200, value);
        }
        self.dispatch_queued()?;
        let value = serde_json::to_value(self.state.runs.get(id).ok_or("run missing")?.view())
            .map_err(|_| "run view encoding failed")?;
        self.finish_request(&request.request_id, 200, value)
    }

    /// Untrusted runs never restore or publish cache entries.
    pub(crate) fn untrusted_cache_denied(
        &self,
        id: &str,
    ) -> Option<Result<crate::engine::ApiResponse, String>> {
        self.state
            .runs
            .get(id)
            .is_some_and(|run| run.untrusted.is_some())
            .then(|| crate::engine::api::error(403, "untrusted_run_cache_denied"))
    }
}
