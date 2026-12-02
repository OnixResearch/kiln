//! Shell for cron schedules: durable reservation of one due occurrence.

fn classify_reservation(
    decision: crate::schedule::Reservation,
) -> Result<(&'static str, u64, u64), String> {
    match decision {
        crate::schedule::Reservation::NotDue => {
            Err("cron schedule selected before it was due".into())
        }
        crate::schedule::Reservation::Missed {
            occurrence_ms,
            next_due_ms,
        } => Ok(("missed", occurrence_ms, next_due_ms)),
        crate::schedule::Reservation::TooClose {
            occurrence_ms,
            next_due_ms,
            ..
        } => Ok(("schedule_min_interval", occurrence_ms, next_due_ms)),
        crate::schedule::Reservation::Fire {
            occurrence_ms,
            next_due_ms,
        } => Ok(("reserved", occurrence_ms, next_due_ms)),
    }
}

fn build_schedule_record(
    reservation: String,
    schedule: &crate::automation::ScheduleProfile,
    now: u64,
    revision: Option<String>,
) -> crate::automation::SourceRecord {
    let should_dispatch = revision.is_some();
    crate::automation::SourceRecord {
        id: reservation,
        kind: "schedule".into(),
        registration_id: schedule.id.clone(),
        received_at_ms: now,
        status: if should_dispatch {
            "reserved"
        } else {
            "rejected"
        }
        .into(),
        run_id: None,
        error_code: (!should_dispatch).then(|| "schedule_source_unavailable".into()),
        project_id: schedule.project_id.clone(),
        reference: schedule.reference.clone(),
        pull_request: None,
        source_revision: revision,
        candidate_identity: None,
        affected: None,
        changed: None,
        untrusted: None,
        filter: None,
    }
}

impl crate::engine::Engine {
    fn resolve_schedule_revision(
        &self,
        schedule: &crate::automation::ScheduleProfile,
    ) -> Option<String> {
        self.profile
            .projects
            .iter()
            .find(|project| project.id == schedule.project_id)
            .and_then(|project| git2::Repository::open(&project.repository_path).ok())
            .and_then(|repository| {
                repository
                    .revparse_single(&schedule.reference)
                    .and_then(|object| object.peel_to_commit())
                    .ok()
                    .map(|commit| commit.id().to_string())
            })
    }

    // r[impl kiln.schedules.no_catch_up]
    // r[impl kiln.schedules.min_interval]
    /// Reserve one due cron occurrence. Missed occurrences (older than one
    /// minimum interval, e.g. after downtime) and occurrences closer than the
    /// minimum interval to the last fired run advance without a run. A fire
    /// binds the exact revision the schedule reference names at the due time.
    /// The next occurrence and the round-robin cursor persist before dispatch.
    pub(super) fn reserve_cron(
        &mut self,
        schedule: &crate::automation::ScheduleProfile,
        due: u64,
        now: u64,
        next: usize,
    ) -> Result<(), String> {
        let cron = crate::automod::filters::cron(schedule)?.ok_or("cron schedule missing")?;
        let settings_key = super::super::key("schedule", &schedule.id);
        let last_fired = self
            .state
            .automation
            .settings
            .get(&settings_key)
            .ok_or("schedule state missing")?
            .last_fired_ms;
        let decision = cron
            .decide(due, last_fired, now, schedule.min_interval_ms)
            .map_err(|e| e.to_string())?;
        let (status, occurrence, next_due) = classify_reservation(decision)?;
        let revision = if status == "reserved" {
            self.resolve_schedule_revision(schedule)
        } else {
            None
        };
        let setting = self
            .state
            .automation
            .settings
            .get_mut(&settings_key)
            .ok_or("schedule state missing")?;
        setting.next_due_ms = Some(next_due);
        if status != "reserved" {
            setting.last_status = Some(status.into());
            self.state.automation.next_registration = next;
            return self.persist();
        }
        // An unresolvable reference is a durable rejection, never a retry.
        let should_dispatch = revision.is_some();
        if should_dispatch {
            setting.last_fired_ms = Some(occurrence);
        } else {
            setting.last_status = Some("rejected".into());
        }
        let reservation = super::super::digest(&("schedule", &schedule.id, occurrence))?;
        let record = build_schedule_record(reservation.clone(), schedule, now, revision);
        self.state
            .automation
            .sources
            .entry(reservation.clone())
            .or_insert(record);
        self.state.automation.next_registration = next;
        self.persist()?;
        if should_dispatch {
            self.dispatch_automation_source(&reservation)?;
        }
        Ok(())
    }
}
