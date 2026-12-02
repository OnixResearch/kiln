fn send_pr_event(
    engine: &mut kiln_web_service::engine::Engine,
    delivery: &str,
    payload: &serde_json::Value,
) -> crate::support::TestResult<u16> {
    let encoded = serde_json::to_vec(payload).map_err(crate::support::err)?;
    let headers = super::super::common::helpers::signed(delivery, "pull_request", &encoded)?;
    Ok(engine
        .automation_trigger("github", &headers, &encoded)
        .map_err(crate::support::err)?
        .status)
}

#[test]
fn signed_pull_request_and_stale_or_unregistered_sources_have_opposite_effects()
-> crate::support::TestResult {
    let (root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let automation = super::super::common::helpers::policy(root.path())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let repo = super::super::common::helpers::repository();
    let mut body = serde_json::json!({
        "action": "synchronize",
        "repository": repo,
        "number": 7,
        "pull_request": {
            "number": 7,
            "state": "open",
            "head": {"ref": "main", "sha": revision, "repo": repo},
            "base": {"ref": "main", "sha": revision, "repo": repo}
        }
    });
    *body
        .pointer_mut("/pull_request/head/sha")
        .ok_or_else(|| "PR head missing".to_owned())? = serde_json::json!("a".repeat(40));
    assert_eq!(
        send_pr_event(&mut engine, "00000000-0000-4000-8000-000000000003", &body)?,
        409
    );
    *body
        .pointer_mut("/pull_request/head/sha")
        .ok_or_else(|| "PR head missing".to_owned())? = serde_json::json!(revision);
    *body
        .pointer_mut("/pull_request/base/ref")
        .ok_or_else(|| "PR base missing".to_owned())? = serde_json::json!("unregistered");
    assert_eq!(
        send_pr_event(&mut engine, "00000000-0000-4000-8000-000000000004", &body)?,
        403
    );
    assert_eq!(backend.lock().dispatches, 0);
    *body
        .pointer_mut("/pull_request/base/ref")
        .ok_or_else(|| "PR base missing".to_owned())? = serde_json::json!("main");
    assert_eq!(
        send_pr_event(&mut engine, "00000000-0000-4000-8000-000000000005", &body)?,
        202
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

#[test]
fn definitely_rejected_source_never_dispatches_after_enrollment_or_polling()
-> crate::support::TestResult {
    // A definite failed admission must not become a provider effect later.
    let (root, profile, revision) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    let automation = super::super::common::helpers::policy(root.path())?;
    engine
        .configure_automation(automation)
        .map_err(crate::support::err)?;
    let body = super::super::common::helpers::push(&revision)?;
    let headers = super::super::common::helpers::signed(
        "00000000-0000-4000-8000-000000000006",
        "push",
        &body,
    )?;
    assert_eq!(
        engine
            .automation_trigger("github", &headers, &body)
            .map_err(crate::support::err)?
            .status,
        202
    );
    let response = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        "/api/automation",
        kiln_web_service::engine::Role::Operator,
    )?)?;
    assert_eq!(
        super::super::common::helpers::at(&response, "/sources/0/status"),
        "rejected"
    );
    crate::support::client::enroll(&mut engine)?;
    super::super::common::helpers::tick(&mut engine)?;
    assert_eq!(backend.lock().dispatches, 0);
    assert_eq!(
        engine
            .automation_trigger("github", &headers, &body)
            .map_err(crate::support::err)?
            .status,
        409
    );
    Ok(())
}
