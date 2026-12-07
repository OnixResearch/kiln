fn deliver_all(
    engine: &mut kiln_web_service::engine::Engine,
    expected: usize,
) -> super::kit::TestResult {
    let works = engine.poll()?;
    assert_eq!(works.len(), expected);
    for work in works {
        let completion = work.deliver()?;
        engine.record_notification(completion)?;
    }
    Ok(())
}

fn assert_u64_fields(body: &serde_json::Value, pairs: &[(&str, u64)]) {
    for (path, expected) in pairs {
        assert_eq!(
            body.pointer(path).and_then(serde_json::Value::as_u64),
            Some(*expected)
        );
    }
}

fn check_fo1_delivery_view(
    engine: &mut kiln_web_service::engine::Engine,
    fo1_id: &str,
) -> super::kit::TestResult {
    let fo1_rollup = super::setup::json_body(&super::setup::get(
        engine,
        &format!("/api/runbooks/fanouts/{fo1_id}/rollup"),
        kiln_web_service::engine::Role::Viewer,
    )?)?;
    assert_eq!(
        fo1_rollup
            .pointer("/notification/state")
            .and_then(serde_json::Value::as_str),
        Some("delivered")
    );
    let deliveries = fo1_rollup
        .pointer("/notification/deliveries")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing deliveries")?;
    assert_eq!(deliveries.len(), 1);
    assert_eq!(
        deliveries
            .first()
            .and_then(|d| d.get("registration_id"))
            .and_then(serde_json::Value::as_str),
        Some("on-failure-only")
    );
    Ok(())
}

fn check_step_skipped_only(
    engine: &mut kiln_web_service::engine::Engine,
    rxs: [&super::sink::WebhookReceiver; 3],
) -> super::kit::TestResult {
    let [succ_rx, fail_rx, unk_rx] = rxs;
    let fo1 = super::setup::post(
        engine,
        "/api/runbooks/audit-rollup/fanout",
        serde_json::json!({
            "request_id": "fo-skip-only-1",
            "targets": ["proj-a", "proj-b"],
            "max_concurrency": 1,
            "budget_cap": 1
        }),
    )?;
    assert!([201, 202].contains(&fo1.status));
    let fo1_val = super::setup::json_body(&fo1)?;
    let fo1_id = super::setup::ptr_str(&fo1_val, "/fanout_id")?.to_owned();
    deliver_all(engine, 1)?;
    assert_eq!(engine.poll()?.len(), 0);
    assert_eq!(succ_rx.captured.lock().len(), 0);
    assert_eq!(unk_rx.captured.lock().len(), 0);
    {
        let fail_hooks = fail_rx.captured.lock();
        assert_eq!(fail_hooks.len(), 1);
        let body = &fail_hooks.first().ok_or("missing fail hook")?.body;
        assert_u64_fields(
            body,
            &[
                ("/counts/skipped", 1),
                ("/counts/success", 1),
                ("/counts/failure", 0),
                ("/counts/unknown", 0),
            ],
        );
        assert_eq!(
            body.pointer("/has_unknown")
                .and_then(serde_json::Value::as_bool),
            Some(false)
        );
        assert_eq!(
            body.pointer("/phase").and_then(serde_json::Value::as_str),
            Some("completed")
        );
    }
    check_fo1_delivery_view(engine, &fo1_id)
}

