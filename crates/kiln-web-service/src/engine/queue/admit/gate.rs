const AUDIT_BOUND_MULTIPLIER: usize = 4;
const MIN_AUDIT_BOUND: usize = 64;
const MAX_PRINCIPAL_LEN: usize = 256;
const MAX_METHOD_LEN: usize = 16;
const MAX_TARGET_LEN: usize = 512;
const MAX_DECISION_LEN: usize = 128;

/// Worker log uploads arrive at chunk rate and already ride the bounded log
/// group-commit window, so their audit records join it instead of forcing a
/// full-durability commit per request.
fn is_worker_log_upload(
    method: &str,
    path: &str,
    principal: Option<&crate::access::Principal>,
) -> bool {
    method == "POST"
        && principal.is_some_and(|principal| principal.role == crate::engine::Role::Worker)
        && path
            .strip_prefix("/api/runs/")
            .and_then(|rest| rest.strip_suffix("/logs"))
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
}

impl crate::engine::Engine {
    pub fn record_denial(
        &mut self,
        method: &str,
        target: &str,
        principal: Option<&crate::access::Principal>,
        code: &str,
    ) -> Result<(), String> {
        self.append_audit(method, target, principal, code, 403)
    }

    pub fn configure_access_identity(&mut self, id: &str) -> Result<(), String> {
        if !crate::engine::model::store::hex_identity(id) {
            return Err("access policy identity must be canonical BLAKE3".into());
        }
        self.state.access_policy_identity = Some(id.into());
        let principal = crate::access::Principal {
            id: "system:access-configuration".into(),
            label: "Runtime access admission".into(),
            role: crate::engine::Role::Operator,
            agent: None,
        };
        self.append_audit(
            "CONFIGURE",
            &format!("/runtime/access/{id}"),
            Some(&principal),
            "configured",
            200,
        )
    }

    pub(crate) fn append_audit(
        &mut self,
        method: &str,
        target: &str,
        principal: Option<&crate::access::Principal>,
        decision: &str,
        status: u16,
    ) -> Result<(), String> {
        if self.storage_failed {
            return Err("durable state unavailable".into());
        }
        let role = principal
            .map(|p| match p.role {
                crate::engine::Role::Viewer => "viewer",
                crate::engine::Role::Operator => "operator",
                crate::engine::Role::Worker => "worker",
            })
            .unwrap_or("unauthenticated");
        let path = target.split('?').next().unwrap_or("");
        let run_id = path
            .strip_prefix("/api/runs/")
            .and_then(|p| p.split('/').next())
            .filter(|id| self.state.runs.contains_key(*id))
            .map(str::to_owned);
        let bound = self
            .profile
            .bounds
            .max_requests
            .saturating_mul(AUDIT_BOUND_MULTIPLIER)
            .max(MIN_AUDIT_BOUND);
        if self.state.audit.len() >= bound {
            self.state.audit.remove(0);
        }
        self.state.audit.push(crate::engine::model::AuditRecord {
            ordinal: self.state.version,
            recorded_at_ms: crate::engine::host_time_ms()?,
            actor_id: principal
                .map(|p| p.id.chars().take(MAX_PRINCIPAL_LEN).collect())
                .unwrap_or_else(|| "anonymous".into()),
            actor_label: principal
                .map(|p| p.label.chars().take(MAX_PRINCIPAL_LEN).collect())
                .unwrap_or_else(|| "Unauthenticated".into()),
            role: role.into(),
            method: method.chars().take(MAX_METHOD_LEN).collect(),
            target: path.chars().take(MAX_TARGET_LEN).collect(),
            decision: decision.chars().take(MAX_DECISION_LEN).collect(),
            status,
            run_id,
            agent: principal.and_then(|principal| principal.agent.clone()),
        });
        if is_worker_log_upload(method, path, principal) {
            self.persist_group_committed()
        } else {
            self.persist()
        }
    }

