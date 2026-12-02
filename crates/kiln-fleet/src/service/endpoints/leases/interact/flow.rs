//! Fleet dispatch status, pause, and resume control handlers.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn dispatch_status_payload(
        &self,
        controls: &crate::controls::FleetControls,
    ) -> serde_json::Value {
        let last_tick = self.last_tick.lock().ok().and_then(|guard| guard.clone());
        serde_json::json!({
            "enabled": self.config.dispatch.enabled,
            "state": if controls.dispatch_pause.paused { "paused" } else { "running" },
            "paused_reason": controls.dispatch_pause.reason,
            "paused_at_ms": controls.dispatch_pause.paused_at_ms,
            "paused_by": controls.dispatch_pause.paused_by,
            "draining_machines": controls.draining_machines(),
            "last_tick": last_tick,
        })
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn dispatch_status(&self) -> crate::http::Response {
        let controls = self.controls.snapshot();
        crate::http::Response::new(200, self.dispatch_status_payload(&controls))
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn dispatch_pause(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.toggle_dispatch_pause(machine, true, body, now_ms)
    }

    // r[impl kiln.fleet.live_pane_and_machine_census]
    pub(in crate::gateway) fn dispatch_resume(
        &self,
        machine: &str,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.toggle_dispatch_pause(machine, false, body, now_ms)
    }

    pub(in crate::gateway) fn toggle_dispatch_pause(
        &self,
        machine: &str,
        is_paused: bool,
        body: &[u8],
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.operator(machine)?;
        let body: crate::gateway::leases::input::DispatchControlBody = if body.is_empty() {
            crate::gateway::leases::input::DispatchControlBody::empty()
        } else {
            crate::gateway::core::diag::parse_body(body)?
        };
        let reason = crate::controls::validate_reason(body.reason.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        let request_id = crate::controls::validate_request_id(body.request_id.as_deref())
            .map_err(|error| crate::gateway::core::err_reply(400, "fleet_body", error))?;
        let action = if is_paused { "pause" } else { "resume" };
        let hash = crate::controls::payload_hash(
            &serde_json::json!({ "paused": is_paused, "reason": &reason }),
        );
        let req_key = request_id
            .as_ref()
            .map(|req| format!("dispatch:{action}:{req}"));
        let reply = self.apply_dispatch_pause_mutation(
            (machine, is_paused, now_ms),
            (reason.as_deref(), request_id.as_deref(), req_key, hash),
        )?;
        crate::log::info(
            if is_paused {
                "api.dispatch_paused"
            } else {
                "api.dispatch_resumed"
            },
            serde_json::json!({ "actor": machine, "reason": reason }),
        );
        Ok(crate::http::Response::new(200, reply))
    }

    fn apply_dispatch_pause_mutation(
        &self,
        context: (&str, bool, u64),
        idemp: (Option<&str>, Option<&str>, Option<String>, String),
    ) -> Result<serde_json::Value, crate::gateway::core::ReplyErr> {
        let (machine, is_paused, now_ms) = context;
        let (reason, request_id, req_key, hash) = idemp;
        self.controls
            .mutate(|controls| {
                if let Some(key) = &req_key {
                    match controls.lookup_request(key, &hash) {
                        Ok(Some(cached)) => return Ok(cached.clone()),
                        Ok(None) => {}
                        Err(crate::controls::RequestIdConflict) => {
                            return Err("request_id_conflict".to_owned());
                        }
                    }
                }
                controls.set_dispatch_pause(is_paused, reason.map(str::to_owned), machine, now_ms);
                let mut payload = self.dispatch_status_payload(controls);
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert("request_id".to_owned(), serde_json::json!(request_id));
                }
                if let Some(key) = req_key {
                    controls.record_request(key, hash, payload.clone());
                }
                Ok(payload)
            })
            .map_err(|error| {
                if error == "request_id_conflict" {
                    crate::gateway::core::err_reply(
                        409,
                        "fleet_request_id_conflict",
                        "request_id already used with a different dispatch control payload",
                    )
                } else {
                    crate::gateway::core::err_reply(500, "fleet_controls_persist", error)
                }
            })
    }
}
