mod dispatch;
mod evaluate;
mod matchers;
mod supersede;

struct ReservedEntry {
    id: String,
    trigger: crate::automation::TriggerProfile,
    received_at_ms: u64,
    status: &'static str,
    decision: Option<kiln_ci_core::trigger_filter::FilterDecision>,
    untrusted: Option<kiln_ci_core::untrusted::UntrustedGate>,
}

fn build_untrusted_gate(
    info: Option<&evaluate::UntrustedInfo>,
    status: &str,
    can_satisfy_required_ci: bool,
) -> Result<Option<kiln_ci_core::untrusted::UntrustedGate>, String> {
    let (Some(info), "reserved") = (info, status) else {
        return Ok(None);
    };
    kiln_ci_core::untrusted::UntrustedGate::new(
        info.reason,
        info.number,
        info.head_repository.clone(),
        info.exact.clone(),
        can_satisfy_required_ci,
    )
    .map(Some)
    .map_err(|_| "untrusted pull request gate invalid".into())
}

fn build_source_record(
    entry: ReservedEntry,
    plan: &evaluate::TriggerPlan,
) -> crate::automation::SourceRecord {
    crate::automation::SourceRecord {
        id: entry.id,
        kind: "trigger".into(),
        registration_id: entry.trigger.id,
        received_at_ms: entry.received_at_ms,
        status: entry.status.into(),
        run_id: None,
        error_code: None,
        project_id: entry.trigger.project_id,
        reference: entry.trigger.reference,
        pull_request: plan.pull_request_number,
        source_revision: plan.revision.clone(),
        candidate_identity: plan.candidate.clone(),
        affected: plan.evaluation.as_ref().map(|e| e.set.clone()),
        changed: plan.evaluation.as_ref().map(|e| e.changed),
        untrusted: entry.untrusted,
        filter: entry.decision,
    }
}

fn classify_trigger_status(
    has_revision: bool,
    is_filtered: bool,
    is_affected: Option<bool>,
) -> &'static str {
    if !has_revision {
        "ignored"
    } else if is_filtered {
        "filtered"
    } else if is_affected == Some(false) {
        "skipped"
    } else {
        "reserved"
    }
}

impl crate::engine::Engine {
    pub fn automation_trigger(
        &mut self,
        id: &str,
        headers: &kiln_adapter_github::events::DeliveryHeaders,
        body: &[u8],
    ) -> Result<crate::engine::ApiResponse, String> {
        if self.storage_failed {
            return crate::engine::api::error(503, "durable_state_unavailable");
        }
        if !crate::profile::identifier(id) {
            return crate::engine::api::error(400, "trigger_identity_invalid");
        }
        let mut is_authenticated = false;
        let result = self.admit_automation_trigger(id, headers, body, &mut is_authenticated);
        let principal = is_authenticated.then(|| crate::access::Principal {
            id: format!("github:{id}"),
            label: format!("GitHub {id}"),
            role: crate::engine::Role::Operator,
            agent: None,
        });
        let status = match &result {
            Ok(response) => response.status,
            Err(_) => 503,
        };
        let decision = if status < 300 {
            "trigger_admitted"
        } else {
            "trigger_denied"
        };
        self.append_audit(
            "POST",
            &format!("/api/triggers/{id}"),
            principal.as_ref(),
            decision,
            status,
        )?;
        result
    }

