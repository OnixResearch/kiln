fn same_id_schedule_policy(
    root: &std::path::Path,
) -> crate::support::TestResult<kiln_web_service::automation::AutomationProfile> {
    let mut automation = super::super::common::helpers::policy(root)?;
    automation
        .triggers
        .first_mut()
        .ok_or_else(|| "trigger missing".to_owned())?
        .supersede_queued = true;
    let schedule = automation
        .schedules
        .first_mut()
        .ok_or_else(|| "schedule missing".to_owned())?;
    schedule.id = "github".into();
    schedule.enabled = true;
    schedule.next_due_ms = Some(1);
    Ok(automation)
}

// r[verify kiln.web.supersede.identity.scenario.origin]
#[test]
fn same_id_schedule_arrival_does_not_supersede_trigger() -> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let automation = same_id_schedule_policy(root.path())?;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let response = super::super::common::ops::trigger_push(
        &mut engine,
        "00000000-0000-4000-8000-000000000042",
        &revision,
    )?;
    assert_eq!(response.status, 202);
    let trigger_id = super::super::common::helpers::run_id(&response)?;
    let before = super::super::common::ops::get_run(&mut engine, &trigger_id)?;
    let next = super::super::common::helpers::advance(&profile, "before-schedule")?;
    super::super::common::helpers::tick(&mut engine)?;
    let after = super::super::common::ops::get_run(&mut engine, &trigger_id)?;
    assert_eq!(
        super::super::common::helpers::at(&after, "/phase"),
        super::super::common::helpers::at(&before, "/phase")
    );
    assert_eq!(
        super::super::common::helpers::at(&after, "/outcome"),
        super::super::common::helpers::at(&before, "/outcome")
    );
    assert_ne!(
        super::super::common::helpers::at(&after, "/outcome"),
        "Cancelled"
    );
    assert_eq!(
        super::super::common::helpers::at(&after, "/source_revision"),
        serde_json::json!(revision)
    );
    let scheduled_id = super::super::common::ops::find_scheduled_run(&mut engine)?;
    let scheduled_run = super::super::common::ops::get_run(&mut engine, &scheduled_id)?;
    assert_eq!(
        super::super::common::helpers::at(&scheduled_run, "/phase"),
        "queued"
    );
    assert_eq!(
        super::super::common::helpers::at(&scheduled_run, "/source_revision"),
        serde_json::json!(next)
    );
    assert_eq!(backend.lock().controls, 0);
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

#[test]
fn trigger_supersession_does_not_cancel_a_manual_run() -> crate::support::TestResult {
    let (root, profile, _revision) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    if let Some(trigger) = automation.triggers.first_mut() {
        trigger.supersede_queued = true;
    }
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let manual = crate::support::client::call(
        &mut engine,
        "POST",
        "/api/runs",
        serde_json::json!({"project_id": "fixture", "request_id": "manual-run"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(manual.status, 201);
    let manual_id =
        super::super::common::helpers::at(&crate::support::client::value(&manual)?, "/id")
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "manual id missing".to_owned())?;
    let next = super::super::common::helpers::advance(&profile, "after-manual")?;
    let response = super::super::common::ops::trigger_push(
        &mut engine,
        "00000000-0000-4000-8000-000000000031",
        &next,
    )?;
    assert_eq!(response.status, 202);
    let manual_run = super::super::common::ops::get_run(&mut engine, &manual_id)?;
    assert_ne!(
        super::super::common::helpers::at(&manual_run, "/outcome"),
        serde_json::json!("Cancelled")
    );
    assert_eq!(backend.lock().controls, 0);
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}
