use std::os::unix::fs::PermissionsExt as _;

fn check_delivered_notification(
    engine: &mut kiln_web_service::engine::Engine,
    receiver: &super::sink::WebhookReceiver,
    run_id: &str,
) -> super::kit::TestResult {
    let works = engine.poll()?;
    assert_eq!(works.len(), 1);
    for work in works {
        let completion = work.deliver()?;
        engine.record_notification(completion)?;
    }
    assert_eq!(engine.poll()?.len(), 0);

    let hooks = receiver.captured.lock().clone();
    assert_eq!(hooks.len(), 1);
    let hook = hooks.first().ok_or("missing captured webhook")?;
    assert_eq!(
        hook.headers.get("authorization").map(String::as_str),
        Some("Bearer super-secret-webhook-token-value")
    );
    assert!(hook.headers.contains_key("idempotency-key"));
    assert_eq!(
        hook.body
            .pointer("/schema")
            .and_then(serde_json::Value::as_str),
        Some(kiln_web_service::rollups::RUNBOOK_SUMMARY_NOTIFICATION_SCHEMA)
    );
    assert_eq!(
        hook.body
            .pointer("/has_unknown")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        hook.body
            .pointer("/grants_authority")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let body_text = serde_json::to_string(&hook.body)?;
    assert!(!body_text.contains("sensitive-param-should-not-leak"));
    assert!(!body_text.contains("super-secret-webhook-token-value"));
    assert!(!body_text.contains("env_bindings"));
    assert!(!body_text.contains("source_env"));

    let rollup = super::setup::json_body(&super::setup::get(
        engine,
        &format!("/api/runbooks/dispatches/{run_id}/rollup"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        rollup
            .pointer("/notification/state")
            .and_then(serde_json::Value::as_str),
        Some("delivered")
    );
    Ok(())
}

fn check_crash_recovery(
    mut engine: kiln_web_service::engine::Engine,
    profile: kiln_web_service::profile::ServiceProfile,
    registry: kiln_web_service::runbooks::RunbookRegistry,
    backends: super::kit::BackendMap,
    receiver: &super::sink::WebhookReceiver,
) -> super::kit::TestResult {
    {
        let mut map = backends.lock();
        let entry = map.get_mut("proj-a").ok_or("proj-a backend missing")?;
        entry.should_fail_unknown = false;
        entry.outcome = Some(kiln_ci_core::domain::Outcome::Success);
    }
    let fo = super::setup::post(
        &mut engine,
        "/api/runbooks/audit-rollup/fanout",
        serde_json::json!({
            "request_id": "fo-crash-test",
            "targets": ["proj-a"],
            "max_concurrency": 1,
            "budget_cap": 1
        }),
    )?;
    assert!([201, 202].contains(&fo.status));
    let fo_val = super::setup::json_body(&fo)?;
    let fanout_id = super::setup::ptr_str(&fo_val, "/fanout_id")?.to_owned();
    let reserved_works = engine.poll()?;
    assert_eq!(reserved_works.len(), 1);
    drop(reserved_works);
    drop(engine);

    let mut reopened = super::setup::open_engine(profile, backends)?;
    reopened.configure_runbooks(registry)?;
    assert_eq!(reopened.poll()?.len(), 0);

    let fo_rollup = super::setup::json_body(&super::setup::get(
        &mut reopened,
        &format!("/api/runbooks/fanouts/{fanout_id}/rollup"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        fo_rollup
            .pointer("/notification/state")
            .and_then(serde_json::Value::as_str),
        Some("ambiguous")
    );
    assert_eq!(
        fo_rollup
            .pointer("/notification/error_code")
            .and_then(serde_json::Value::as_str),
        Some("restart_after_reservation")
    );
    assert_eq!(
        receiver.captured.lock().len(),
        1,
        "crashed reservation must never be resent"
    );
    Ok(())
}

#[test]
fn summary_notification_fires_once_per_completion_redacts_secrets_and_recovers_reserved_as_ambiguous()
-> super::kit::TestResult {
    let dir = tempfile::tempdir()?;
    let (p1, _sha1) = super::setup::project_profile(dir.path(), "proj-a", "onixresearch/a", 1)?;
    let profile = super::setup::make_service_profile(dir.path(), vec![p1])?;
    let ca_path = dir.path().join("ca.pem");
    let bearer_path = dir.path().join("webhook-secret");
    std::fs::write(&ca_path, super::setup::tls_fixture_bytes("ca-cert.pem")?)?;
    std::fs::write(&bearer_path, b"super-secret-webhook-token-value")?;
    std::fs::set_permissions(&bearer_path, std::fs::Permissions::from_mode(0o600))?;

    let mut receiver = super::sink::start_tls_webhook_receiver("202 Accepted")?;
    let notif = super::sink::make_hook_profile(super::sink::HookSpec {
        id: "summary-hook",
        port: receiver.port,
        is_on_success: true,
        is_on_failure: true,
        is_on_unknown: true,
        bearer_secret_file: Some(bearer_path),
        ca_path,
    })?;
    let registry = super::setup::make_registry(&[("onixresearch/a", "proj-a")], vec![notif]);
    registry.admit()?;

    let backends = std::sync::Arc::new(parking_lot::Mutex::new(std::collections::BTreeMap::new()));
    let mut engine = super::setup::open_engine(profile.clone(), std::sync::Arc::clone(&backends))?;
    let enroll = super::setup::post(
        &mut engine,
        "/api/projects",
        serde_json::json!({ "project_id": "proj-a", "request_id": "enroll-a" }),
    )?;
    assert_eq!(enroll.status, 200);
    engine.configure_runbooks(registry.clone())?;

    backends.lock().insert(
        "proj-a".into(),
        super::kit::ProjectBackend {
            outcome: None,
            should_fail_unknown: true,
            sequence: 0,
            plans: std::collections::BTreeMap::new(),
        },
    );
    let disp = super::setup::post(
        &mut engine,
        "/api/runbooks/audit-rollup/dispatch",
        serde_json::json!({
            "request_id": "disp-unk-1",
            "target": "onixresearch/a@refs/heads/main",
            "params": { "target_tag": "sensitive-param-should-not-leak" }
        }),
    )?;
    assert_eq!(disp.status, 201);
    let disp_val = super::setup::json_body(&disp)?;
    let run_id = super::setup::ptr_str(&disp_val, "/run_id")?.to_owned();

    check_delivered_notification(&mut engine, &receiver, &run_id)?;
    check_crash_recovery(engine, profile, registry, backends, &receiver)?;
    receiver.stop_and_join()?;
    Ok(())
}
