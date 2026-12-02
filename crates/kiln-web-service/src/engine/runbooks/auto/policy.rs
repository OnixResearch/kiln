impl crate::engine::Engine {
    fn validate_automation_projects(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<(), String> {
        for (project_id, reference) in profile
            .triggers
            .iter()
            .map(|p| (&p.project_id, Some(&p.reference)))
            .chain(
                profile
                    .schedules
                    .iter()
                    .map(|p| (&p.project_id, Some(&p.reference))),
            )
            .chain(profile.notifications.iter().map(|p| (&p.project_id, None)))
        {
            let project = self
                .profile
                .projects
                .iter()
                .find(|p| &p.id == project_id)
                .ok_or("automation project is not registered")?;
            if reference.is_some_and(|reference| {
                reference != &project.reference && !project.admitted_references.contains(reference)
            }) {
                return Err("automation reference is not admitted by service policy".into());
            }
        }
        Ok(())
    }

    fn init_automation_settings(
        &mut self,
        profile: &crate::automation::AutomationProfile,
        fingerprint: String,
    ) -> Result<(), String> {
        let ordinal = self
            .state
            .runs
            .values()
            .fold(0_u64, |acc, r| acc.max(r.ordinal));
        for p in &profile.triggers {
            let mut value = super::settings(p.enabled, ordinal);
            value.push = p.push;
            value.pull_request = p.pull_request;
            self.state
                .automation
                .settings
                .insert(super::key("trigger", &p.id), value);
        }
        for p in &profile.schedules {
            let mut value = super::settings(p.enabled, ordinal);
            value.interval_ms = p.interval_ms;
            // A cron schedule starts at its next occurrence after now.
            value.next_due_ms = match crate::automod::filters::cron(p)? {
                Some(cron) if p.enabled => Some(
                    cron.next_after(crate::engine::host_time_ms()?)
                        .ok_or("cron schedule has no occurrence")?,
                ),
                Some(_) => None,
                None => p.next_due_ms,
            };
            self.state
                .automation
                .settings
                .insert(super::key("schedule", &p.id), value);
        }
        for p in &profile.notifications {
            let mut value = super::settings(p.enabled, ordinal);
            value.on_success = p.on_success;
            value.on_failure = p.on_failure;
            self.state
                .automation
                .settings
                .insert(super::key("notification", &p.id), value);
        }
        self.state.automation.policy_identity = Some(fingerprint);
        Ok(())
    }

    fn validate_retained_triggers(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<(), String> {
        for p in &profile.triggers {
            let s = self
                .state
                .automation
                .settings
                .get(&super::key("trigger", &p.id))
                .ok_or("retained trigger missing")?;
            if (s.push && !p.push)
                || (s.pull_request && !p.pull_request)
                || s.interval_ms.is_some()
                || s.last_fired_ms.is_some()
                || s.next_due_ms.is_some()
                || s.on_success
                || s.on_failure
            {
                return Err("retained trigger exceeds registered authority".into());
            }
        }
        Ok(())
    }

    fn validate_retained_schedules(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<(), String> {
        for p in &profile.schedules {
            let s = self
                .state
                .automation
                .settings
                .get(&super::key("schedule", &p.id))
                .ok_or("retained schedule missing")?;
            let is_cadence_valid = match p.cron {
                Some(_) => s.interval_ms.is_none(),
                None => {
                    s.last_fired_ms.is_none()
                        && s.interval_ms
                            .is_some_and(|v| (p.min_interval_ms..=p.max_interval_ms).contains(&v))
                }
            };
            if !is_cadence_valid
                || (s.enabled && s.next_due_ms.is_none())
                || s.push
                || s.pull_request
                || s.on_success
                || s.on_failure
            {
                return Err("retained schedule exceeds registered authority".into());
            }
        }
        Ok(())
    }

    fn validate_retained_notifications(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<(), String> {
        for p in &profile.notifications {
            let s = self
                .state
                .automation
                .settings
                .get(&super::key("notification", &p.id))
                .ok_or("retained notification missing")?;
            if (s.on_success && !p.on_success)
                || (s.on_failure && !p.on_failure)
                || s.push
                || s.pull_request
                || s.interval_ms.is_some()
                || s.last_fired_ms.is_some()
                || s.next_due_ms.is_some()
            {
                return Err("retained notification exceeds registered authority".into());
            }
        }
        Ok(())
    }

    fn validate_retained_ledgers(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<(), String> {
        for source in self.state.automation.sources.values() {
            let is_admitted = match source.kind.as_str() {
                "trigger" => profile.triggers.iter().any(|p| {
                    p.id == source.registration_id
                        && p.project_id == source.project_id
                        && p.reference == source.reference
                }),
                "schedule" => profile.schedules.iter().any(|p| {
                    p.id == source.registration_id
                        && p.project_id == source.project_id
                        && p.reference == source.reference
                }),
                _ => false,
            };
            if !is_admitted
                || source.run_id.as_ref().is_some_and(|id| {
                    self.state
                        .runs
                        .get(id)
                        .is_none_or(|r| r.project_id != source.project_id)
                })
            {
                return Err("retained source reservation is not registration-bound".into());
            }
        }
        for delivery in self.state.automation.deliveries.values() {
            if !profile.notifications.iter().any(|p| {
                p.id == delivery.registration_id
                    && self
                        .state
                        .runs
                        .get(&delivery.run_id)
                        .is_some_and(|r| r.project_id == p.project_id)
            }) {
                return Err("retained notification is not registration-bound".into());
            }
        }
        Ok(())
    }

    pub fn configure_automation(
        &mut self,
        profile: crate::automation::AutomationProfile,
    ) -> Result<(), String> {
        profile.admit()?;
        self.validate_automation_projects(&profile)?;
        let fingerprint = super::digest(&profile)?;
        if self
            .state
            .automation
            .policy_identity
            .as_ref()
            .is_some_and(|id| id != &fingerprint)
        {
            return Err(
                "automation policy differs from retained authority; explicit state migration required"
                    .into(),
            );
        }
        if self.state.automation.policy_identity.is_none() {
            self.init_automation_settings(&profile, fingerprint)?;
        }
        let registration_count =
            profile.triggers.len() + profile.schedules.len() + profile.notifications.len();
        if self.state.automation.settings.len() != registration_count
            || self.state.automation.sources.len() > profile.max_records
            || self.state.automation.deliveries.len() > profile.max_records
            || self.state.automation.requests.len() > profile.max_records
        {
            return Err("retained automation registration or ledger bounds invalid".into());
        }
        if self.state.automation.next_registration >= registration_count.max(1) {
            return Err("retained automation cursor exceeds registered authority".into());
        }
        self.validate_retained_triggers(&profile)?;
        self.validate_retained_schedules(&profile)?;
        self.validate_retained_notifications(&profile)?;
        self.validate_retained_ledgers(&profile)?;
        // A crash after reservation may have delivered the request. Never resend.
        for delivery in self
            .state
            .automation
            .deliveries
            .values_mut()
            .filter(|d| d.status == "reserved")
        {
            delivery.status = "ambiguous".into();
            delivery.error_code = Some("restart_after_reservation".into());
        }
        self.automation_profile = Some(profile);
        self.persist()
    }
}
