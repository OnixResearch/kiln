mod cron;
mod select;

struct ScheduleWork {
    index: usize,
    due: u64,
    interval: Option<u64>,
    now: u64,
    next: usize,
}

struct NotificationSpec {
    index: usize,
    run_id: String,
    outcome: kiln_core::domain::Outcome,
    delivery_id: String,
    now: u64,
    next: usize,
}

impl crate::engine::Engine {
    fn reserve_schedule_effect(&mut self, item: ScheduleWork) -> Result<(), String> {
        let schedule = self
            .automation_profile
            .as_ref()
            .ok_or("automation policy missing")?
            .schedules
            .get(item.index)
            .ok_or("schedule registration missing")?
            .clone();
        let Some(interval) = item.interval else {
            return self.reserve_cron(&schedule, item.due, item.now, item.next);
        };
        if interval == 0 {
            return Err("schedule interval must be positive".into());
        }
        let reservation = super::digest(&("schedule", &schedule.id, item.due))?;
        // Skip missed intervals; persist advance and rotation before dispatch.
        let steps = item
            .now
            .saturating_sub(item.due)
            .checked_div(interval)
            .and_then(|count| count.checked_add(1))
            .ok_or("schedule clock overflow")?;
        let next_due = item
            .due
            .checked_add(
                steps
                    .checked_mul(interval)
                    .ok_or("schedule clock overflow")?,
            )
            .ok_or("schedule clock overflow")?;
        self.state
            .automation
            .settings
            .get_mut(&super::key("schedule", &schedule.id))
            .ok_or("schedule state missing")?
            .next_due_ms = Some(next_due);
        self.state
            .automation
            .sources
            .entry(reservation.clone())
            .or_insert(crate::automation::SourceRecord {
                id: reservation.clone(),
                kind: "schedule".into(),
                registration_id: schedule.id,
                received_at_ms: item.now,
                status: "reserved".into(),
                run_id: None,
                error_code: None,
                project_id: schedule.project_id,
                reference: schedule.reference,
                pull_request: None,
                source_revision: None,
                candidate_identity: None,
                affected: None,
                changed: None,
                untrusted: None,
                filter: None,
            });
        self.state.automation.next_registration = item.next;
        self.persist()?;
        self.dispatch_automation_source(&reservation)
    }

    fn reserve_notification_effect(
        &mut self,
        item: NotificationSpec,
    ) -> Result<super::NotificationWork, String> {
        let registration = self
            .automation_profile
            .as_ref()
            .ok_or("automation policy missing")?
            .notifications
            .get(item.index)
            .ok_or("notification registration missing")?
            .clone();
        let request = kiln_adapter_webhook::project_notification(
            &registration.webhook()?,
            &kiln_core::domain::NotificationIntent {
                run_id: kiln_core::types::RunId::new(item.run_id.clone())
                    .map_err(|_| "notification run identity invalid")?,
                outcome: item.outcome,
            },
            kiln_core::types::EffectId::new(item.delivery_id.clone())
                .map_err(|_| "notification effect identity invalid")?,
            crate::automod::external("notification-policy", &registration.id)?,
            crate::automod::external("idempotency", &item.delivery_id)?,
        )
        .map_err(|_| "notification request rejected")?;
        let reservation = crate::automation::DeliveryRecord {
            id: item.delivery_id.clone(),
            registration_id: registration.id.clone(),
            run_id: item.run_id,
            reserved_at_ms: item.now,
            completed_at_ms: None,
            status: "reserved".into(),
            http_status: None,
            error_code: None,
        };
        let policy_identity = self
            .state
            .automation
            .policy_identity
            .clone()
            .ok_or("automation policy identity missing")?;
        self.state
            .automation
            .deliveries
            .insert(item.delivery_id, reservation.clone());
        self.state.automation.next_registration = item.next;
        self.persist()?;
        Ok(super::NotificationWork::from_automation(
            reservation,
            policy_identity,
            registration,
            request,
        ))
    }

    /// Reserve bounded notification work under the lock without notification I/O.
    pub fn tick_automation(&mut self) -> Result<Vec<super::NotificationWork>, String> {
        if self.storage_failed {
            return Err("durable state unavailable".into());
        }
        let Some(profile) = self.automation_profile.as_ref() else {
            return Ok(Vec::new());
        };
        let budget = profile.max_tick_effects;
        let now = crate::engine::host_time_ms()?;
        let mut notifications = Vec::with_capacity(budget);
        for _ in 0..budget {
            let profile = self
                .automation_profile
                .as_ref()
                .ok_or("automation policy missing")?;
            let Some((next, effect)) = select::next_effect(profile, &self.state, now)? else {
                break;
            };
            match effect {
                select::ReadyEffect::Source(id) => {
                    self.state.automation.next_registration = next;
                    self.persist()?;
                    self.dispatch_automation_source(&id)?;
                }
                select::ReadyEffect::Schedule {
                    index,
                    due,
                    interval,
                } => {
                    self.reserve_schedule_effect(ScheduleWork {
                        index,
                        due,
                        interval,
                        now,
                        next,
                    })?;
                }
                select::ReadyEffect::Notification {
                    index,
                    run_id,
                    outcome,
                    delivery_id,
                } => {
                    let work = self.reserve_notification_effect(NotificationSpec {
                        index,
                        run_id,
                        outcome,
                        delivery_id,
                        now,
                        next,
                    })?;
                    notifications.push(work);
                }
            }
        }
        Ok(notifications)
    }
}
