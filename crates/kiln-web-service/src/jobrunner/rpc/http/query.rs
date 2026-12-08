impl super::types::ServiceClient {
    pub fn execution_binding(
        &self,
        run_id: &str,
    ) -> Result<super::types::ExecutionBinding, String> {
        if !crate::jobrunner::exec::cfg::component(run_id) {
            return Err("worker run identity invalid".into());
        }
        let authorization = self.authorization_for(
            &format!("run:{run_id}"),
            crate::auth::capability::WorkerAbility::ExecutionBinding,
        )?;
        let response = self
            .client
            .get(format!(
                "{}/api/runs/{run_id}/execution-binding",
                self.origin
            ))
            .header(reqwest::header::AUTHORIZATION, authorization)
            .send()
            .map_err(|error| transport_error(&error, "worker execution binding lookup"))?;
        let bound: super::types::ExecutionBinding =
            serde_json::from_value(self.response(response)?)
                .map_err(|_| "worker execution binding invalid")?;
        if bound.binding.run_id != run_id {
            return Err("worker execution binding identity mismatch".into());
        }
        Ok(bound)
    }

    pub fn lookup_execution_binding(
        &self,
        project_id: &str,
        context: &crate::jobrunner::exec::cfg::SourceContext,
        node_id: &str,
        timeout: std::time::Duration,
    ) -> Result<Option<super::types::ExecutionBinding>, String> {
        let started_ms = self.clock.mono_ms();
        if timeout.is_zero() {
            return Err("worker execution lookup deadline expired".into());
        }
        let timeout_ms = u64::try_from(timeout.as_millis())
            .map_err(|_| "worker execution lookup timeout overflow")?
            .max(1);
        validate_lookup_context(project_id, context, node_id)?;
        let runs = self.fetch_runs_list(project_id, &context.revision, timeout)?;
        let elapsed_ms = self.clock.mono_ms().saturating_sub(started_ms);
        let remaining_ms = timeout_ms.saturating_sub(elapsed_ms);
        if remaining_ms == 0 {
            return Err("worker execution lookup deadline expired".into());
        }
        if runs.runs.len() > 1 {
            return Err("worker run identity is ambiguous".into());
        }
        let Some(run) = runs.runs.first() else {
            return Ok(None);
        };
        let id = extract_run_id(run)?;
        let bound =
            self.fetch_execution_binding(id, std::time::Duration::from_millis(remaining_ms))?;
        if self.clock.mono_ms().saturating_sub(started_ms) >= timeout_ms {
            return Err("worker execution lookup deadline expired".into());
        }
        if bound.binding.run_id != id {
            return Err("worker execution binding identity mismatch".into());
        }
        if bound.execution.is_none() {
            return Ok(None);
        }
        super::verify::admit_execution_binding(&bound, node_id)?;
        verify_lookup_source(project_id, context, run, &bound)?;
        Ok(Some(bound))
    }

    pub(super) fn fetch_runs_list(
        &self,
        project_id: &str,
        revision: &str,
        timeout: std::time::Duration,
    ) -> Result<super::types::Runs, String> {
        let authorization = self.authorization_for(
            &format!("project:{project_id}"),
            crate::auth::capability::WorkerAbility::RunLookup,
        )?;
        let response = self
            .client
            .get(format!("{}/api/runs", self.origin))
            .query(&[("project_id", project_id), ("source_revision", revision)])
            .header(reqwest::header::AUTHORIZATION, authorization)
            .timeout(timeout.min(self.request_timeout))
            .send()
            .map_err(|error| transport_error(&error, "worker run lookup"))?;
        serde_json::from_value(self.response(response)?)
            .map_err(|_| "worker run lookup invalid".into())
    }

    fn fetch_execution_binding(
        &self,
        run_id: &str,
        remaining: std::time::Duration,
    ) -> Result<super::types::ExecutionBinding, String> {
        let authorization = self.authorization_for(
            &format!("run:{run_id}"),
            crate::auth::capability::WorkerAbility::ExecutionBinding,
        )?;
        let response = self
            .client
            .get(format!(
                "{}/api/runs/{run_id}/execution-binding",
                self.origin
            ))
            .header(reqwest::header::AUTHORIZATION, authorization)
            .timeout(remaining.min(self.request_timeout))
            .send()
            .map_err(|error| transport_error(&error, "worker execution binding lookup"))?;
        serde_json::from_value(self.response(response)?)
            .map_err(|_| "worker execution binding invalid".into())
    }
}

fn validate_lookup_context(
    project_id: &str,
    context: &crate::jobrunner::exec::cfg::SourceContext,
    node_id: &str,
) -> Result<(), String> {
    if !crate::jobrunner::exec::cfg::component(project_id)
        || !crate::jobrunner::exec::cfg::component(node_id)
        || context.provider != "git"
        || !crate::jobrunner::exec::cfg::hex(&context.repository, 32)
        || !crate::jobrunner::exec::cfg::hex(&context.revision, 20)
        || context.revision.bytes().all(|byte| byte == b'0')
    {
        return Err("worker source context invalid".into());
    }
    Ok(())
}

fn extract_run_id(run: &serde_json::Value) -> Result<&str, String> {
    let id = run
        .get("id")
        .and_then(serde_json::Value::as_str)
        .ok_or("worker run identity missing")?;
    if !crate::jobrunner::exec::cfg::component(id) {
        return Err("worker run identity invalid".into());
    }
    Ok(id)
}

fn verify_lookup_source(
    project_id: &str,
    context: &crate::jobrunner::exec::cfg::SourceContext,
    run: &serde_json::Value,
    bound: &super::types::ExecutionBinding,
) -> Result<(), String> {
    let source = bound
        .plan
        .source
        .as_ref()
        .ok_or("worker execution source missing")?;
    let expected_execution =
        serde_json::to_value(&bound.execution).map_err(|_| "worker execution encoding failed")?;
    if bound.binding.project_id != project_id
        || source.provider.as_str() != context.provider
        || source.repository.provider_namespace.as_str() != "git"
        || source.repository.native_kind.as_str() != "repository"
        || source.repository.native_id.as_str() != context.repository
        || source.revision.native_id.as_str() != context.revision
        || run.get("execution") != Some(&expected_execution)
    {
        return Err("worker active run source or execution binding mismatch".into());
    }
    Ok(())
}

fn transport_error(error: &reqwest::Error, operation: &'static str) -> String {
    if error.is_timeout() {
        format!("{operation} timed out")
    } else if error.is_connect() {
        format!("{operation} connect failed")
    } else {
        format!("{operation} failed")
    }
}
