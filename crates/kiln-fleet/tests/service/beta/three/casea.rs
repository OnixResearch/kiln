fn assert_drain_validation(service: &kiln_fleet::api::Service) {
    let coord = crate::support::harness::COORDINATOR;
    for (method, path) in [
        ("GET", "/v1/machines/aspen3/drain"),
        ("POST", "/v1/dispatch/status"),
        ("GET", "/v1/dispatch/pause"),
        ("GET", "/v1/dispatch/resume"),
    ] {
        assert_eq!(
            service
                .route(
                    coord,
                    &crate::support::harness::request(method, path, None),
                    1_000,
                )
                .status,
            405,
            "{method} {path}"
        );
    }

    assert_eq!(
        service
            .route(
                coord,
                &crate::support::harness::request(
                    "POST",
                    "/v1/machines/unknown-host/drain",
                    Some(serde_json::json!({ "draining": true })),
                ),
                1_000,
            )
            .status,
        404
    );
    assert_eq!(
        service
            .route(
                coord,
                &crate::support::harness::request(
                    "POST",
                    "/v1/machines/BadHost/drain",
                    Some(serde_json::json!({ "draining": true })),
                ),
                1_000,
            )
            .status,
        400
    );
}

fn assert_reloaded_controls(
    reloaded: &kiln_fleet::api::Service,
) -> crate::support::harness::TestResult {
    let peer = crate::support::harness::PEER;
    let status = reloaded.route(
        peer,
        &crate::support::harness::request("GET", "/v1/dispatch/status", None),
        4_000,
    );
    assert_eq!(status.status, 200);
    assert_eq!(status.body.get("state"), Some(&serde_json::json!("paused")));
    assert_eq!(
        status.body.get("paused_reason"),
        Some(&serde_json::json!("incident freeze"))
    );
    assert_eq!(
        status.body.get("draining_machines"),
        Some(&serde_json::json!([peer]))
    );

    let machines = reloaded.route(
        peer,
        &crate::support::harness::request("GET", "/v1/machines", None),
        4_000,
    );
    assert_eq!(machines.status, 200);
    let peer_row = machines
        .body
        .get("machines")
        .and_then(serde_json::Value::as_array)
        .and_then(|rows| {
            rows.iter()
                .find(|row| row.get("machine") == Some(&serde_json::json!(peer)))
        })
        .ok_or("missing peer row")?;
    assert_eq!(peer_row.get("draining"), Some(&serde_json::json!(true)));
    assert_eq!(
        peer_row.get("drain_reason"),
        Some(&serde_json::json!("kernel upgrade"))
    );
    assert_eq!(
        peer_row.get("health"),
        Some(&serde_json::json!("unavailable"))
    );
    assert!(
        peer_row
            .get("slots")
            .is_some_and(serde_json::Value::is_null)
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.live_pane_and_machine_census]
fn machine_drain_and_dispatch_pause_require_operator_and_persist_controls()
-> crate::support::harness::TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let coord = crate::support::harness::COORDINATOR;
    let peer = crate::support::harness::PEER;
    crate::support::harness::write_enrollment(root)?;
    let document =
        crate::support::harness::config(root, crate::support::harness::fake_tailscale()?);
    let cfg = kiln_fleet::config::FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let service = std::sync::Arc::new(kiln_fleet::api::Service::new(cfg.clone())?);

    assert_drain_validation(&service);

    let drained = service.route(
        coord,
        &crate::support::harness::request(
            "POST",
            &format!("/v1/machines/{peer}/drain"),
            Some(serde_json::json!({
                "draining": true,
                "reason": "kernel upgrade",
                "request_id": "d-1"
            })),
        ),
        2_000,
    );
    assert_eq!(drained.status, 200);
    let paused = service.route(
        coord,
        &crate::support::harness::request(
            "POST",
            "/v1/dispatch/pause",
            Some(serde_json::json!({ "reason": "incident freeze", "request_id": "p-1" })),
        ),
        3_000,
    );
    assert_eq!(paused.status, 200);

    drop(service);
    let reloaded = std::sync::Arc::new(kiln_fleet::api::Service::new(cfg)?);
    assert_reloaded_controls(&reloaded)
}
