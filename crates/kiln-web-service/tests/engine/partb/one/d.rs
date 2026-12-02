struct ScheduleExpectation<'a> {
    scheduled_id: &'a str,
    before: &'a serde_json::Value,
    revision: &'a str,
    next: &'a str,
    manual: Option<(String, serde_json::Value)>,
}

fn start_manual_blocker(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult<(String, serde_json::Value)> {
    let response = crate::support::client::call(
        engine,
        "POST",
        "/api/runs",
        serde_json::json!({"project_id": "fixture", "request_id": "schedule-blocker"}),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 201);
    let run = crate::support::client::value(&response)?;
    let id = super::super::common::helpers::at(&run, "/id")
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "manual id missing".to_owned())?;
    Ok((id, run))
}

fn configure_same_id_schedule(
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

fn assert_schedule_survives_push(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    expected: ScheduleExpectation<'_>,
) -> crate::support::TestResult {
    let response = super::super::common::ops::trigger_push(
        engine,
        "00000000-0000-4000-8000-000000000041",
        expected.next,
    )?;
    assert_eq!(response.status, 202);
    let after = super::super::common::ops::get_run(engine, expected.scheduled_id)?;
    assert_eq!(
        super::super::common::helpers::at(&after, "/phase"),
        super::super::common::helpers::at(expected.before, "/phase")
    );
    assert_eq!(
        super::super::common::helpers::at(&after, "/outcome"),
        super::super::common::helpers::at(expected.before, "/outcome")
    );
    assert_eq!(
        super::super::common::helpers::at(&after, "/source_revision"),
        serde_json::json!(expected.revision)
    );
    assert_eq!(backend.lock().controls, 0);
    let newest = super::super::common::ops::get_run(
        engine,
        &super::super::common::helpers::run_id(&response)?,
    )?;
    assert_eq!(
        super::super::common::helpers::at(&newest, "/phase"),
        "queued"
    );
    assert_eq!(
        super::super::common::helpers::at(&newest, "/source_revision"),
        serde_json::json!(expected.next)
    );
    if let Some((id, manual_before)) = expected.manual {
        let manual_after = super::super::common::ops::get_run(engine, &id)?;
        assert_eq!(
            super::super::common::helpers::at(&manual_after, "/phase"),
            super::super::common::helpers::at(&manual_before, "/phase")
        );
        assert_eq!(
            super::super::common::helpers::at(&manual_after, "/outcome"),
            super::super::common::helpers::at(&manual_before, "/outcome")
        );
    }
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn run_schedule_survives_case(is_queued_schedule: bool) -> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let automation = configure_same_id_schedule(root.path())?;
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    let manual = if is_queued_schedule {
        Some(start_manual_blocker(&mut engine)?)
    } else {
        None
    };
    super::super::common::helpers::tick(&mut engine)?;
    let scheduled_id = super::super::common::ops::find_scheduled_run(&mut engine)?;
    let before = super::super::common::ops::get_run(&mut engine, &scheduled_id)?;
    assert_eq!(
        super::super::common::helpers::at(&before, "/source_revision"),
        serde_json::json!(revision)
    );
    if is_queued_schedule {
        assert_eq!(
            super::super::common::helpers::at(&before, "/phase"),
            "queued"
        );
    } else {
        assert_ne!(
            super::super::common::helpers::at(&before, "/phase"),
            "queued"
        );
        assert_ne!(
            super::super::common::helpers::at(&before, "/outcome"),
            "Cancelled"
        );
    }
    // Reload the pre-fix representation: its registration string alone
    // cannot distinguish this schedule from the same-id webhook.
    drop(engine);
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let next = super::super::common::helpers::advance(&profile, "after-schedule")?;
    assert_schedule_survives_push(
        &mut engine,
        &backend,
        ScheduleExpectation {
            scheduled_id: &scheduled_id,
            before: &before,
            revision: &revision,
            next: &next,
            manual,
        },
    )
}

// r[verify kiln.web.supersede.identity.scenario.origin]
#[test]
fn same_id_schedule_survives_trigger_after_restart() -> crate::support::TestResult {
    for is_queued_schedule in [false, true] {
        run_schedule_survives_case(is_queued_schedule)?;
    }
    Ok(())
}
