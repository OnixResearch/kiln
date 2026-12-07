fn resolve_dirty_snapshot(
    snapshots: &std::collections::BTreeMap<String, crate::snapshot::SnapshotRecord>,
    project: &crate::profile::ProjectProfile,
    req: &crate::engine::queue::StartRequest,
) -> Result<Option<crate::snapshot::SnapshotRecord>, Result<crate::engine::ApiResponse, String>> {
    let Some(snapshot_id) = &req.snapshot_id else {
        return Ok(None);
    };
    let Some(record) = snapshots.get(snapshot_id).cloned() else {
        return Err(crate::engine::api::error(404, "snapshot_missing"));
    };
    if record.manifest.project_id != project.id
        || req.reference.as_deref().unwrap_or(&project.reference) != record.manifest.reference
        || req.source_revision.as_deref() != Some(record.manifest.base_revision.as_str())
    {
        return Err(crate::engine::api::error(400, "snapshot_input_mismatch"));
    }
    Ok(Some(record))
}

fn resolve_start_source(
    project: &crate::profile::ProjectProfile,
    req: &crate::engine::queue::StartRequest,
    dirty_snapshot: Option<&crate::snapshot::SnapshotRecord>,
) -> Result<kiln_ci_core::source::SourceResolution, Result<crate::engine::ApiResponse, String>> {
    let result = if let Some(record) = dirty_snapshot {
        crate::engine::model::store::snap::resolve_snapshot(project, record)
    } else {
        super::git::resolve_source(
            project,
            req.reference.as_deref().unwrap_or(&project.reference),
            req.source_revision.as_deref(),
        )
    };
    result.map_err(|code| {
        let status = if code == "source_unavailable" {
            503
        } else {
            400
        };
        crate::engine::api::error(status, &code)
    })
}