    fn admit_automation_trigger(
        &mut self,
        id: &str,
        headers: &kiln_adapter_github::events::DeliveryHeaders,
        body: &[u8],
        is_authenticated: &mut bool,
    ) -> Result<crate::engine::ApiResponse, String> {
        let Some(profile) = self.automation_profile.clone() else {
            return crate::engine::api::error(409, "automation_unconfigured");
        };
        let Some(registration) = profile.triggers.iter().find(|r| r.id == id).cloned() else {
            return crate::engine::api::error(404, "trigger_unregistered");
        };
        let state = self
            .state
            .automation
            .settings
            .get(&super::key("trigger", id))
            .ok_or("trigger state missing")?
            .clone();
        if !state.enabled {
            return crate::engine::api::error(409, "trigger_disabled");
        }
        let mut credential = crate::automod::secret(&registration.secret_file)?;
        let result = kiln_adapter_github::events::admit_event_with(
            &registration.repository,
            headers,
            body,
            &credential,
            profile.max_event_bytes,
            crate::automod::filters::admission(&profile.triggers, &registration.repository),
        );
        credential.fill(0);
        let event = match result {
            Ok(event) => event,
            Err(_) => return crate::engine::api::error(403, "trigger_event_rejected"),
        };
        *is_authenticated = true;
        let delivery = super::digest(&("github-delivery", &headers.delivery))?;
        // Persist every authenticated delivery ID, including ignored event actions.
        if self.state.automation.sources.contains_key(&delivery) {
            return crate::engine::api::error(409, "trigger_replayed");
        }
        let plan = if let Some(event) = event {
            match self.inspect_trigger_event(&profile, &registration, &state, &event)? {
                Ok(plan) => plan,
                Err(response) => return Ok(response),
            }
        } else {
            evaluate::TriggerPlan::ignored(registration, blake3::hash(body).to_hex().to_string())
        };
        if self
            .state
            .automation
            .sources
            .values()
            .any(|r| r.kind == "trigger" && r.candidate_identity == plan.candidate)
        {
            return crate::engine::api::error(409, "trigger_candidate_replayed");
        }
        if self.state.automation.sources.len() + plan.group.len() > profile.max_records {
            return crate::engine::api::error(409, "automation_retention");
        }
        self.reserve_trigger_group(&headers.delivery, &delivery, plan)
    }

    fn reserve_trigger_group(
        &mut self,
        delivery_header: &str,
        delivery: &str,
        mut plan: evaluate::TriggerPlan,
    ) -> Result<crate::engine::ApiResponse, String> {
        let received_at_ms = crate::engine::host_time_ms()?;
        let group = std::mem::take(&mut plan.group);
        let mut reserved = Vec::with_capacity(group.len());
        for (index, trigger) in group.into_iter().enumerate() {
            let id = if index == 0 {
                delivery.to_owned()
            } else {
                super::digest(&("github-delivery", delivery_header, &trigger.id))?
            };
            let is_affected = plan
                .evaluation
                .as_ref()
                .and_then(|e| e.set.decision(&trigger.project_id))
                .map(kiln_ci_core::monorepo::ProjectDecision::is_affected);
            // r[impl kiln.triggers.record]
            let decision = plan.decisions.get_mut(index).and_then(Option::take);
            let is_filtered = matches!(
                decision,
                Some(kiln_ci_core::trigger_filter::FilterDecision::Skip { .. })
            );
            let status = classify_trigger_status(plan.revision.is_some(), is_filtered, is_affected);
            if status == "reserved" {
                reserved.push(id.clone());
            }
            let untrusted = build_untrusted_gate(
                plan.untrusted_event.as_ref(),
                status,
                trigger.untrusted_results_satisfy_required_ci,
            )?;
            if (index > 0 || status == "skipped" || status == "filtered")
                && let Some(settings) = self
                    .state
                    .automation
                    .settings
                    .get_mut(&super::key("trigger", &trigger.id))
            {
                settings.last_status = Some(status.into());
            }
            let record = build_source_record(
                ReservedEntry {
                    id: id.clone(),
                    trigger,
                    received_at_ms,
                    status,
                    decision,
                    untrusted,
                },
                &plan,
            );
            self.state.automation.sources.insert(id, record);
        }
        if let Some((head_key, exact)) = plan.head {
            self.state.automation.heads.insert(head_key, exact);
        }
        self.persist()?;
        for id in reserved {
            self.dispatch_automation_source(&id)?;
        }
        crate::engine::api::json_response(202, self.state.automation.sources.get(delivery))
    }
}
