pub(crate) fn expected_report_binding(
    run: &crate::engine::model::RunRecord,
    node: &str,
    unavailable_err: &'static str,
    encoding_err: &'static str,
) -> Result<crate::reports::ReportBinding, String> {
    let execution = &run.observation.as_ref().ok_or(unavailable_err)?.execution;
    Ok(crate::reports::ReportBinding {
        run_id: run.id.clone(),
        source_revision: run.source.exact_revision.native_id.as_str().into(),
        attempt_id: run.plan.attempt_id.as_str().into(),
        execution: serde_json::to_value(execution).map_err(|_| encoding_err)?,
        node_id: node.into(),
    })
}

fn observation_id(upload: &crate::telemetry::TelemetryUpload) -> Result<String, String> {
    Ok(
        crate::engine::identity(&("kiln.web-step-telemetry.v1", upload))?
            .as_str()
            .into(),
    )
}

fn admit(
    run: &crate::engine::model::RunRecord,
    upload: &crate::telemetry::TelemetryUpload,
    prior: &[crate::telemetry::TelemetryRecord],
) -> Result<(), String> {
    crate::telemetry::validate_step(&upload.step)?;
    if !run
        .plan
        .nodes
        .iter()
        .any(|node| node.id.as_str() == upload.binding.node_id)
        || upload.binding
            != expected_report_binding(
                run,
                &upload.binding.node_id,
                "telemetry execution unavailable",
                "telemetry execution encoding failed",
            )?
    {
        return Err("telemetry binding rejected".into());
    }
    let (count, last) = prior
        .iter()
        .filter(|record| record.observation.binding.node_id == upload.binding.node_id)
        .fold((0u64, None), |(count, _), record| (count + 1, Some(record)));
    if upload.sequence != count + 1
        || last.is_some_and(|record| record.observation.step.step_index >= upload.step.step_index)
        || prior.len() >= crate::telemetry::MAX_STEP_RECORDS
    {
        return Err("telemetry sequence rejected".into());
    }
    Ok(())
}

pub(crate) fn validate(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    for (index, record) in run.step_telemetry.iter().enumerate() {
        let prior = run
            .step_telemetry
            .get(..index)
            .ok_or("stored telemetry index rejected")?;
        admit(run, &record.observation, prior)?;
        if record.id != observation_id(&record.observation)? || record.recorded_at_ms == 0 {
            return Err("stored telemetry identity rejected".into());
        }
    }
    Ok(())
}

impl crate::engine::Engine {
    pub(crate) fn upload_telemetry(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let upload: crate::telemetry::TelemetryUpload = match serde_json::from_slice(body) {
            Ok(upload) => upload,
            Err(_) => return crate::engine::api::error(400, "telemetry_invalid"),
        };
        let run = self.state.runs.get(id).ok_or("run missing")?;
        // Admission and replay never turn an observation into execution authority.
        let record_id = observation_id(&upload)?;
        if let Some(prior) = run.step_telemetry.iter().find(|record| {
            record.observation.binding.node_id == upload.binding.node_id
                && record.observation.sequence == upload.sequence
        }) {
            return if prior.id == record_id {
                crate::engine::api::json_response(200, prior)
            } else {
                crate::engine::api::error(409, "telemetry_sequence_conflict")
            };
        }
        if run.phase != "active"
            || run.error_code.is_some()
            || run.observation.as_ref().is_none_or(|obs| {
                obs.terminal || obs.state == kiln_ci_core::workflow::WorkflowState::Unknown
            })
        {
            return crate::engine::api::error(409, "telemetry_stale_identity");
        }
        if admit(run, &upload, &run.step_telemetry).is_err() {
            return crate::engine::api::error(409, "telemetry_binding_or_sequence_rejected");
        }
        let record = crate::telemetry::TelemetryRecord {
            id: record_id,
            observation: upload,
            recorded_at_ms: crate::engine::host_time_ms()?,
        };
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        run.step_telemetry.push(record);
        self.persist()?;
        crate::engine::api::json_response(
            201,
            self.state
                .runs
                .get(id)
                .and_then(|record| record.step_telemetry.last())
                .ok_or("telemetry disappeared")?,
        )
    }

    pub(crate) fn run_telemetry(&self, id: &str) -> Result<crate::engine::ApiResponse, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        crate::engine::api::json_response(
            200,
            serde_json::json!({
                "run_id": id,
                "steps": run.step_telemetry,
                "timing_origin": "worker_monotonic_elapsed",
                "resources_origin": "observed_child_usage",
                "maximum_records": crate::telemetry::MAX_STEP_RECORDS
            }),
        )
    }
}
