struct ArtifactInput<'a> {
    run_id: &'a str,
    record_id: &'a str,
    node_id: &'a str,
    source_blake3: &'a str,
    bytes: &'a [u8],
}

struct PendingReport {
    record_id: String,
    upload: crate::reports::ReportUpload,
    report: Option<crate::reports::Report>,
    artifact: Option<crate::engine::model::ArtifactView>,
}

fn check_upload_binding(
    run: &crate::engine::model::RunRecord,
    upload: &crate::reports::ReportUpload,
) -> Result<Result<crate::reports::ReportBinding, crate::engine::ApiResponse>, String> {
    if run.phase != "active"
        || run.error_code.is_some()
        || run
            .observation
            .as_ref()
            .is_none_or(|o| o.terminal || o.state == kiln_ci_core::workflow::WorkflowState::Unknown)
        || !run
            .plan
            .nodes
            .iter()
            .any(|n| n.id.as_str() == upload.binding.node_id)
    {
        return Ok(Err(crate::engine::api::error(
            409,
            "report_stale_identity",
        )?));
    }
    let expected = super::check::binding(run, &upload.binding.node_id)?;
    if upload.binding != expected {
        return Ok(Err(crate::engine::api::error(
            409,
            "report_stale_identity",
        )?));
    }
    Ok(Ok(expected))
}

fn check_report_capacity(
    run: &crate::engine::model::RunRecord,
    new_bytes: usize,
) -> Result<Option<crate::engine::ApiResponse>, String> {
    if run.reports.len() >= crate::reports::MAX_REPORTS {
        return crate::engine::api::error(409, "report_retention").map(Some);
    }
    let report_bytes: usize = run
        .reports
        .iter()
        .filter_map(|r| r.artifact.as_ref())
        .map(|a| a.bytes)
        .sum();
    if report_bytes.saturating_add(new_bytes) > crate::reports::MAX_TOTAL_REPORT_BYTES {
        return crate::engine::api::error(409, "report_retention").map(Some);
    }
    Ok(None)
}

impl crate::engine::Engine {
    pub(crate) fn upload_report(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let upload: crate::reports::ReportUpload = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "report_invalid"),
        };
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let expected = match check_upload_binding(run, &upload)? {
            Ok(v) => v,
            Err(resp) => return Ok(resp),
        };
        let (report, bytes) = match crate::reports::validate_upload(&upload, &expected) {
            Ok(Some((report, bytes))) => (Some(report), bytes),
            Ok(None) => (None, Vec::new()),
            Err(_) => return crate::engine::api::error(400, "report_content_invalid"),
        };
        let record_id = super::check::record_digest(id, &upload)?;
        if let Some(prior) = run.reports.iter().find(|r| {
            r.node_id == upload.binding.node_id && r.name == upload.name && r.kind == upload.kind
        }) {
            return if prior.id == record_id {
                crate::engine::api::json_response(200, prior)
            } else {
                crate::engine::api::error(409, "report_name_conflict")
            };
        }
        if let Some(resp) = check_report_capacity(run, bytes.len())? {
            return Ok(resp);
        }
        let artifact = match &report {
            Some(parsed) => {
                let input = ArtifactInput {
                    run_id: id,
                    record_id: &record_id,
                    node_id: &upload.binding.node_id,
                    source_blake3: &parsed.source_blake3,
                    bytes: &bytes,
                };
                match self.retain_report_artifact(&input)? {
                    Ok(view) => Some(view),
                    Err(resp) => return Ok(resp),
                }
            }
            None => None,
        };
        let pending = PendingReport {
            record_id,
            upload,
            report,
            artifact,
        };
        self.commit_report_record(id, pending)
    }

    fn retain_report_artifact(
        &mut self,
        input: &ArtifactInput<'_>,
    ) -> Result<Result<crate::engine::model::ArtifactView, crate::engine::ApiResponse>, String>
    {
        let run = self.state.runs.get(input.run_id).ok_or("run missing")?;
        let bounds = &self.profile.bounds;
        let run_bytes: usize = run.artifacts.iter().map(|a| a.bytes).sum();
        let total_bytes: usize = self
            .state
            .runs
            .values()
            .flat_map(|r| &r.artifacts)
            .map(|a| a.bytes)
            .sum();
        if input.bytes.len() > bounds.max_artifact_bytes
            || run.artifacts.len() >= bounds.max_artifacts
            || run_bytes.saturating_add(input.bytes.len()) > bounds.max_run_artifact_bytes
            || total_bytes.saturating_add(input.bytes.len()) > bounds.max_total_artifact_bytes
        {
            return Ok(Err(crate::engine::api::error(409, "artifact_retention")?));
        }
        let name = format!("report-{}.dat", input.record_id);
        let execution = &run
            .observation
            .as_ref()
            .ok_or("execution missing")?
            .execution;
        let artifact_id = crate::engine::identity(&(
            "kiln.web-artifact.v1",
            input.run_id,
            &run.plan.attempt_id,
            execution,
            input.node_id,
            &name,
            input.source_blake3,
        ))?
        .as_str()
        .to_owned();
        let attempt_id = run.plan.attempt_id.clone();
        if crate::engine::model::store::publish_retained(
            &self.profile.state_directory.join("artifacts"),
            &artifact_id,
            input.bytes,
        )
        .is_err()
        {
            self.storage_failed = true;
            return Ok(Err(crate::engine::api::error(
                503,
                "report_storage_unavailable",
            )?));
        }
        Ok(Ok(crate::engine::model::ArtifactView {
            id: artifact_id.clone(),
            name,
            node_id: input.node_id.to_owned(),
            attempt_id,
            bytes: input.bytes.len(),
            blake3: crate::reports::Blake3Hex::parse(input.source_blake3)
                .map_err(|_| "report source blake3 invalid")?,
            download_path: format!("/api/runs/{}/artifacts/{artifact_id}", input.run_id),
        }))
    }

    fn commit_report_record(
        &mut self,
        id: &str,
        pending: PendingReport,
    ) -> Result<crate::engine::ApiResponse, String> {
        let recorded_at_ms = crate::engine::host_time_ms()?;
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let execution = run
            .observation
            .as_ref()
            .ok_or("execution missing")?
            .execution
            .clone();
        let record = crate::engine::model::ReportRecord {
            id: pending.record_id,
            name: pending.upload.name,
            node_id: pending.upload.binding.node_id,
            attempt_id: run.plan.attempt_id.clone(),
            source_revision: pending.upload.binding.source_revision,
            execution,
            kind: pending.upload.kind,
            artifact: pending.artifact.clone(),
            report: pending.report,
            unavailable: pending.upload.unavailable,
            recorded_at_ms,
        };
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        if let Some(view) = pending.artifact {
            run.artifacts.push(view);
        }
        run.reports.push(record);
        self.persist()?;
        crate::engine::api::json_response(
            201,
            self.state
                .runs
                .get(id)
                .and_then(|run| run.reports.last())
                .ok_or("retained report missing")?,
        )
    }
}
