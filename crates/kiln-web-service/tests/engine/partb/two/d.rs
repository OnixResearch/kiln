fn post_automation(
    engine: &mut kiln_web_service::engine::Engine,
    body: serde_json::Value,
    role: kiln_web_service::engine::Role,
) -> crate::support::TestResult<u16> {
    Ok(crate::support::client::call(engine, "POST", "/api/automation", body, role)?.status)
}

fn assert_operator_automation_mutations(
    engine: &mut kiln_web_service::engine::Engine,
) -> crate::support::TestResult {
    let mutation = serde_json::json!({
        "request_id": "schedule-edit",
        "kind": "schedule",
        "id": "periodic",
        "enabled": false,
        "interval_ms": 30000
    });
    assert_eq!(
        post_automation(
            engine,
            mutation.clone(),
            kiln_web_service::engine::Role::Viewer
        )?,
        403
    );
    assert_eq!(
        post_automation(
            engine,
            mutation.clone(),
            kiln_web_service::engine::Role::Operator
        )?,
        200
    );
    let mut illegal = mutation;
    crate::support::client::set(&mut illegal, "request_id", serde_json::json!("illegal"))?;
    crate::support::client::set(&mut illegal, "interval_ms", serde_json::json!(1))?;
    assert_eq!(
        post_automation(engine, illegal, kiln_web_service::engine::Role::Operator)?,
        400
    );
    let arbitrary = serde_json::json!({
        "request_id": "arbitrary",
        "kind": "notification",
        "id": "new",
        "enabled": true,
        "url": "https://attacker.invalid"
    });
    assert_eq!(
        post_automation(engine, arbitrary, kiln_web_service::engine::Role::Operator)?,
        400
    );
    Ok(())
}

#[test]
fn due_schedule_reserves_once_and_operator_configuration_cannot_add_authority()
-> crate::support::TestResult {
    let (root, profile, _) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    let schedule = automation
        .schedules
        .first_mut()
        .ok_or_else(|| "schedule missing".to_owned())?;
    schedule.enabled = true;
    schedule.next_due_ms = Some(1);
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    super::super::common::helpers::tick(&mut engine)?;
    assert_eq!(backend.lock().dispatches, 1);
    let first = super::super::common::ops::get_automation(&mut engine)?;
    assert_eq!(
        super::super::common::helpers::at(&first, "/sources/0/kind"),
        "schedule"
    );
    assert_eq!(
        super::super::common::helpers::at(&first, "/sources/0/status"),
        "queued"
    );
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    super::super::common::helpers::tick(&mut engine)?;
    let after = super::super::common::ops::get_automation(&mut engine)?;
    assert_eq!(
        super::super::common::helpers::at(&first, "/sources"),
        super::super::common::helpers::at(&after, "/sources")
    );
    assert_eq!(backend.lock().dispatches, 1);
    assert_operator_automation_mutations(&mut engine)
}
