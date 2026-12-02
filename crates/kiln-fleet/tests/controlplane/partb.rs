fn assert_watch_json_and_sse(
    service: &kiln_fleet::api::Service,
    now: u64,
) -> crate::fixture::TestResult {
    let watch_json = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/watch", Some("since=0"), None)?,
        now + 30,
    );
    assert_eq!(watch_json.status, 200, "{}", watch_json.body);
    let events = watch_json
        .body
        .get("events")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing events array in watch response")?;
    assert_eq!(events.len(), 5);
    assert_eq!(
        watch_json
            .body
            .get("head_rv")
            .and_then(serde_json::Value::as_u64),
        Some(5)
    );

    let watch_sse = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/watch", Some("since=3&format=sse"), None)?,
        now + 35,
    );
    assert_eq!(watch_sse.status, 200);
    let sse_text = watch_sse.sse.as_deref().unwrap_or("");
    assert!(sse_text.contains("id: 4\nevent: watch\n"), "{sse_text}");
    assert!(sse_text.contains("id: 5\nevent: bookmark\n"), "{sse_text}");

    let ahead = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/watch", Some("since=999"), None)?,
        now + 40,
    );
    assert_eq!(ahead.status, 400, "{}", ahead.body);
    Ok(())
}

#[test]
fn finalizers_and_watch_stream_json_and_sse_work() -> crate::fixture::TestResult {
    let (_dir, service) = crate::fixture::test_service()?;
    let now = 1_700_000_000_000;

    crate::fixture::attach_and_request_finish(
        &service,
        "attempt-test-001",
        &[
            kiln_fleet_core::finalizers::FinalizerKey::WorktreePruned,
            kiln_fleet_core::finalizers::FinalizerKey::ClaimReleased,
        ],
        now,
    )?;

    let confirm = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/finalizers/attempt-test-001/confirm",
            None,
            Some(serde_json::json!({ "key": "worktree_pruned" })),
        )?,
        now + 10,
    );
    assert_eq!(confirm.status, 200, "{}", confirm.body);
    assert_eq!(
        confirm
            .body
            .pointer("/finalizer/phase/phase")
            .and_then(serde_json::Value::as_str),
        Some("terminating")
    );

    let fc = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "POST",
            "/v1/finalizers/attempt-test-001/force-clear",
            None,
            Some(serde_json::json!({
                "key": "claim_released",
                "reason": "manual verified cleanup"
            })),
        )?,
        now + 20,
    );
    assert_eq!(fc.status, 200, "{}", fc.body);
    assert_eq!(
        fc.body
            .pointer("/finalizer/phase/phase")
            .and_then(serde_json::Value::as_str),
        Some("terminal")
    );
    assert_eq!(
        fc.body
            .pointer("/finalizer/phase/force_cleared")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );

    assert_watch_json_and_sse(&service, now)
}

fn seeded_fdb_and_taints_service()
-> crate::fixture::TestResult<(tempfile::TempDir, kiln_fleet::api::Service)> {
    let dir = tempfile::tempdir()?;
    crate::fixture::write_enrollment(dir.path())?;
    let tailscale = crate::fixture::fake_tailscale()?;
    let mut document = crate::fixture::config(dir.path(), &tailscale);
    if let Some(obj) = document.as_object_mut() {
        obj.insert(
            "disruption_budgets".to_owned(),
            serde_json::json!([
                {
                    "name": "core-pool",
                    "hosts": ["aspen3", "aspen1"],
                    "max_unavailable": 1
                }
            ]),
        );
        obj.insert(
            "taints".to_owned(),
            serde_json::json!({
                "aspen3": [
                    { "key": "hardware/gpu", "value": "rtx", "effect": "PreferNoSchedule" }
                ]
            }),
        );
    }
    let bytes = serde_json::to_vec(&document)?;
    let fleet_config = kiln_fleet::config::FleetConfig::from_json(&bytes)?;
    let service = kiln_fleet::api::Service::new(fleet_config)?;
    Ok((dir, service))
}

#[test]
fn store_pools_sqlite_connections_and_seeds_static_fdb_and_taints() -> crate::fixture::TestResult {
    let (_dir, service) = seeded_fdb_and_taints_service()?;
    assert!(service.store.pooled_count() >= 1);

    let now = 1_700_000_000_000;
    let budgets = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/disruption-budgets", None, None)?,
        now,
    );
    assert_eq!(budgets.status, 200, "{}", budgets.body);
    assert_eq!(
        budgets
            .body
            .pointer("/disruption_budgets/0/name")
            .and_then(serde_json::Value::as_str),
        Some("core-pool")
    );

    let snap = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/snapshot", None, None)?,
        now + 1,
    );
    assert_eq!(snap.status, 200, "{}", snap.body);
    let aspen3 = snap
        .body
        .pointer("/machines/machines")
        .and_then(serde_json::Value::as_array)
        .and_then(|arr| {
            arr.iter()
                .find(|m| m.get("machine").and_then(serde_json::Value::as_str) == Some("aspen3"))
        })
        .ok_or_else(|| format!("aspen3 missing in {}", snap.body))?;
    assert_eq!(
        aspen3
            .get("taints")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(1)
    );

    let before = service.store.pooled_count();
    for step in 0..8_u64 {
        let resp = service.route(
            crate::fixture::COORDINATOR,
            &crate::fixture::req("GET", "/v1/disruption-budgets", None, None)?,
            now + 10 + step,
        );
        assert_eq!(resp.status, 200);
    }
    assert_eq!(service.store.pooled_count(), before);
    Ok(())
}

#[test]
fn watch_and_version_long_poll_wake_immediately_on_mutation() -> crate::fixture::TestResult {
    let (_dir, service) = crate::fixture::test_service()?;
    let service = std::sync::Arc::new(service);
    let now = 1_700_000_000_000;

    let bad_wait = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req("GET", "/v1/watch", Some("since=0&wait_ms=99999"), None)?,
        now,
    );
    assert_eq!(bad_wait.status, 400, "{}", bad_wait.body);
    let bad_after = service.route(
        crate::fixture::COORDINATOR,
        &crate::fixture::req(
            "GET",
            "/v1/version",
            Some("after=not-hex&wait_ms=100"),
            None,
        )?,
        now,
    );
    assert_eq!(bad_after.status, 400, "{}", bad_after.body);

    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let watcher = std::sync::Arc::clone(&service);
    let watch_req = crate::fixture::req("GET", "/v1/watch", Some("since=0&wait_ms=5000"), None)?;
    let watch_handle = std::thread::spawn(move || {
        let watched = watcher.route(crate::fixture::COORDINATOR, &watch_req, now + 1);
        let _sent = tx.send(watched).is_ok();
    });

    let writer = std::sync::Arc::clone(&service);
    let pause_req = crate::fixture::req(
        "POST",
        "/v1/machines/aspen3/pause",
        None,
        Some(serde_json::json!({ "reason": "wakeup test" })),
    )?;
    let writer_handle = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(40));
        let resp = writer.route(crate::fixture::COORDINATOR, &pause_req, now + 50);
        assert_eq!(resp.status, 200, "{}", resp.body);
    });

    let watched = rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .map_err(|error| format!("long-poll should wake immediately on mutation: {error}"))?;
    writer_handle
        .join()
        .map_err(|_| "writer thread panicked".to_owned())?;
    watch_handle
        .join()
        .map_err(|_| "watcher thread panicked".to_owned())?;

    assert_eq!(watched.status, 200, "{}", watched.body);
    assert!(
        watched
            .body
            .get("head_rv")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0)
            >= 1,
        "{}",
        watched.body
    );
    Ok(())
}
