pub(super) enum ReadyEffect {
    Source(String),
    Schedule {
        index: usize,
        due: u64,
        /// `None` for cron schedules.
        interval: Option<u64>,
    },
    Notification {
        index: usize,
        run_id: String,
        outcome: kiln_ci_core::domain::Outcome,
        delivery_id: String,
    },
}

enum Slot<'a> {
    Trigger(&'a str),
    Schedule(usize, &'a crate::automation::ScheduleProfile),
    Notification(usize, &'a crate::automation::NotificationProfile),
}

fn find_ready_source(
    state: &crate::engine::model::DurableState,
    kind: &str,
    id: &str,
) -> Option<String> {
    state
        .automation
        .sources
        .values()
        .filter(|s| s.status == "reserved" && s.kind == kind && s.registration_id == id)
        .min_by_key(|s| (s.received_at_ms, &s.id))
        .map(|s| s.id.clone())
}

fn find_due_schedule(
    profile: &crate::automation::AutomationProfile,
    state: &crate::engine::model::DurableState,
    index: usize,
    registration: &crate::automation::ScheduleProfile,
    now: u64,
) -> Result<Option<ReadyEffect>, String> {
    if state.automation.sources.len() >= profile.max_records {
        return Ok(None);
    }
    let setting = state
        .automation
        .settings
        .get(&super::super::key("schedule", &registration.id))
        .ok_or("schedule state missing")?;
    let Some(due) = setting
        .next_due_ms
        .filter(|due| setting.enabled && *due <= now)
    else {
        return Ok(None);
    };
    let interval = if registration.cron.is_some() {
        None
    } else {
        Some(setting.interval_ms.ok_or("schedule interval missing")?)
    };
    Ok(Some(ReadyEffect::Schedule {
        index,
        due,
        interval,
    }))
}

fn find_pending_notification(
    profile: &crate::automation::AutomationProfile,
    state: &crate::engine::model::DurableState,
    index: usize,
    registration: &crate::automation::NotificationProfile,
) -> Result<Option<ReadyEffect>, String> {
    if state.automation.deliveries.len() >= profile.max_records {
        return Ok(None);
    }
    let setting = state
        .automation
        .settings
        .get(&super::super::key("notification", &registration.id))
        .ok_or("notification state missing")?;
    if !setting.enabled {
        return Ok(None);
    }
    let mut candidate: Option<(&crate::engine::model::RunRecord, String)> = None;
    for run in state.runs.values().filter(|r| {
        r.project_id == registration.project_id
            && r.ordinal > setting.notification_after_ordinal
            && r.outcome().is_terminal()
            && ((r.outcome() == kiln_ci_core::domain::Outcome::Success && setting.on_success)
                || (r.outcome() != kiln_ci_core::domain::Outcome::Success && setting.on_failure))
    }) {
        let delivery_id = super::super::digest(&("notification", &registration.id, &run.id))?;
        if !state.automation.deliveries.contains_key(&delivery_id)
            && candidate.as_ref().is_none_or(|(previous, _)| {
                (run.ordinal, &run.id) < (previous.ordinal, &previous.id)
            })
        {
            candidate = Some((run, delivery_id));
        }
    }
    Ok(
        candidate.map(|(run, delivery_id)| ReadyEffect::Notification {
            index,
            run_id: run.id.clone(),
            outcome: run.outcome(),
            delivery_id,
        }),
    )
}

/// Pure selection: at most one ready effect from the next eligible registration.
/// The cursor advances only when its effect is durably reserved by the shell.
pub(super) fn next_effect(
    profile: &crate::automation::AutomationProfile,
    state: &crate::engine::model::DurableState,
    now: u64,
) -> Result<Option<(usize, ReadyEffect)>, String> {
    let count = profile
        .triggers
        .len()
        .checked_add(profile.schedules.len())
        .and_then(|count| count.checked_add(profile.notifications.len()))
        .ok_or("automation registration count overflow")?;
    let cursor = state.automation.next_registration;
    if cursor >= count.max(1) {
        return Err("automation cursor exceeds registered authority".into());
    }
    let registrations = profile
        .triggers
        .iter()
        .map(|p| Slot::Trigger(p.id.as_str()))
        .chain(
            profile
                .schedules
                .iter()
                .enumerate()
                .map(|(index, p)| Slot::Schedule(index, p)),
        )
        .chain(
            profile
                .notifications
                .iter()
                .enumerate()
                .map(|(index, p)| Slot::Notification(index, p)),
        )
        .enumerate();
    for (index, slot) in registrations
        .clone()
        .skip(cursor)
        .chain(registrations.take(cursor))
    {
        let next = if index + 1 == count { 0 } else { index + 1 };
        let effect = match slot {
            Slot::Trigger(id) => find_ready_source(state, "trigger", id).map(ReadyEffect::Source),
            Slot::Schedule(schedule_index, registration) => {
                if let Some(id) = find_ready_source(state, "schedule", &registration.id) {
                    Some(ReadyEffect::Source(id))
                } else {
                    find_due_schedule(profile, state, schedule_index, registration, now)?
                }
            }
            Slot::Notification(notification_index, registration) => {
                find_pending_notification(profile, state, notification_index, registration)?
            }
        };
        if let Some(effect) = effect {
            return Ok(Some((next, effect)));
        }
    }
    Ok(None)
}
