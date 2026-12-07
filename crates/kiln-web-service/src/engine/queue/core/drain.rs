#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ControlPayload {
    request_id: String,
    action: String,
    #[serde(default = "crate::engine::queue::default_none")]
    reason: Option<String>,
    /// Newer run that caused an automatic supersede, if any.
    #[serde(default = "crate::engine::queue::default_none")]
    superseded_by: Option<String>,
    /// Exact newer revision that caused the supersede.
    #[serde(default = "crate::engine::queue::default_none")]
    superseded_revision: Option<String>,
}

fn execute_dispatch(
    plan: &crate::engine::DispatchPlan,
) -> Result<kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation>, String> {
    let mut port = plan
        .port
        .lock()
        .map_err(|_| "project port mutex poisoned".to_owned())?;
    Ok(port.dispatch(&plan.plan))
}

impl crate::engine::Engine {
    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn reserve_next_queued_dispatch(
        &mut self,
        attempted: &mut std::collections::BTreeSet<String>,
    ) -> Result<Option<crate::engine::DispatchPlan>, String> {
        let mut busy: std::collections::BTreeSet<_> = self
            .state
            .runs
            .values()
            .filter(|r| {
                !r.is_engine_owned_execution() && !r.outcome().is_terminal() && !r.waiting()
            })
            .map(|r| r.project_id.clone())
            .collect();
        busy.extend(attempted.iter().cloned());
        let max_projects = self.profile.projects.len();
        if busy.len() >= max_projects {
            return Ok(None);
        }
        let mut queued: Vec<_> = self
            .state
            .runs
            .values()
            .filter(|r| !r.is_engine_owned_execution() && r.phase == "queued")
            .map(|r| (r.ordinal, r.id.clone(), r.project_id.clone()))
            .collect();
        queued.sort();
        for (_, id, project) in queued {
            if busy.contains(&project) {
                continue;
            }
            // r[impl kiln.untrusted.execution]
            if !self.untrusted_dispatchable(self.state.runs.get(&id).ok_or("queued run missing")?) {
                continue;
            }
            if self.worker_capacity_available(&project, crate::engine::host_time_ms()?)?
                == Some(false)
            {
                continue;
            }
            let port = self.port_handle(&project)?;
            let run = self.state.runs.get_mut(&id).ok_or("queued run missing")?;
            run.phase = "dispatch_reserved".into();
            let plan = run.plan.clone();
            // Reserve durably before the sole dispatch call. Restart recovers, never dispatches this phase.
            self.persist()?;
            self.in_flight_dispatches.insert(id.clone());
            attempted.insert(project);
            return Ok(Some(crate::engine::DispatchPlan {
                run_id: id,
                plan,
                port,
            }));
        }
        Ok(None)
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn commit_dispatch(
        &mut self,
        plan: &crate::engine::DispatchPlan,
        result: Result<
            kiln_provider_api::PortResult<kiln_ci_core::workflow::WorkflowObservation>,
            String,
        >,
    ) -> Result<(), String> {
        self.in_flight_dispatches.remove(&plan.run_id);
        let result = result?;
        self.accept(&plan.run_id, result)
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn dispatch_queued_lock_free(
        engine: &std::sync::Mutex<Self>,
    ) -> Result<(), String> {
        let mut attempted = std::collections::BTreeSet::new();
        loop {
            let plan = {
                let mut guard = engine
                    .lock()
                    .map_err(|_| "engine mutex poisoned".to_owned())?;
                guard.reserve_next_queued_dispatch(&mut attempted)?
            };
            let Some(plan) = plan else {
                return Ok(());
            };
            let result = execute_dispatch(&plan);
            let mut guard = engine
                .lock()
                .map_err(|_| "engine mutex poisoned".to_owned())?;
            guard.commit_dispatch(&plan, result)?;
        }
    }

    pub(crate) fn dispatch_queued(&mut self) -> Result<(), String> {
        let mut attempted = std::collections::BTreeSet::new();
        while let Some(plan) = self.reserve_next_queued_dispatch(&mut attempted)? {
            let result = execute_dispatch(&plan);
            self.commit_dispatch(&plan, result)?;
        }
        Ok(())
    }

    pub(crate) fn cancel_queued(
        &mut self,
        id: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        let req: ControlPayload = match serde_json::from_slice(body) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "queue_control_invalid"),
        };
        if req.action != "cancel"
            || !crate::profile::identifier(&req.request_id)
            || req
                .reason
                .as_deref()
                .is_some_and(|reason| reason != "superseded")
        {
            return crate::engine::api::error(400, "queue_control_invalid");
        }
        // r[impl kiln.web.supersede.cancel]
        let fingerprint = crate::engine::identity(&(id, &req))?;
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return crate::engine::api::error(409, "request_retention");
        }
        let run = self.state.runs.get_mut(id).ok_or("run missing")?;
        if !run.waiting() {
            return crate::engine::api::error(409, "queue_control_stale");
        }
        run.complete(kiln_ci_core::domain::Outcome::Cancelled, None)?;
        run.error_code = req.reason.clone();
        run.superseded_by = req.superseded_by.clone();
        run.superseded_revision = req.superseded_revision.clone();
        run.phase = "terminal".into();
        run.completed_at_ms = Some(crate::engine::host_time_ms()?);
        self.reserve_request(
            req.request_id.clone(),
            fingerprint,
            id.to_owned(),
            crate::engine::model::RequestKind::Control,
        )?;
        let value = serde_json::to_value(self.state.runs.get(id).ok_or("run missing")?.view())
            .map_err(|_| "run view encoding failed")?;
        self.finish_request(&req.request_id, 200, value)
    }
}
