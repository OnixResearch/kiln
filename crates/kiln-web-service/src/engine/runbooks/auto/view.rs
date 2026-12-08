impl crate::engine::Engine {
    fn setting_for(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<&crate::automation::RegistrationState, String> {
        self.state
            .automation
            .settings
            .get(&super::key(kind, id))
            .ok_or_else(|| format!("{kind} state missing"))
    }

    fn trigger_views(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<Vec<serde_json::Value>, String> {
        profile
            .triggers
            .iter()
            .map(|p| {
                let s = self.setting_for("trigger", &p.id)?;
                let scope = self
                    .profile
                    .projects
                    .iter()
                    .find(|project| project.id == p.project_id)
                    .map(|project| project.scope_view())
                    .transpose()?
                    .unwrap_or(serde_json::Value::Null);
                Ok(serde_json::json!({
                    "id": p.id, "project_id": p.project_id, "reference": p.reference,
                    "enabled": s.enabled, "push": s.push, "pull_request": s.pull_request,
                    "allow_push": p.push, "allow_pull_request": p.pull_request,
                    "last_status": s.last_status, "scope": scope, "filter": p.filter
                }))
            })
            .collect()
    }

    fn schedule_views(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<Vec<serde_json::Value>, String> {
        profile
            .schedules
            .iter()
            .map(|p| {
                let s = self.setting_for("schedule", &p.id)?;
                let resolved =
                    crate::automod::filters::cron(p)?.map(|cron| cron.resolved().to_string());
                Ok(serde_json::json!({
                    "id": p.id, "project_id": p.project_id, "reference": p.reference,
                    "enabled": s.enabled, "interval_ms": s.interval_ms, "cron": p.cron,
                    "resolved_cron": resolved, "min_interval_ms": p.min_interval_ms,
                    "max_interval_ms": p.max_interval_ms, "next_due_ms": s.next_due_ms,
                    "last_fired_ms": s.last_fired_ms, "last_status": s.last_status
                }))
            })
            .collect()
    }

    fn notification_views(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<Vec<serde_json::Value>, String> {
        profile
            .notifications
            .iter()
            .map(|p| {
                let s = self.setting_for("notification", &p.id)?;
                Ok(serde_json::json!({
                    "id": p.id, "project_id": p.project_id, "enabled": s.enabled,
                    "on_success": s.on_success, "on_failure": s.on_failure,
                    "allow_success": p.on_success, "allow_failure": p.on_failure,
                    "last_status": s.last_status
                }))
            })
            .collect()
    }

    pub(super) fn automation_view(&self) -> Result<serde_json::Value, String> {
        let Some(profile) = &self.automation_profile else {
            return Ok(serde_json::json!({
                "configured": false,
                "policy_identity": null,
                "status": "unconfigured",
                "triggers": [],
                "schedules": [],
                "notifications": [],
                "sources": [],
                "deliveries": []
            }));
        };
        let triggers = self.trigger_views(profile)?;
        let schedules = self.schedule_views(profile)?;
        let notifications = self.notification_views(profile)?;
        let mut sources: Vec<_> = self.state.automation.sources.values().collect();
        sources.sort_by_key(|r| (std::cmp::Reverse(r.received_at_ms), &r.id));
        let sources: Vec<_> = sources
            .into_iter()
            .take(profile.status_limit)
            .map(|r| {
                serde_json::json!({
                    "id": r.id, "kind": r.kind, "registration_id": r.registration_id,
                    "project_id": r.project_id, "received_at_ms": r.received_at_ms,
                    "status": r.status, "run_id": r.run_id, "error_code": r.error_code,
                    "affected": r.affected, "changed": r.changed, "filter": r.filter,
                    "source_revision": r.source_revision
                })
            })
            .collect();
        let mut deliveries: Vec<_> = self.state.automation.deliveries.values().collect();
        deliveries.sort_by_key(|r| (std::cmp::Reverse(r.reserved_at_ms), &r.id));
        let deliveries: Vec<_> = deliveries.into_iter().take(profile.status_limit).collect();
        let is_enabled = self.state.automation.settings.values().any(|r| r.enabled);
        Ok(serde_json::json!({
            "configured": true,
            "policy_identity": self.state.automation.policy_identity.as_deref().map(
                crate::engine::model::life::authority::display_digest,
            ),
            "status": if is_enabled { "enabled" } else { "disabled" },
            "triggers": triggers,
            "schedules": schedules,
            "notifications": notifications,
            "sources": sources,
            "deliveries": deliveries,
            "retention": {
                "sources": self.state.automation.sources.len(),
                "deliveries": self.state.automation.deliveries.len(),
                "requests": self.state.automation.requests.len(),
                "max_records": profile.max_records
            }
        }))
    }
}
