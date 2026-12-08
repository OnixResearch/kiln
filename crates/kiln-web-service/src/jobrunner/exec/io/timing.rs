impl super::StepClock {
    pub(crate) fn start() -> Result<Self, String> {
        Ok(Self::start_with(crate::host::clock()))
    }

    pub(crate) fn start_with(clock: crate::host::Clock) -> Self {
        Self {
            started_at_ms: clock.wall_ms(),
            started_mono_ms: clock.mono_ms(),
            clock,
        }
    }

    pub(crate) fn finish(
        self,
        summary: super::StepSummary,
    ) -> Result<crate::telemetry::StepTelemetry, String> {
        let duration_ms = self.clock.mono_ms().saturating_sub(self.started_mono_ms);
        let step = crate::telemetry::StepTelemetry {
            step_index: summary.step_index,
            started_at_ms: self.started_at_ms,
            completed_at_ms: self.clock.wall_ms(),
            duration_ms,
            exit_code: summary.exit_code,
            cpu_time_us: summary.cpu_time_us,
            peak_memory_bytes: summary.peak_memory_bytes,
            cache: summary.cache,
        };
        crate::telemetry::validate_step(&step)?;
        Ok(step)
    }
}

impl crate::jobrunner::rpc::ServiceClient {
    pub(crate) fn upload_telemetry(
        &self,
        target: &super::TelemetryTarget<'_>,
        step: crate::telemetry::StepTelemetry,
    ) -> Result<(), String> {
        if target.binding.source_revision != target.source.exact_revision.native_id.as_str()
            || !target
                .binding
                .nodes
                .iter()
                .any(|node| node.id == target.node_id)
        {
            return Err("worker telemetry source or node conflict".into());
        }
        let upload = crate::telemetry::TelemetryUpload {
            binding: crate::reports::ReportBinding {
                run_id: target.binding.id.clone(),
                source_revision: target.binding.source_revision.clone(),
                attempt_id: target.binding.attempt_id.clone(),
                execution: target.binding.execution.clone(),
                node_id: target.node_id.into(),
            },
            sequence: target.sequence,
            step,
        };
        let authorization = self.authorization_for(
            &format!("run:{}", target.binding.id),
            crate::auth::capability::WorkerAbility::TelemetryUpload,
        )?;
        let response = self
            .client
            .post(format!(
                "{}/api/runs/{}/telemetry",
                self.origin, target.binding.id
            ))
            .header(reqwest::header::AUTHORIZATION, authorization)
            .header(reqwest::header::ORIGIN, &self.origin)
            .json(&upload)
            .send()
            .map_err(|_| "worker telemetry upload failed")?;
        self.response(response)?;
        Ok(())
    }
}
