fn assert_replay_conflicts(
    engine: &mut kiln_web_service::engine::Engine,
    headers: &kiln_adapter_github::events::DeliveryHeaders,
    body: &[u8],
) -> crate::support::TestResult {
    assert_eq!(
        engine
            .automation_trigger("github", headers, body)
            .map_err(crate::support::err)?
            .status,
        409
    );
    let another = super::super::common::helpers::signed(
        "00000000-0000-4000-8000-000000000002",
        "push",
        body,
    )?;
    for (id, hdr) in [
        ("github", &another),
        ("other-github", headers),
        ("other-github", &another),
    ] {
        assert_eq!(
            engine
                .automation_trigger(id, hdr, body)
                .map_err(crate::support::err)?
                .status,
            409
        );
    }
    Ok(())
}

#[test]
fn signed_push_is_exact_once_across_restart_and_bad_signature_never_dispatches()
-> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let mut automation = super::super::common::helpers::policy(root.path())?;
    let mut second = automation
        .triggers
        .first()
        .ok_or_else(|| "trigger missing".to_owned())?
        .clone();
    second.id = "other-github".into();
    automation.triggers.push(second);
    let backend = super::super::common::ops::new_backend();
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    engine
        .configure_automation(automation.clone())
        .map_err(crate::support::err)?;
    let body = super::super::common::helpers::push(&revision)?;
    let headers = super::super::common::helpers::signed(
        "00000000-0000-4000-8000-000000000001",
        "push",
        &body,
    )?;
    let mut bad = headers.clone();
    bad.signature = format!("sha256={}", "0".repeat(64));
    assert_eq!(
        engine
            .automation_trigger("github", &bad, &body)
            .map_err(crate::support::err)?
            .status,
        403
    );
    assert_eq!(backend.lock().dispatches, 0);
    let response = engine
        .automation_trigger("github", &headers, &body)
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 202);
    let run =
        super::super::common::helpers::at(&crate::support::client::value(&response)?, "/run_id")
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "run identity missing".to_owned())?;
    assert_eq!(
        super::super::common::helpers::at(
            &super::super::common::ops::get_run(&mut engine, &run)?,
            "/source_revision"
        ),
        serde_json::json!(revision)
    );
    assert_eq!(backend.lock().dispatches, 1);
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    assert_replay_conflicts(&mut engine, &headers, &body)?;
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn push_trigger_id(
    engine: &mut kiln_web_service::engine::Engine,
    delivery: &str,
    revision: &str,
) -> crate::support::TestResult<String> {
    let response = super::super::common::ops::trigger_push(engine, delivery, revision)?;
    assert_eq!(response.status, 202);
    super::super::common::helpers::run_id(&response)
}

#[test]
fn new_trigger_supersedes_active_and_queued_runs_when_configured() -> crate::support::TestResult {
    let (root, profile, first_revision) = crate::support::env::fixture()?;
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
    let running = push_trigger_id(
        &mut engine,
        "00000000-0000-4000-8000-000000000011",
        &first_revision,
    )?;
    let second_revision = super::super::common::helpers::advance(&profile, "second")?;
    let queued = push_trigger_id(
        &mut engine,
        "00000000-0000-4000-8000-000000000012",
        &second_revision,
    )?;
    assert_ne!(running, queued);
    let third_revision = super::super::common::helpers::advance(&profile, "third")?;
    let third_id = push_trigger_id(
        &mut engine,
        "00000000-0000-4000-8000-000000000013",
        &third_revision,
    )?;
    let superseded = super::super::common::ops::get_run(&mut engine, &queued)?;
    // r[verify kiln.web.supersede.policy.scenario.on]
    assert_eq!(
        super::super::common::helpers::at(&superseded, "/outcome"),
        serde_json::json!("Cancelled")
    );
    let superseded_active = super::super::common::ops::get_run(&mut engine, &running)?;
    // r[verify kiln.web.supersede.active.scenario.running]
    assert_eq!(
        super::super::common::helpers::at(&superseded_active, "/outcome"),
        serde_json::json!("Cancelled")
    );
    assert_eq!(
        super::super::common::helpers::at(&superseded_active, "/error_code"),
        serde_json::json!("superseded")
    );
    assert_eq!(backend.lock().controls, 1);
    let current = super::super::common::ops::get_run(&mut engine, &third_id)?;
    assert_eq!(
        super::super::common::helpers::at(&current, "/phase"),
        serde_json::json!("queued")
    );
    assert_eq!(backend.lock().dispatches, 2);
    Ok(())
}