fn check_step_pure_unknown(
    engine: &mut kiln_web_service::engine::Engine,
    rxs: [&super::sink::WebhookReceiver; 3],
) -> super::kit::TestResult {
    let [succ_rx, fail_rx, unk_rx] = rxs;
    let fo2 = super::setup::post(
        engine,
        "/api/runbooks/audit-rollup/fanout",
        serde_json::json!({
            "request_id": "fo-pure-unknown-2",
            "targets": ["proj-c"],
            "max_concurrency": 1,
            "budget_cap": 1
        }),
    )?;
    assert!([201, 202].contains(&fo2.status));
    deliver_all(engine, 1)?;
    assert_eq!(succ_rx.captured.lock().len(), 0);
    assert_eq!(fail_rx.captured.lock().len(), 1);
    let unk_hooks = unk_rx.captured.lock();
    assert_eq!(unk_hooks.len(), 1);
    let body = &unk_hooks.first().ok_or("missing unknown hook")?.body;
    assert_eq!(
        body.pointer("/has_unknown")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_u64_fields(body, &[("/counts/unknown", 1)]);
    Ok(())
}

fn check_step_mixed_unknown_and_skipped(
    engine: &mut kiln_web_service::engine::Engine,
    rxs: [&super::sink::WebhookReceiver; 3],
) -> super::kit::TestResult {
    let [succ_rx, fail_rx, unk_rx] = rxs;
    let fo3 = super::setup::post(
        engine,
        "/api/runbooks/audit-rollup/fanout",
        serde_json::json!({
            "request_id": "fo-mixed-unk-skip-3",
            "targets": ["proj-d", "proj-e"],
            "max_concurrency": 1,
            "budget_cap": 1
        }),
    )?;
    assert!([201, 202].contains(&fo3.status));
    let fo3_val = super::setup::json_body(&fo3)?;
    assert_eq!(
        fo3_val
            .pointer("/fanout/phase")
            .and_then(serde_json::Value::as_str),
        Some("completed"),
        "unexpected fo3: {fo3_val}"
    );
    assert_u64_fields(
        &fo3_val,
        &[("/fanout/counts/unknown", 1), ("/fanout/counts/skipped", 1)],
    );
    deliver_all(engine, 2)?;
    assert_eq!(succ_rx.captured.lock().len(), 0);
    assert_eq!(fail_rx.captured.lock().len(), 2);
    let unk_hooks = unk_rx.captured.lock();
    assert_eq!(unk_hooks.len(), 2);
    let body = &unk_hooks.get(1).ok_or("missing second unknown hook")?.body;
    assert_eq!(
        body.pointer("/has_unknown")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_u64_fields(body, &[("/counts/unknown", 1), ("/counts/skipped", 1)]);
    Ok(())
}

fn seed_five_backends() -> super::kit::BackendMap {
    let entries = [
        ("proj-a", false),
        ("proj-b", false),
        ("proj-c", true),
        ("proj-d", true),
        ("proj-e", false),
    ];
    let map: std::collections::BTreeMap<String, super::kit::ProjectBackend> = entries
        .into_iter()
        .map(|(pid, is_unknown)| {
            (
                pid.to_owned(),
                super::kit::ProjectBackend {
                    outcome: (!is_unknown).then_some(kiln_ci_core::domain::Outcome::Success),
                    should_fail_unknown: is_unknown,
                    sequence: 0,
                    plans: std::collections::BTreeMap::new(),
                },
            )
        })
        .collect();
    std::sync::Arc::new(parking_lot::Mutex::new(map))
}

fn build_three_hook_registry(
    ports: [u16; 3],
    ca_path: &std::path::Path,
) -> super::kit::TestResult<kiln_web_service::runbooks::RunbookRegistry> {
    let [succ_port, fail_port, unk_port] = ports;
    let targets = [
        ("onixresearch/a", "proj-a"),
        ("onixresearch/b", "proj-b"),
        ("onixresearch/c", "proj-c"),
        ("onixresearch/d", "proj-d"),
        ("onixresearch/e", "proj-e"),
    ];
    let hooks = vec![
        super::sink::make_hook_profile(super::sink::HookSpec {
            id: "on-success-only",
            port: succ_port,
            is_on_success: true,
            is_on_failure: false,
            is_on_unknown: false,
            bearer_secret_file: None,
            ca_path: ca_path.to_path_buf(),
        })?,
        super::sink::make_hook_profile(super::sink::HookSpec {
            id: "on-failure-only",
            port: fail_port,
            is_on_success: false,
            is_on_failure: true,
            is_on_unknown: false,
            bearer_secret_file: None,
            ca_path: ca_path.to_path_buf(),
        })?,
        super::sink::make_hook_profile(super::sink::HookSpec {
            id: "on-unknown-only",
            port: unk_port,
            is_on_success: false,
            is_on_failure: false,
            is_on_unknown: true,
            bearer_secret_file: None,
            ca_path: ca_path.to_path_buf(),
        })?,
    ];
    let registry = super::setup::make_registry(&targets, hooks);
    registry.admit()?;
    Ok(registry)
}

#[test]
fn skipped_fanout_triggers_failure_notification_not_success_and_preserves_unknown()
-> super::kit::TestResult {
    let dir = tempfile::tempdir()?;
    let specs = [
        ("proj-a", "onixresearch/a", 1, "enroll-a"),
        ("proj-b", "onixresearch/b", 2, "enroll-b"),
        ("proj-c", "onixresearch/c", 3, "enroll-c"),
        ("proj-d", "onixresearch/d", 4, "enroll-d"),
        ("proj-e", "onixresearch/e", 5, "enroll-e"),
    ];
    let mut projects = Vec::with_capacity(specs.len());
    for (pid, repo, idx, _) in specs {
        projects.push(super::setup::project_profile(dir.path(), pid, repo, idx)?.0);
    }
    let profile = super::setup::make_service_profile(dir.path(), projects)?;
    let ca_path = dir.path().join("ca.pem");
    std::fs::write(&ca_path, super::setup::tls_fixture_bytes("ca-cert.pem")?)?;

    let mut succ_rx = super::sink::start_tls_webhook_receiver("202 Accepted")?;
    let mut fail_rx = super::sink::start_tls_webhook_receiver("202 Accepted")?;
    let mut unk_rx = super::sink::start_tls_webhook_receiver("202 Accepted")?;
    let registry = build_three_hook_registry([succ_rx.port, fail_rx.port, unk_rx.port], &ca_path)?;

    let mut engine = super::setup::open_engine(profile, seed_five_backends())?;
    for (pid, _, _, req) in specs {
        let resp = super::setup::post(
            &mut engine,
            "/api/projects",
            serde_json::json!({ "project_id": pid, "request_id": req }),
        )?;
        assert_eq!(resp.status, 200);
    }
    engine.configure_runbooks(registry)?;

    let rxs = [&succ_rx, &fail_rx, &unk_rx];
    check_step_skipped_only(&mut engine, rxs)?;
    check_step_pure_unknown(&mut engine, rxs)?;
    check_step_mixed_unknown_and_skipped(&mut engine, rxs)?;
    for rx in [&mut succ_rx, &mut fail_rx, &mut unk_rx] {
        rx.stop_and_join()?;
    }
    Ok(())
}
