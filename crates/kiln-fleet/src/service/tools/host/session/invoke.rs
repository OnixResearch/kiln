//! Execution of prepared MCP tool calls, resource reads, and post-call claim tracking updates.

const MAX_RESOURCE_TEXT_BYTES: u64 = 1_024 * 1_024;

struct CallOutcomeMeta {
    status: u16,
    started_ms: u64,
    finished_ms: u64,
}

impl super::McpServer {
    pub(super) fn read_resource(
        &self,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let uri = params
            .get("uri")
            .and_then(serde_json::Value::as_str)
            .ok_or("resources/read needs a uri")?;
        let resolved = crate::service::tools::addon::resolve_resource_uri(uri)
            .ok_or_else(|| format!("unknown resource {uri}"))?;
        match resolved {
            crate::service::tools::addon::ResolvedResource::Json { path } => {
                let (status, value) = self.client.request("GET", &path, None)?;
                if !(200..300).contains(&status) {
                    return Err(format!("fleet API returned {status}"));
                }
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": "application/json",
                        "text": value.to_string(),
                    }]
                }))
            }
            crate::service::tools::addon::ResolvedResource::Text { path, mime_type } => {
                let (status, text) =
                    self.client
                        .request_text("GET", &path, None, None, MAX_RESOURCE_TEXT_BYTES)?;
                if !(200..300).contains(&status) {
                    return Err(format!("fleet API returned {status}"));
                }
                Ok(serde_json::json!({
                    "contents": [{
                        "uri": uri,
                        "mimeType": mime_type,
                        "text": text,
                    }]
                }))
            }
        }
    }

    pub(super) fn run_call(
        &mut self,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let name = params
            .get("name")
            .and_then(serde_json::Value::as_str)
            .ok_or("tools/call needs a tool name")?;
        let arguments = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        let holder_tool = self.tool();
        let prepared =
            super::super::actions::resolve_request(name, &arguments, &holder_tool, &self.tracker)?;
        match prepared {
            super::super::actions::PreparedRequest::Json(req) => Ok(self.perform_json(req)),
            super::super::actions::PreparedRequest::Text(req) => Ok(self.perform_text(req)),
            super::super::actions::PreparedRequest::StatusDigest(req) => {
                Ok(self.perform_status_digest(req))
            }
        }
    }

    fn perform_json(&mut self, req: super::super::actions::JsonRequest) -> serde_json::Value {
        let started_ms = self.tracker.now_ms();
        let (is_error, structured, text) =
            match self
                .client
                .request(req.method, &req.path, req.body.as_ref())
            {
                Ok((status, value)) => {
                    let meta = CallOutcomeMeta {
                        status,
                        started_ms,
                        finished_ms: self.tracker.now_ms(),
                    };
                    let is_claim_grant = matches!(
                        req.tracking,
                        super::super::actions::ClaimTrackEffect::Claim { .. }
                    ) && (200..300).contains(&status);
                    self.apply_tracking(req.tracking, meta, &value);
                    let mut payload = serde_json::json!({ "status": status, "response": value });
                    if is_claim_grant
                        && let Some(brief) = super::preflight::query_claim_preflight(&value)
                        && let Ok(brief_json) = serde_json::to_value(brief)
                        && let Some(obj) = payload.as_object_mut()
                    {
                        obj.insert("mneme_preflight".to_owned(), brief_json);
                    }
                    (
                        !(200..300).contains(&status),
                        payload.clone(),
                        payload.to_string(),
                    )
                }
                Err(error) => {
                    let payload = serde_json::json!({ "error": error });
                    (true, payload.clone(), payload.to_string())
                }
            };
        wrap_call_result(is_error, structured, text)
    }

    fn perform_text(&self, req: super::super::actions::TextRequest) -> serde_json::Value {
        let (is_error, structured, text) = match self.client.request_text(
            req.method,
            &req.path,
            req.body.as_ref(),
            req.read_timeout_ms,
            req.max_bytes,
        ) {
            Ok((status, raw)) => {
                let payload = serde_json::json!({ "status": status, "text": raw });
                (
                    !(200..300).contains(&status),
                    payload.clone(),
                    payload.to_string(),
                )
            }
            Err(error) => {
                let payload = serde_json::json!({ "error": error });
                (true, payload.clone(), payload.to_string())
            }
        };
        wrap_call_result(is_error, structured, text)
    }

    fn apply_tracking(
        &mut self,
        tracking: super::super::actions::ClaimTrackEffect,
        meta: CallOutcomeMeta,
        value: &serde_json::Value,
    ) {
        match tracking {
            super::super::actions::ClaimTrackEffect::None => {}
            super::super::actions::ClaimTrackEffect::Claim { lease_minutes } => {
                self.apply_claim_grant(lease_minutes, meta, value);
            }
            super::super::actions::ClaimTrackEffect::Renew {
                claim_id,
                used_fence,
            }
            | super::super::actions::ClaimTrackEffect::Touch {
                claim_id,
                used_fence,
            } => {
                self.apply_manual_renew(&claim_id, used_fence, meta, value);
            }
            super::super::actions::ClaimTrackEffect::Release { claim_id } => {
                if (200..300).contains(&meta.status) {
                    self.tracker.remove(&claim_id);
                }
            }
            super::super::actions::ClaimTrackEffect::RenewSession => {
                self.apply_batch_renew(meta, value);
            }
        }
    }

    fn apply_claim_grant(
        &mut self,
        lease_minutes: Option<u64>,
        meta: CallOutcomeMeta,
        value: &serde_json::Value,
    ) {
        let outcome = value.get("outcome").and_then(serde_json::Value::as_str);
        if !(200..300).contains(&meta.status)
            || !matches!(outcome, Some("granted" | "widened" | "existing"))
        {
            return;
        }
        let (Some(claim_id), Some(fence), Some(expires_ms)) = (
            value
                .pointer("/claim/identity")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned),
            value
                .pointer("/claim/fence")
                .and_then(serde_json::Value::as_u64),
            value
                .pointer("/claim/expires_ms")
                .and_then(serde_json::Value::as_u64),
        ) else {
            return;
        };
        self.tracker.register_claim(
            &self.client,
            super::super::cadence::ClaimRegistration {
                claim_id,
                fence,
                expires_ms,
                lease_minutes,
                started_ms: meta.started_ms,
                finished_ms: meta.finished_ms,
            },
        );
    }

    fn apply_manual_renew(
        &self,
        claim_id: &str,
        used_fence: u64,
        meta: CallOutcomeMeta,
        value: &serde_json::Value,
    ) {
        if (200..300).contains(&meta.status)
            && let (Some(new_fence), Some(new_expires_ms)) = (
                value
                    .pointer("/claim/fence")
                    .and_then(serde_json::Value::as_u64),
                value
                    .pointer("/claim/expires_ms")
                    .and_then(serde_json::Value::as_u64),
            )
        {
            self.tracker.record_manual_renew(
                claim_id,
                super::super::cadence::RenewUpdate {
                    started_ms: meta.started_ms,
                    finished_ms: meta.finished_ms,
                    new_fence,
                    new_expires_ms,
                },
            );
        } else if meta.status == 409 {
            self.tracker.remove_if_fence_matches(claim_id, used_fence);
        }
    }

    fn apply_batch_renew(&self, meta: CallOutcomeMeta, value: &serde_json::Value) {
        if !(200..300).contains(&meta.status) {
            return;
        }
        let Some(renewed) = value.get("renewed").and_then(serde_json::Value::as_array) else {
            return;
        };
        for entry in renewed {
            if let (Some(claim_id), Some(fence), Some(expires_ms)) = (
                entry.get("identity").and_then(serde_json::Value::as_str),
                entry.get("fence").and_then(serde_json::Value::as_u64),
                entry.get("expires_ms").and_then(serde_json::Value::as_u64),
            ) {
                self.tracker.record_manual_renew(
                    claim_id,
                    super::super::cadence::RenewUpdate {
                        started_ms: meta.started_ms,
                        finished_ms: meta.finished_ms,
                        new_fence: fence,
                        new_expires_ms: expires_ms,
                    },
                );
            }
        }
    }
}

pub(super) fn wrap_call_result(
    is_error: bool,
    structured: serde_json::Value,
    text: String,
) -> serde_json::Value {
    serde_json::json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": is_error,
    })
}
