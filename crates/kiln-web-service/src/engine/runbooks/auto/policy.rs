use crate::engine::model::life::authority::{
    ImmutableAutomationAuthority, RetainedIdentity, StoredIdentity, changed_declarations,
    declared_settings,
};

const AUTHORITY_CHANGED: &str = "automation policy differs from retained authority; explicit state migration required: stop the service and run `kiln-web-service automation-migrate --confirm`";

/// Whether the policy is being admitted at boot or migrated on operator request.
#[derive(Clone, Copy)]
enum AuthorityMode {
    Boot,
    Migrate,
}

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

    fn max_run_ordinal(&self) -> u64 {
        self.state
            .runs
            .values()
            .fold(0_u64, |acc, r| acc.max(r.ordinal))
    }

    /// Initial runtime settings every registration of `profile` seeds.
    fn seeded_settings(
        &self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<
        std::collections::BTreeMap<String, crate::automation::RegistrationState>,
        String,
    > {
        let ordinal = self.max_run_ordinal();
        let mut seeded = std::collections::BTreeMap::new();
        for p in &profile.triggers {
            let mut value = super::settings(p.enabled, ordinal);
            value.push = p.push;
            value.pull_request = p.pull_request;
            seeded.insert(super::key("trigger", &p.id), value);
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
            seeded.insert(super::key("schedule", &p.id), value);
        }
        for p in &profile.notifications {
            let mut value = super::settings(p.enabled, ordinal);
            value.on_success = p.on_success;
            value.on_failure = p.on_failure;
            seeded.insert(super::key("notification", &p.id), value);
        }
        Ok(seeded)
    }

    /// Structural half of a migration: drop retained registrations the profile
    /// no longer declares and seed the ones it newly declares.
    fn migrate_registration_set(
        &mut self,
        profile: &crate::automation::AutomationProfile,
    ) -> Result<Vec<(String, String)>, String> {
        let seeded = self.seeded_settings(profile)?;
        let mut audit = Vec::new();
        let stale: Vec<String> = self
            .state
            .automation
            .settings
            .keys()
            .filter(|key| !seeded.contains_key(*key))
            .cloned()
            .collect();
        for key in stale {
            self.state.automation.settings.remove(&key);
            audit.push((key, "removed: no longer declared by policy".to_owned()));
        }
        for (key, seed) in seeded {
            if let std::collections::btree_map::Entry::Vacant(slot) =
                self.state.automation.settings.entry(key.clone())
            {
                slot.insert(seed);
                audit.push((key, "added: newly declared by policy".to_owned()));
            }
        }
        Ok(audit)
    }

    /// Apply the policy file's declared runtime settings to the registrations
    /// `is_changed` selects. `force` additionally clamps retained trigger and
    /// notification options to the (possibly narrowed) declared ceiling.
    /// Returns one audit entry per setting that actually changed.
    fn reconcile_declared(
        &mut self,
        profile: &crate::automation::AutomationProfile,
        is_changed: &dyn Fn(&str) -> bool,
        force: bool,
    ) -> Result<Vec<(String, String)>, String> {
        let ordinal = self.max_run_ordinal();
        let now = crate::engine::host_time_ms()?;
        let mut audit = Vec::new();
        for p in &profile.triggers {
            let key = super::key("trigger", &p.id);
            if !is_changed(&key) {
                continue;
            }
            let s = self
                .state
                .automation
                .settings
                .get_mut(&key)
                .ok_or("retained trigger missing")?;
            let before = s.enabled;
            s.enabled = p.enabled;
            if force {
                s.push = s.push && p.push;
                s.pull_request = s.pull_request && p.pull_request;
            }
            if before != s.enabled {
                audit.push((key, format!("reconciled enabled={}", s.enabled)));
            }
        }
        for p in &profile.schedules {
            let key = super::key("schedule", &p.id);
            if !is_changed(&key) {
                continue;
            }
            let cron = crate::automod::filters::cron(p)?;
            let s = self
                .state
                .automation
                .settings
                .get_mut(&key)
                .ok_or("retained schedule missing")?;
            let before = (s.enabled, s.interval_ms, s.next_due_ms);
            let was_enabled = s.enabled;
            s.enabled = p.enabled;
            match cron {
                Some(cron) => {
                    s.interval_ms = None;
                    s.next_due_ms = if !p.enabled {
                        None
                    } else if was_enabled && s.next_due_ms.is_some() {
                        s.next_due_ms
                    } else {
                        // Enabling resumes at the next occurrence, never a missed one.
                        Some(
                            cron.next_after(now)
                                .ok_or("cron schedule has no occurrence")?,
                        )
                    };
                }
                None => {
                    s.interval_ms = p.interval_ms;
                    s.next_due_ms = p.next_due_ms;
                    s.last_fired_ms = None;
                }
            }
            if before != (s.enabled, s.interval_ms, s.next_due_ms) {
                audit.push((
                    key,
                    format!(
                        "reconciled enabled={} interval_ms={:?} next_due_ms={:?}",
                        s.enabled, s.interval_ms, s.next_due_ms
                    ),
                ));
            }
        }
        for p in &profile.notifications {
            let key = super::key("notification", &p.id);
            if !is_changed(&key) {
                continue;
            }
            let s = self
                .state
                .automation
                .settings
                .get_mut(&key)
                .ok_or("retained notification missing")?;
            let before = s.enabled;
            if !s.enabled && p.enabled {
                s.notification_after_ordinal = ordinal;
            }
            s.enabled = p.enabled;
            if force {
                s.on_success = s.on_success && p.on_success;
                s.on_failure = s.on_failure && p.on_failure;
            }
            if before != s.enabled {
                audit.push((key, format!("reconciled enabled={}", s.enabled)));
            }
        }
        Ok(audit)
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

    /// Boot-time admission: the immutable authority must match the retained
    /// one exactly; runtime-owned settings the file changed are reconciled with
    /// an audit record per changed registration.
    pub fn configure_automation(
        &mut self,
        profile: crate::automation::AutomationProfile,
    ) -> Result<(), String> {
        self.apply_automation(profile, AuthorityMode::Boot)
            .map(|_| ())
    }

    /// Explicit, operator-confirmed structural migration: re-pins the retained
    /// authority to `profile`, adds and removes registrations, and re-applies
    /// every declared runtime setting. Ledger bindings are still enforced, so a
    /// registration with retained history cannot be dropped.
    pub(crate) fn migrate_automation(
        &mut self,
        profile: crate::automation::AutomationProfile,
    ) -> Result<Vec<String>, String> {
        Ok(self
            .apply_automation(profile, AuthorityMode::Migrate)?
            .into_iter()
            .map(|(key, decision)| format!("{key}: {decision}"))
            .collect())
    }

    fn apply_automation(
        &mut self,
        profile: crate::automation::AutomationProfile,
        mode: AuthorityMode,
    ) -> Result<Vec<(String, String)>, String> {
        profile.admit()?;
        self.validate_automation_projects(&profile)?;
        let authority = ImmutableAutomationAuthority::from_profile(&profile).identity()?;
        let declared = declared_settings(&profile, super::key);
        let stored = self
            .state
            .automation
            .policy_identity
            .as_deref()
            .map(StoredIdentity::parse)
            .transpose()?;
        let registration_count =
            profile.triggers.len() + profile.schedules.len() + profile.notifications.len();
        let mut audit: Vec<(String, String)> = Vec::new();
        match (stored, mode) {
            (None, _) => {
                let seeded = self.seeded_settings(&profile)?;
                self.state.automation.settings.extend(seeded);
            }
            (Some(StoredIdentity::Current(retained)), AuthorityMode::Boot) => {
                if retained.authority != authority {
                    return Err(AUTHORITY_CHANGED.into());
                }
                let changed: std::collections::BTreeSet<&str> =
                    changed_declarations(&retained.declared, &declared)
                        .into_iter()
                        .collect();
                audit = self.reconcile_declared(&profile, &|key| changed.contains(key), false)?;
            }
            (Some(StoredIdentity::Legacy(full)), AuthorityMode::Boot) => {
                // Written before the authority split: only an unchanged profile
                // can be proven to match; anything else needs a migration.
                if full != super::digest(&profile)? {
                    return Err(AUTHORITY_CHANGED.into());
                }
                audit.push((
                    "policy".into(),
                    "upgraded legacy whole-profile identity to authority identity".into(),
                ));
            }
            (Some(_), AuthorityMode::Migrate) => {
                audit = self.migrate_registration_set(&profile)?;
                audit.extend(self.reconcile_declared(&profile, &|_| true, true)?);
                if self.state.automation.next_registration >= registration_count.max(1) {
                    self.state.automation.next_registration = 0;
                }
            }
        }
        self.state.automation.policy_identity = Some(
            RetainedIdentity {
                authority,
                declared,
            }
            .encode()?,
        );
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
        let method = match mode {
            AuthorityMode::Boot => "BOOT",
            AuthorityMode::Migrate => "MIGRATE",
        };
        for (key, decision) in &audit {
            self.append_audit(
                method,
                &format!("/automation/{}", key.replace(':', "/")),
                None,
                decision,
                200,
            )?;
        }
        self.persist()?;
        Ok(audit)
    }
}
