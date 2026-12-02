fn is_denied_viewer_audit(item: &serde_json::Value) -> bool {
    let Some(audit) = item.get("audit") else {
        return false;
    };
    if audit.get("actor_id") != Some(&serde_json::json!("tailscale:42")) {
        return false;
    }
    if audit.get("status") != Some(&serde_json::json!(403)) {
        return false;
    }
    audit.pointer("/agent/harness") == Some(&serde_json::json!("omp"))
}

fn viewer_principal() -> kiln_web_service::access::Principal {
    kiln_web_service::access::Principal {
        id: "tailscale:42".into(),
        label: "Read-only member".into(),
        role: kiln_web_service::engine::Role::Viewer,
        agent: Some(kiln_web_service::access::AgentDeclaration {
            harness: "omp".into(),
            model: Some("deepseek".into()),
        }),
    }
}

#[test]
fn viewer_denials_are_attributable_and_before_effects() -> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    let viewer = viewer_principal();
    let response = engine
        .api_as(
            "POST",
            "/api/projects",
            br#"{"project_id":"fixture","request_id":"forbidden"}"#,
            &viewer,
        )
        .map_err(crate::support::err)?;
    assert_eq!(response.status, 403);
    let viewer_role = kiln_web_service::engine::Role::Viewer;
    let projects = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        "/api/projects",
        viewer_role,
    )?)?;
    assert_eq!(
        crate::support::client::field(&projects, "enrolled")?,
        &serde_json::json!([])
    );
    assert_eq!(backend.lock().dispatches, 0);
    let activity = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        "/api/activity",
        viewer_role,
    )?)?;
    let items = crate::support::client::field(&activity, "items")?
        .as_array()
        .ok_or_else(|| "items array missing".to_owned())?;
    assert!(items.iter().any(is_denied_viewer_audit));
    let session_response = engine
        .api_as("GET", "/api/session", &[], &viewer)
        .map_err(crate::support::err)?;
    let session = crate::support::client::value(&session_response)?;
    assert_eq!(
        super::helpers::ptr(&session, "/permissions/operate")?,
        false
    );
    assert_eq!(
        session.pointer("/principal/agent/harness"),
        Some(&serde_json::json!("omp"))
    );
    crate::support::client::enroll(&mut engine)?;
    assert_eq!(
        crate::support::client::start(&mut engine, "admitted")?.status,
        201
    );
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn assert_queued_cancel_is_local_and_idempotent(
    engine: &mut kiln_web_service::engine::Engine,
    backend: &std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    cancelled: &serde_json::Value,
) -> crate::support::TestResult {
    let cancel_path = format!("/api/runs/{}/control", super::helpers::run_id(cancelled)?);
    let cancel = serde_json::json!({"request_id": "queue-cancel", "action": "cancel"});
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            &cancel_path,
            cancel.clone(),
            kiln_web_service::engine::Role::Viewer,
        )?
        .status,
        403
    );
    let response = crate::support::client::call(
        engine,
        "POST",
        &cancel_path,
        cancel.clone(),
        kiln_web_service::engine::Role::Operator,
    )?;
    assert_eq!(response.status, 200);
    let body = crate::support::client::value(&response)?;
    assert_eq!(super::helpers::ptr(&body, "/outcome")?, "Cancelled");
    assert_eq!(
        crate::support::client::call(
            engine,
            "POST",
            &cancel_path,
            cancel,
            kiln_web_service::engine::Role::Operator,
        )?
        .body,
        response.body
    );
    assert_eq!(backend.lock().controls, 0);
    assert_eq!(backend.lock().dispatches, 1);
    Ok(())
}

fn assert_queue_drains_across_restarts(
    profile: kiln_web_service::profile::ServiceProfile,
    backend: std::sync::Arc<parking_lot::Mutex<crate::support::stub::Backend>>,
    active: &serde_json::Value,
    queued: &serde_json::Value,
    queued_body: &[u8],
) -> crate::support::TestResult {
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::env::poll(&mut engine)?;
    assert_eq!(backend.lock().dispatches, 1);
    let operations = crate::support::client::value(&crate::support::client::get(
        &mut engine,
        "/api/operations",
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        super::helpers::ptr(&operations, "/queue")?,
        &serde_json::json!([{
            "run_id": super::helpers::run_id(queued)?,
            "project_id": "fixture",
            "position": 1,
            "created_at_ms": super::helpers::ptr(queued, "/created_at_ms")?,
        }])
    );
    super::helpers::finish(&mut engine, &backend)?;
    assert_eq!(backend.lock().dispatches, 2);
    for run in [active, queued] {
        let fetched = crate::support::client::value(&crate::support::client::get(
            &mut engine,
            &format!("/api/runs/{}", super::helpers::run_id(run)?),
            kiln_web_service::engine::Role::Viewer,
        )?)?;
        assert_eq!(super::helpers::ptr(&fetched, "/outcome")?, "Success");
    }
    drop(engine);
    let mut engine = crate::support::env::open(profile, backend.clone())?;
    crate::support::env::poll(&mut engine)?;
    assert_eq!(backend.lock().dispatches, 2);
    assert_eq!(
        crate::support::client::start(&mut engine, "queued")?.body,
        queued_body
    );
    Ok(())
}

#[test]
fn durable_queue_dispatches_once_in_order_and_cancellation_has_no_provider_effect()
-> crate::support::TestResult {
    let (_root, profile, _) = crate::support::env::fixture()?;
    let backend =
        std::sync::Arc::new(parking_lot::Mutex::new(crate::support::stub::Backend::new()));
    let mut engine = crate::support::env::open(profile.clone(), backend.clone())?;
    crate::support::client::enroll(&mut engine)?;
    let active =
        crate::support::client::value(&crate::support::client::start(&mut engine, "active")?)?;
    let queued_response = crate::support::client::start(&mut engine, "queued")?;
    assert_eq!(queued_response.status, 202);
    let queued = crate::support::client::value(&queued_response)?;
    let cancelled =
        crate::support::client::value(&crate::support::client::start(&mut engine, "cancel-me")?)?;
    assert_queued_cancel_is_local_and_idempotent(&mut engine, &backend, &cancelled)?;
    drop(engine);
    assert_queue_drains_across_restarts(profile, backend, &active, &queued, &queued_response.body)?;
    Ok(())
}
