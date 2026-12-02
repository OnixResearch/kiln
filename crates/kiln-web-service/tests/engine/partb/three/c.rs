const BUDGET_RESTART_SLEEP_MS: u64 = 1_100;

fn budget_automation(
    root: &std::path::Path,
) -> crate::support::TestResult<kiln_web_service::automation::AutomationProfile> {
    let mut automation = super::super::common::helpers::policy(root)?;
    automation.max_tick_effects = 1;
    let schedule = automation
        .schedules
        .first_mut()
        .ok_or_else(|| "schedule missing".to_owned())?;
    schedule.enabled = true;
    schedule.interval_ms = Some(1000);
    schedule.next_due_ms = Some(1);
    let mut later = schedule.clone();
    later.id = "later".into();
    automation.schedules.push(later);
    // A missing local CA produces deterministic preflight rejection, no receiver.
    let mut completion = super::super::common::net::notification(root, 443)?;
    completion.ca_certificate_file = Some(root.join("missing-ca.pem"));
    automation.notifications.push(completion);
    Ok(automation)
}

fn assert_budget_fairness(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult {
    let status = super::super::common::ops::get_automation(engine)?;
    let sources = status
        .pointer("/sources")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "sources missing".to_owned())?;
    assert!(
        sources.iter().any(|source| {
            super::super::common::helpers::at(source, "/registration_id") == "later"
        }),
        "later due schedule starved: {status}"
    );
    assert_eq!(
        super::super::common::helpers::at(&status, "/deliveries/0/registration_id"),
        "completion",
        "pending notification starved: {status}"
    );
    let deliveries = status
        .pointer("/deliveries")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "deliveries missing".to_owned())?;
    assert!(
        sources.len() + deliveries.len() <= 3,
        "tick budget exceeded"
    );
    Ok(())
}

#[test]
fn single_effect_budget_cannot_starve_later_schedule_or_pending_notification()
-> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let automation = budget_automation(root.path())?;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    assert_eq!(
        crate::support::client::start(&mut engine, "pending-notification")?.status,
        201
    );
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    for tick_index in 0..3 {
        crate::support::env::poll(&mut engine)?;
        if tick_index < 2 {
            // Keep the first registration ready, including across service restart.
            std::thread::sleep(std::time::Duration::from_millis(BUDGET_RESTART_SLEEP_MS));
            drop(engine);
            engine = crate::support::env::open(profile.clone(), backend.clone())?;
            engine
                .configure_automation(automation.clone())
                .map_err(crate::support::err)?;
        }
    }
    assert_budget_fairness(&mut engine)
}

fn assert_stale_completion_rejected(
    engine: &mut kiln_web_service::engine::Engine,
    completion: kiln_web_service::engine::NotificationCompletion,
    run: &serde_json::Value,
) -> crate::support::TestResult {
    assert!(engine.record_notification(completion).is_err());
    assert!(
        engine
            .tick_automation()
            .map_err(crate::support::err)?
            .is_empty()
    );
    let state = super::super::common::ops::get_automation(engine)?;
    assert_eq!(
        super::super::common::helpers::at(&state, "/deliveries/0/run_id"),
        super::super::common::helpers::at(run, "/id")
    );
    assert_eq!(
        super::super::common::helpers::at(&state, "/deliveries/0/status"),
        "ambiguous"
    );
    assert_eq!(
        super::super::common::helpers::at(&state, "/deliveries/0/error_code"),
        "restart_after_reservation"
    );
    Ok(())
}

#[test]
fn restart_never_resends_reserved_notification_and_rejects_stale_completion()
-> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let (port, receiver) = super::super::common::net::receiver(Some(202))?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    automation
        .notifications
        .push(super::super::common::net::notification(root.path(), port)?);
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    let run = crate::support::client::value(&crate::support::client::start(
        &mut engine,
        "reserved-before-restart",
    )?)?;
    {
        let mut state = backend.lock();
        state.is_terminal = true;
        state.sequence += 1;
    }
    let mut work = engine.poll().map_err(crate::support::err)?;
    assert_eq!(work.len(), 1);
    let completion = work
        .pop()
        .ok_or_else(|| "reserved notification missing".to_owned())?
        .deliver()
        .map_err(crate::support::err)?;
    let received = super::super::common::net::join_receiver(receiver)?;
    assert_eq!(
        super::super::common::helpers::at(&received, "/run_id"),
        super::super::common::helpers::at(&run, "/id")
    );
    // Simulate losing the service after the receiver accepts, before observation save.
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    assert_stale_completion_rejected(&mut engine, completion, &run)
}
