impl crate::engine::Engine {
    fn should_supersede_trigger(&self, registration_id: &str) -> bool {
        self.automation_profile
            .as_ref()
            .and_then(|profile| {
                profile
                    .triggers
                    .iter()
                    .find(|trigger| trigger.id == registration_id)
            })
            .is_some_and(|trigger| trigger.supersede_queued)
    }

    pub(in crate::engine::runbooks::auto) fn dispatch_automation_source(
        &mut self,
        id: &str,
    ) -> Result<(), String> {
        let reservation = self
            .state
            .automation
            .sources
            .get(id)
            .ok_or("automation source reservation missing")?
            .clone();
        if reservation.status != "reserved" {
            return Ok(());
        }
        let body = super::super::start_request(super::super::request_id(id), &reservation);
        let principal = crate::access::Principal {
            id: format!(
                "automation:{}:{}",
                reservation.kind, reservation.registration_id
            ),
            label: format!("{} {}", reservation.kind, reservation.registration_id),
            role: crate::engine::Role::Operator,
            agent: None,
        };
        // The run records why it ran; manual fallback applies when absent.
        self.automation_affected = match (&reservation.affected, reservation.changed) {
            (Some(set), Some(changed)) => crate::monorepo::Evaluation {
                set: set.clone(),
                changed,
            }
            .run_affected(&reservation.project_id),
            _ => None,
        };
        self.pending_untrusted = reservation.untrusted.clone();
        let response = self.api_as(
            "POST",
            "/api/runs",
            &serde_json::to_vec(&body).map_err(|_| "automation run encoding failed")?,
            &principal,
        );
        self.automation_affected = None;
        self.pending_untrusted = None;
        let response = response?;
        let value: serde_json::Value = serde_json::from_slice(&response.body)
            .map_err(|_| "automation run response invalid")?;
        let (status, new_run) = self.record_dispatch_outcome(id, response.status, &value)?;
        // r[impl kiln.web.supersede.policy]
        // r[impl kiln.web.supersede.policy.scenario.off]
        if status != crate::engine::verify::gate::AWAITING_APPROVAL
            && reservation.kind == "trigger"
            && self.should_supersede_trigger(&reservation.registration_id)
            && let Some(new_run) = new_run
        {
            self.supersede_runs(&reservation, &new_run);
        }
        self.persist()
    }

    fn record_dispatch_outcome(
        &mut self,
        id: &str,
        http_status: u16,
        value: &serde_json::Value,
    ) -> Result<(String, Option<String>), String> {
        let record = self
            .state
            .automation
            .sources
            .get_mut(id)
            .ok_or("automation source reservation missing")?;
        record.run_id = value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let awaiting = crate::engine::verify::gate::AWAITING_APPROVAL;
        record.status = if record.run_id.is_some()
            && value.get("phase").and_then(serde_json::Value::as_str) == Some(awaiting)
        {
            awaiting
        } else if record.run_id.is_some() {
            "queued"
        } else if http_status >= 500 {
            "ambiguous"
        } else {
            "rejected"
        }
        .into();
        record.error_code = value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string);
        let registration_key = super::super::key(&record.kind, &record.registration_id);
        let status = record.status.clone();
        let new_run = record.run_id.clone();
        if let Some(settings) = self.state.automation.settings.get_mut(&registration_key) {
            settings.last_status = Some(status.clone());
        }
        Ok((status, new_run))
    }
}