impl crate::engine::Engine {
    // r[impl kiln.web.enrollment]
    pub(crate) fn start_run(&mut self, body: &[u8]) -> Result<crate::engine::ApiResponse, String> {
        let req: crate::engine::queue::StartRequest = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "request_invalid"),
        };
        if !crate::profile::identifier(&req.request_id) {
            return crate::engine::api::error(400, "request_id_invalid");
        }
        let fingerprint = crate::engine::identity(&("/api/runs", &req))?;
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        let Some(project) = self
            .profile
            .projects
            .iter()
            .find(|p| p.id == req.project_id)
            .cloned()
        else {
            return crate::engine::api::error(404, "project_not_allowlisted");
        };
        if !self.state.enrolled.contains(&project.id) {
            return crate::engine::api::error(409, "project_not_enrolled");
        }
        let dirty_snapshot = match resolve_dirty_snapshot(&self.state.snapshots, &project, &req) {
            Ok(record) => record,
            Err(response) => return response,
        };
        let source = match resolve_start_source(&project, &req, dirty_snapshot.as_ref()) {
            Ok(resolution) => resolution,
            Err(response) => return response,
        };
        let affected = match self.automation_affected.take() {
            Some(affected) => Some(affected),
            None => crate::monorepo::manual_affected(&project)?,
        };
        self.enqueue(crate::engine::queue::RunSubmission {
            project: &project,
            request_id: &req.request_id,
            fingerprint,
            candidate: crate::engine::queue::CandidateSource {
                resolution: source,
                dirty_snapshot: dirty_snapshot.map(|record| record.provenance),
            },
            parent: None,
            selected: Vec::new(),
            affected,
            requested_reference: req.reference,
            requested_pull_request: req.pull_request,
            requested_trigger: req.source_registration,
            auto_retry: None,
            runbook: None,
            request_kind: crate::engine::model::RequestKind::Start,
        })
    }

    pub(super) fn enqueue(
        &mut self,
        submission: crate::engine::queue::RunSubmission<'_>,
    ) -> Result<crate::engine::ApiResponse, String> {
        self.enqueue_inner(submission, |run| {
            serde_json::to_value(run.view()).map_err(|_| "run view encoding failed".into())
        })
    }

    fn build_submission_record(
        &self,
        submission: crate::engine::queue::RunSubmission<'_>,
    ) -> Result<(String, crate::engine::model::RunRecord), String> {
        let crate::engine::queue::CandidateSource {
            resolution: source,
            dirty_snapshot,
        } = submission.candidate;
        let pipeline = crate::engine::identity(&submission.project.workflow)?;
        let scope = crate::monorepo::run_scope(submission.project)?;
        let run_identity = super::entry::compute_run_identity(&super::entry::IdentityInput {
            service_id: &self.profile.service_id,
            request_id: submission.request_id,
            source: &source,
            pipeline: &pipeline,
            parent: &submission.parent,
            selected: &submission.selected,
            project_id: &submission.project.id,
            scope: &scope,
            runbook: &submission.runbook,
        })?;
        let id = format!("web-run-{}", run_identity.as_str());
        let context = super::entry::build_workflow_context(&source)?;
        let plan = crate::engine::model::selected_plan(
            crate::engine::model::workflow_plan(
                submission.project,
                &run_identity,
                &pipeline,
                Some(context),
            )?,
            &submission.selected,
        )?;
        submission
            .project
            .admit_execution_plan(&plan, self.profile.bounds.max_runs)?;
        let record = super::entry::new_run_record(super::entry::BaseRecord {
            id: id.clone(),
            ordinal: self.state.version,
            project_id: submission.project.id.clone(),
            pipeline_identity: pipeline,
            source,
            requested_reference: submission.requested_reference,
            requested_pull_request: submission.requested_pull_request,
            requested_trigger: submission.requested_trigger,
            dirty_snapshot,
            affected: submission.affected,
            scope,
            plan,
            parent_run_id: submission.parent,
            auto_retry: submission.auto_retry,
            selected_nodes: submission.selected,
            runbook: submission.runbook,
            fanout_run_id: None,
        })?;
        Ok((id, record))
    }

    pub(crate) fn enqueue_inner(
        &mut self,
        submission: crate::engine::queue::RunSubmission<'_>,
        build_response: impl FnOnce(
            &crate::engine::model::RunRecord,
        ) -> Result<serde_json::Value, String>,
    ) -> Result<crate::engine::ApiResponse, String> {
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return crate::engine::api::error(409, "request_retention");
        }
        if self.state.runs.len() >= self.profile.bounds.max_runs {
            return crate::engine::api::error(409, "run_retention");
        }
        let request_id = submission.request_id;
        let fingerprint = submission.fingerprint.clone();
        let request_kind = submission.request_kind;
        let (id, mut record) = self.build_submission_record(submission)?;
        self.attach_untrusted(&mut record)?;
        record.apply(kiln_ci_core::domain::Command::StartRun {
            run_id: kiln_types::RunId::new(id.clone()).map_err(|_| "run identity invalid")?,
            attempt_id: record.plan.attempt_id.clone(),
            provider_profile: record.plan.provider_profile.clone(),
            effect_id: record.plan.effect_id.clone(),
        })?;
        self.state.runs.insert(id.clone(), record);
        self.supersede_untrusted(&id)?;
        self.reserve_request(request_id.to_owned(), fingerprint, id.clone(), request_kind)?;
        if self.defer_port_io {
            self.pending_finishes
                .push(crate::engine::PendingRequestFinish::RunEnqueue {
                    request_id: request_id.to_owned(),
                    run_id: id.clone(),
                    request_kind,
                });
            let run = self.state.runs.get(&id).ok_or("run missing")?;
            let status = if run.waiting() { 202 } else { 201 };
            let body = build_response(run)?;
            return crate::engine::api::json_response(status, body);
        }
        self.dispatch_queued()?;
        let run = self.state.runs.get(&id).ok_or("run missing")?;
        let status = if run.waiting() { 202 } else { 201 };
        let body = build_response(run)?;
        self.finish_request(request_id, status, body)
    }
}
