impl crate::engine::Engine {
    pub fn workflow_request(&self, id: &str) -> Result<serde_json::Value, String> {
        let run = self.state.runs.get(id).ok_or("run missing")?;
        let project = self
            .profile
            .projects
            .iter()
            .find(|p| p.id == run.project_id)
            .ok_or("project missing")?;
        project.request_projection(&run.plan, self.profile.bounds.max_runs)
    }

    // r[impl kiln.web.lifecycle] r[impl kiln.web.lifecycle.scenario.replay]
    pub(crate) fn request_replay(
        &self,
        key: &str,
        fingerprint: &kiln_core::types::ContentId,
    ) -> Result<Option<crate::engine::ApiResponse>, String> {
        let Some(prior) = self.state.requests.get(key) else {
            return Ok(None);
        };
        if &prior.fingerprint != fingerprint {
            return crate::engine::api::error(409, "request_id_conflict").map(Some);
        }
        if let Some(response) = &prior.response {
            if matches!(
                prior.kind,
                crate::engine::model::RequestKind::RunbookDispatch
                    | crate::engine::model::RequestKind::FanoutDispatch
                    | crate::engine::model::RequestKind::FanoutControl
            ) {
                return crate::engine::api::json_response(
                    prior.status,
                    crate::engine::runbooks::replay_response_with_flag(response.clone()),
                )
                .map(Some);
            }
            return crate::engine::api::json_response(prior.status, response).map(Some);
        }
        self.replay_reserved(key, prior).map(Some)
    }

    fn replay_reserved(
        &self,
        key: &str,
        prior: &crate::engine::model::RequestRecord,
    ) -> Result<crate::engine::ApiResponse, String> {
        match prior.kind {
            crate::engine::model::RequestKind::Start => {
                let run = self
                    .state
                    .runs
                    .get(&prior.resource)
                    .ok_or("reserved run missing")?;
                crate::engine::api::json_response(201, run.view())
            }
            crate::engine::model::RequestKind::RunbookDispatch => {
                let run = self
                    .state
                    .runs
                    .get(&prior.resource)
                    .ok_or("reserved runbook run missing")?;
                let rb = run
                    .runbook
                    .as_ref()
                    .ok_or("reserved runbook binding missing")?;
                let status = if run.waiting() { 202 } else { 201 };
                crate::engine::api::json_response(
                    status,
                    crate::engine::runbooks::dispatch_response(key, true, run, rb),
                )
            }
            crate::engine::model::RequestKind::Enroll => {
                let project = self
                    .profile
                    .projects
                    .iter()
                    .find(|p| p.id == prior.resource)
                    .ok_or("reserved project missing")?;
                crate::engine::api::json_response(200, super::wire::project_view(project, true)?)
            }
            crate::engine::model::RequestKind::FanoutDispatch
            | crate::engine::model::RequestKind::FanoutControl => {
                if let Some(response) =
                    self.replay_fanout_fallback(key, prior.kind, &prior.resource)?
                {
                    return Ok(response);
                }
                crate::engine::api::error(503, "operation_reserved_unknown")
            }
            crate::engine::model::RequestKind::Control => {
                crate::engine::api::error(503, "operation_reserved_unknown")
            }
        }
    }

    pub(crate) fn reserve_request(
        &mut self,
        key: String,
        fingerprint: kiln_core::types::ContentId,
        resource: String,
        kind: crate::engine::model::RequestKind,
    ) -> Result<(), String> {
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return Err("request retention exhausted".into());
        }
        self.state.requests.insert(
            key,
            crate::engine::model::RequestRecord {
                fingerprint,
                resource,
                kind,
                response: None,
                status: 503,
            },
        );
        self.persist()
    }

    pub(crate) fn finish_request(
        &mut self,
        key: &str,
        status: u16,
        value: serde_json::Value,
    ) -> Result<crate::engine::ApiResponse, String> {
        let request = self
            .state
            .requests
            .get_mut(key)
            .ok_or("request reservation missing")?;
        request.response = Some(value.clone());
        request.status = status;
        self.persist()?;
        crate::engine::api::json_response(status, value)
    }

    pub fn api(
        &mut self,
        method: &str,
        target: &str,
        body: &[u8],
        role: crate::engine::Role,
    ) -> Result<crate::engine::ApiResponse, String> {
        let label = match role {
            crate::engine::Role::Viewer => "viewer",
            crate::engine::Role::Operator => "operator",
            crate::engine::Role::Worker => "worker",
        };
        self.api_as(
            method,
            target,
            body,
            &crate::access::Principal {
                id: format!("system:{label}"),
                label: format!("Embedded {label}"),
                role,
                agent: None,
            },
        )
    }

    pub(super) fn route_list_projects(&self) -> Result<crate::engine::ApiResponse, String> {
        let available: Vec<serde_json::Value> = self
            .profile
            .projects
            .iter()
            .map(|p| super::wire::project_view(p, false))
            .collect::<Result<_, String>>()?;
        let enrolled: Vec<serde_json::Value> = self
            .profile
            .projects
            .iter()
            .filter(|p| self.state.enrolled.contains(&p.id))
            .map(|p| super::wire::project_view(p, true))
            .collect::<Result<_, String>>()?;
        crate::engine::api::json_response(
            200,
            serde_json::json!({"available": available, "enrolled": enrolled}),
        )
    }

    // r[impl kiln.web.enrollment]
    pub(super) fn route_enroll_project(
        &mut self,
        ctx: &super::wire::RequestCtx<'_>,
    ) -> Result<crate::engine::ApiResponse, String> {
        let req: super::wire::ProjectRequest = match serde_json::from_slice(ctx.body) {
            Ok(v) => v,
            Err(_) => return crate::engine::api::error(400, "request_invalid"),
        };
        if !crate::profile::identifier(&req.request_id) {
            return crate::engine::api::error(400, "request_id_invalid");
        }
        let fingerprint = crate::engine::identity(&(ctx.path, &req))?;
        if let Some(response) = self.request_replay(&req.request_id, &fingerprint)? {
            return Ok(response);
        }
        if self.state.requests.len() >= self.profile.bounds.max_requests {
            return crate::engine::api::error(409, "request_retention");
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
        self.state.enrolled.insert(project.id.clone());
        self.reserve_request(
            req.request_id.clone(),
            fingerprint,
            project.id.clone(),
            crate::engine::model::RequestKind::Enroll,
        )?;
        self.finish_request(
            &req.request_id,
            200,
            super::wire::project_view(&project, true)?,
        )
    }

    pub(super) fn route_live(
        &self,
        params: &std::collections::BTreeMap<&str, &str>,
    ) -> Result<crate::engine::ApiResponse, String> {
        if params.keys().any(|k| *k != "after") {
            return crate::engine::api::error(400, "query_invalid");
        }
        let after = match params.get("after").map(|v| v.parse::<u64>()).transpose() {
            Ok(Some(v)) => v,
            Ok(None) => 0,
            Err(_) => return crate::engine::api::error(400, "cursor_invalid"),
        };
        let frame = if after >= self.state.version {
            ": heartbeat\n\n".to_string()
        } else {
            let payload = serde_json::json!({
                "version": self.state.version,
                "runs": self.state.runs.values().map(|r| r.view()).collect::<Vec<_>>(),
            });
            let encoded =
                serde_json::to_string(&payload).map_err(|_| "snapshot encoding failed")?;
            format!("event: snapshot\ndata: {encoded}\n\n")
        };
        Ok(crate::engine::ApiResponse {
            status: 200,
            content_type: "text/event-stream",
            body: frame.into_bytes(),
            download_name: None,
            headers: Vec::new(),
        })
    }
}