    pub fn api_as(
        &mut self,
        method: &str,
        target: &str,
        body: &[u8],
        principal: &crate::access::Principal,
    ) -> Result<crate::engine::ApiResponse, String> {
        self.api_as_with_work(
            method,
            target,
            body,
            principal,
            &crate::rollups::ImplementationWorkIndex::Unconfigured,
        )
    }

    fn audit_api_outcome(
        &mut self,
        method: &str,
        target: &str,
        principal: &crate::access::Principal,
        response: &crate::engine::ApiResponse,
        is_write: bool,
    ) -> Result<(), String> {
        let decision = if response.status < 400 {
            "accepted"
        } else {
            "denied"
        };
        self.append_audit(method, target, Some(principal), decision, response.status)?;
        let is_run_creation = target == "/api/runs"
            || (target.starts_with("/api/runbooks/") && target.ends_with("/dispatch"));
        if !is_write || response.status >= 400 || !is_run_creation {
            return Ok(());
        }
        let Some(id) = serde_json::from_slice::<serde_json::Value>(&response.body)
            .ok()
            .and_then(|v| {
                v.get("run_id")
                    .or_else(|| v.get("id"))
                    .and_then(|id| id.as_str())
                    .map(str::to_owned)
            })
        else {
            return Ok(());
        };
        if !self.state.runs.contains_key(&id) {
            return Ok(());
        }
        if let Some(audit) = self.state.audit.last_mut() {
            audit.run_id = Some(id);
        }
        self.persist()
    }

    fn response_size_limit(&self, target: &str, content_type: &str) -> usize {
        if content_type != "application/octet-stream" {
            return self.profile.bounds.max_response_bytes;
        }
        if target
            .split('?')
            .next()
            .is_some_and(|p| p.ends_with("/logs/download"))
        {
            return self
                .profile
                .projects
                .iter()
                .map(|p| p.workflow.bounds.max_total_log_bytes)
                .max()
                .unwrap_or(0);
        }
        self.profile.bounds.max_artifact_bytes
    }

    pub fn api_as_with_work(
        &mut self,
        method: &str,
        target: &str,
        body: &[u8],
        principal: &crate::access::Principal,
        impl_work: &crate::rollups::ImplementationWorkIndex,
    ) -> Result<crate::engine::ApiResponse, String> {
        if self.storage_failed {
            return crate::engine::api::error(503, "durable_state_unavailable");
        }
        let is_write = !matches!(method, "GET" | "HEAD");
        if principal.role == crate::engine::Role::Viewer && is_write {
            let path = target.split('?').next().unwrap_or("");
            let code = if path == "/api/runbooks" || path.starts_with("/api/runbooks/") {
                "operator_required"
            } else {
                "viewer_read_only"
            };
            self.append_audit(method, target, Some(principal), code, 403)?;
            return crate::engine::api::error(403, code);
        }
        if principal.id.is_empty()
            || principal.id.len() > MAX_PRINCIPAL_LEN
            || principal.label.is_empty()
            || principal.label.len() > MAX_PRINCIPAL_LEN
        {
            self.append_audit(method, target, Some(principal), "principal_invalid", 403)?;
            return crate::engine::api::error(403, "principal_invalid");
        }
        // r[impl kiln.web.network.bootstrap]
        if method == "GET" && target == "/api/session" && body.is_empty() {
            let is_operator = principal.role == crate::engine::Role::Operator;
            return crate::engine::api::json_response(
                200,
                serde_json::json!({
                    "principal": principal,
                    "permissions": {
                        "read": true,
                        "operate": is_operator,
                        "configure": is_operator
                    }
                }),
            );
        }
        if is_write {
            self.append_audit(method, target, Some(principal), "admitted", 0)?;
        }
        let response = self.route_with_work(method, target, body, principal, impl_work)?;
        if is_write || response.status == 403 {
            self.audit_api_outcome(method, target, principal, &response, is_write)?;
        }
        if response.body.len() > self.response_size_limit(target, response.content_type) {
            return crate::engine::api::error(503, "response_bound");
        }
        Ok(response)
    }
}
