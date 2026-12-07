#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    attempt_id: kiln_core::types::AttemptId,
    #[serde(deserialize_with = "crate::engine::api::deserialize_execution")]
    execution: kiln_core::types::ExternalRef,
    source_revision: String,
    node_id: String,
    key: crate::cache::CacheKey,
    #[serde(default = "crate::engine::model::def::alpha::none")]
    entry: Option<crate::cache::CacheEnvelope>,
    #[serde(
        default = "crate::engine::model::def::alpha::default_false",
        rename = "observed_success"
    )]
    is_observed_success: bool,
}

fn is_active(run: &crate::engine::model::RunRecord, request: &Request) -> bool {
    run.project_id == request.key.project_id
        && request.key.node_id == request.node_id
        && run.plan.attempt_id == request.attempt_id
        && run.source.exact_revision.native_id.as_str() == request.source_revision
        && run.phase == "active"
        && run.error_code.is_none()
        && run.observation.as_ref().is_some_and(|obs| {
            obs.execution == request.execution
                && !obs.terminal
                && obs.state != kiln_core::workflow::WorkflowState::Unknown
        })
        && run
            .plan
            .nodes
            .iter()
            .any(|node| node.id.as_str() == request.node_id)
}

impl crate::engine::Engine {
    pub fn install_cache(&mut self, profile: crate::cache::CacheProfile) -> Result<(), String> {
        profile.preflight_for(&self.profile)?;
        if self.cache_store.is_some() {
            return Err("cache already installed".into());
        }
        self.cache_store = Some(crate::cache::CacheStore::open(profile)?);
        Ok(())
    }

    // r[impl kiln.storage.web_lock_free_io]
    pub(crate) fn plan_cache_request_refresh(
        &self,
        role: crate::engine::Role,
        actor: &str,
        id: &str,
        operation: &str,
        body: &[u8],
    ) -> Result<Option<crate::engine::model::life::poll::RefreshPlan>, String> {
        if role != crate::engine::Role::Worker || actor.is_empty() {
            return Ok(None);
        }
        if self.untrusted_cache_denied(id).is_some() {
            return Ok(None);
        }
        let Some(store) = self.cache_store.as_ref() else {
            return Ok(None);
        };
        if !matches!(operation, "restore" | "publish")
            || body.len() > store.profile.maximum_wire_bytes()
        {
            return Ok(None);
        }
        let Ok(request) = serde_json::from_slice::<Request>(body) else {
            return Ok(None);
        };
        if !store.profile.admits_key(&request.key) {
            return Ok(None);
        }
        let Some(run) = self.state.runs.get(id) else {
            return Ok(None);
        };
        if !is_active(run, &request) {
            return Ok(None);
        }
        self.plan_refresh(id)
    }

    pub(crate) fn cache_request(
        &mut self,
        role: crate::engine::Role,
        actor: &str,
        id: &str,
        operation: &str,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        // Authorization precedes decoding/cache reads/provider calls.
        if role != crate::engine::Role::Worker || actor.is_empty() {
            return crate::engine::api::error(403, "cache_worker_scope");
        }
        let Some(store) = self.cache_store.as_ref() else {
            return crate::engine::api::error(404, "cache_not_configured");
        };
        if !matches!(operation, "restore" | "publish") {
            return crate::engine::api::error(404, "cache_operation_missing");
        }
        if body.len() > store.profile.maximum_wire_bytes() {
            return crate::engine::api::error(400, "cache_request_bound");
        }
        let request: Request = match serde_json::from_slice(body) {
            Ok(value) => value,
            Err(_) => return crate::engine::api::error(400, "cache_request_invalid"),
        };
        if !store.profile.admits_key(&request.key) {
            return crate::engine::api::error(403, "cache_key_scope");
        }
        let Some(run) = self.state.runs.get(id) else {
            return crate::engine::api::error(404, "run_missing");
        };
        if !is_active(run, &request) {
            return crate::engine::api::error(409, "cache_stale_identity");
        }
        self.refresh_or_commit_pre_refresh(id)?;
        if self
            .state
            .runs
            .get(id)
            .is_none_or(|run| !is_active(run, &request))
        {
            return crate::engine::api::error(409, "cache_stale_identity");
        }
        self.apply_cache_operation(operation, request)
    }

    fn apply_cache_operation(
        &mut self,
        operation: &str,
        request: Request,
    ) -> Result<crate::engine::ApiResponse, String> {
        let now = crate::engine::host_time_ms()? / 1000;
        let store = self.cache_store.as_mut().ok_or("cache disappeared")?;
        match operation {
            "restore" => {
                if request.entry.is_some() || request.is_observed_success {
                    return crate::engine::api::error(400, "cache_restore_invalid");
                }
                match store.restore(&request.key, now) {
                    Ok(restored) => crate::engine::api::json_response(
                        200,
                        serde_json::to_value(restored)
                            .map_err(|_| "cache restore response encoding failed")?,
                    ),
                    Err(_) => crate::engine::api::error(409, "cache_restore_integrity_or_policy"),
                }
            }
            "publish" => {
                // Same authenticated worker observer authority as step telemetry:
                // publication requires observed child success AND admitted ingress.
                let Some(entry) = request.entry else {
                    return crate::engine::api::error(400, "cache_publish_missing");
                };
                if !request.is_observed_success || entry.entry.key != request.key {
                    return crate::engine::api::error(
                        409,
                        "cache_publish_not_successful_or_key_conflict",
                    );
                }
                match store.publish(&entry, now) {
                    Ok(is_created) => crate::engine::api::json_response(
                        if is_created { 201 } else { 200 },
                        serde_json::json!({"published": true, "blake3": entry.blake3}),
                    ),
                    Err(_) => {
                        crate::engine::api::error(409, "cache_publish_integrity_policy_or_conflict")
                    }
                }
            }
            _ => crate::engine::api::error(404, "cache_operation_missing"),
        }
    }
}
