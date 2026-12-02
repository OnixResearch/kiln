//! Live attempt pane capture, prompt delivery, and interrupt handlers.

impl crate::gateway::core::Service {
    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn attempt_pane(
        &self,
        id: &str,
        query: Option<&str>,
    ) -> crate::gateway::core::Handled {
        let attempt_id = crate::gateway::core::diag::path_identity(id)?;
        let requested_lines = crate::controls::parse_pane_lines_query(query)
            .map_err(|msg| crate::gateway::core::err_reply(400, "fleet_query", msg))?;
        let mut pool = self.open("GET /v1/attempts/{id}/pane")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (fence, session, agent) = Self::live_attempt_session(implementer, &attempt_id)?;
        let herdr = self.require_herdr_client()?;
        let raw = herdr
            .read(&session.machine, &agent, requested_lines)
            .map_err(|failure| crate::gateway::core::diag::html::herdr_error_response(&failure))?;
        let pane = crate::controls::sanitize_pane_output(
            &raw,
            requested_lines,
            crate::controls::MAX_PANE_TEXT_BYTES,
        );
        let pane_id = session
            .workspace
            .as_ref()
            .map_or("", |workspace| workspace.pane.as_str());
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "attempt": attempt_id,
                "fence": fence,
                "session": session.identity,
                "machine": session.machine,
                "agent": agent,
                "pane_id": pane_id,
                "session_state": crate::gateway::core::diag::session_state_label(&session.state),
                "requested_lines": requested_lines,
                "line_count": pane.line_count,
                "truncated": pane.truncated,
                "text": pane.text,
                "lines": pane.lines,
            }),
        ))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn attempt_prompt(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let attempt_id = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::AttemptPromptBody =
            crate::gateway::core::diag::parse_body(body)?;
        validate_prompt_text(&body.text)?;
        let request_id = crate::controls::validate_request_id(body.request_id.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        let hash = crate::controls::payload_hash(&serde_json::json!({ "text": &body.text }));
        let req_key = request_id
            .as_ref()
            .map(|req| format!("prompt:{}:{req}", attempt_id.as_str()));
        if let Some(cached) = self.lookup_control_idempotency(
            req_key.as_deref(),
            &hash,
            "request_id already used with a different prompt payload",
        )? {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/attempts/{id}/prompt")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (fence, session, agent) = Self::live_attempt_session(implementer, &attempt_id)?;
        self.deliver_attempt_prompt(implementer, &session, &agent, (&body.text, now_ms))?;
        let reply = serde_json::json!({
            "attempt": attempt_id,
            "fence": fence,
            "session": session.identity,
            "machine": session.machine,
            "agent": agent,
            "prompted": true,
            "request_id": request_id,
        });
        self.record_control_idempotency(req_key, hash, &reply)?;
        crate::log::info(
            "api.attempt_prompt",
            serde_json::json!({
                "attempt": attempt_id,
                "fence": fence,
                "session": session.identity,
                "actor": machine,
            }),
        );
        Ok(crate::http::Response::new(200, reply))
    }

    fn deliver_attempt_prompt(
        &self,
        implementer: &mut kiln_implementer::Implementer,
        session: &kiln_fleet_core::FleetSession,
        agent: &str,
        delivery: (&str, u64),
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let (text, now_ms) = delivery;
        if matches!(
            session.state,
            kiln_fleet_core::SessionState::HandoffReceived { .. }
        ) {
            return Err(crate::gateway::core::err_reply(
                409,
                "fleet_session_state",
                "cannot prompt a session after candidate handoff",
            ));
        }
        let herdr = self.require_herdr_client()?;
        herdr
            .prompt(&session.machine, agent, text)
            .map_err(|failure| crate::gateway::core::diag::html::herdr_error_response(&failure))?;
        if let Err(error) = implementer.fleet_observe(
            &session.identity,
            kiln_fleet_core::Observation::Prompted,
            now_ms,
        ) {
            crate::log::warn(
                "api.prompt_observe_failed",
                serde_json::json!({ "session": session.identity, "error": error }),
            );
        }
        Ok(())
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn attempt_interrupt(
        &self,
        machine: &str,
        id: &str,
        body: &[u8],
        _now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let attempt_id = crate::gateway::core::diag::path_identity(id)?;
        let body: crate::gateway::leases::input::AttemptInterruptBody = if body.is_empty() {
            crate::gateway::leases::input::AttemptInterruptBody::empty()
        } else {
            crate::gateway::core::diag::parse_body(body)?
        };
        let reason = crate::controls::validate_reason(body.reason.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        let request_id = crate::controls::validate_request_id(body.request_id.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        let hash = crate::controls::payload_hash(&serde_json::json!({ "reason": &reason }));
        let req_key = request_id
            .as_ref()
            .map(|req| format!("interrupt:{}:{req}", attempt_id.as_str()));
        if let Some(cached) = self.lookup_control_idempotency(
            req_key.as_deref(),
            &hash,
            "request_id already used with a different interrupt payload",
        )? {
            return Ok(cached);
        }
        let mut pool = self.open("POST /v1/attempts/{id}/interrupt")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let (fence, session, agent) = Self::live_attempt_session(implementer, &attempt_id)?;
        let herdr = self.require_herdr_client()?;
        herdr
            .interrupt(&session.machine, &agent)
            .map_err(|failure| crate::gateway::core::diag::html::herdr_error_response(&failure))?;
        let reply = serde_json::json!({
            "attempt": attempt_id,
            "fence": fence,
            "session": session.identity,
            "machine": session.machine,
            "agent": agent,
            "interrupted": true,
            "reason": reason,
            "request_id": request_id,
        });
        self.record_control_idempotency(req_key, hash, &reply)?;
        crate::log::info(
            "api.attempt_interrupt",
            serde_json::json!({
                "attempt": attempt_id,
                "fence": fence,
                "session": session.identity,
                "actor": machine,
            }),
        );
        Ok(crate::http::Response::new(200, reply))
    }

    fn require_herdr_client(
        &self,
    ) -> Result<kiln_adapter_herdr::HerdrClient, crate::gateway::core::ReplyErr> {
        self.herdr_client().ok_or_else(|| {
            crate::gateway::core::err_reply(
                503,
                "fleet_herdr_unavailable",
                "herdr inventory is not attached or dispatch is disabled",
            )
        })
    }

    fn lookup_control_idempotency(
        &self,
        req_key: Option<&str>,
        hash: &str,
        conflict_message: &str,
    ) -> Result<Option<crate::http::Response>, crate::gateway::core::ReplyErr> {
        let Some(key) = req_key else {
            return Ok(None);
        };
        match self.controls.snapshot().lookup_request(key, hash) {
            Ok(Some(cached)) => Ok(Some(crate::http::Response::new(200, cached.clone()))),
            Ok(None) => Ok(None),
            Err(crate::controls::RequestIdConflict) => Err(crate::gateway::core::err_reply(
                409,
                "fleet_request_id_conflict",
                conflict_message,
            )),
        }
    }

    fn record_control_idempotency(
        &self,
        req_key: Option<String>,
        hash: String,
        reply: &serde_json::Value,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        let Some(key) = req_key else {
            return Ok(());
        };
        self.controls
            .mutate(|controls| {
                controls.record_request(key, hash, reply.clone());
                Ok(())
            })
            .map_err(|error| crate::gateway::core::err_reply(500, "fleet_controls_persist", error))
    }
}

fn validate_prompt_text(text: &str) -> Result<(), crate::gateway::core::ReplyErr> {
    if text.is_empty()
        || text.len() > kiln_adapter_herdr::client::MAX_PROMPT_BYTES
        || text
            .chars()
            .any(|ch| ch.is_control() && ch != '\n' && ch != '\t')
    {
        return Err(crate::gateway::core::err_reply(
            400,
            "fleet_prompt_invalid",
            "prompt text is empty, oversized, or contains control characters",
        ));
    }
    Ok(())
}
