const ROSTER_HERDR: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$HOME/roster.log"
case "$*" in
  '--session kiln-test agent list')
    printf '%s\n' '{"id":"cli","result":{"type":"agent_list","agents":[{"agent":"reviewer","agent_status":"working","name":"private-review","pane_id":"w1:p1","workspace_id":"w1"}]}}' ;;
  '--machine private-route agent list')
    if [ -f "$HOME/unreachable" ]; then
      echo 'private remote failure details' >&2
      exit 1
    fi
    printf '%s\n' '{"id":"cli","result":{"type":"agent_list","agents":[]}}' ;;
  *) exit 1 ;;
esac
"#;

thread_local! {
    static ROSTER_CLOCK: std::cell::Cell<u64> = const { std::cell::Cell::new(1_000) };
}

fn not_reporting_entry(
    root: &std::path::Path,
    machine: &str,
    is_placement_configured: bool,
) -> serde_json::Value {
    let error_code = if is_placement_configured {
        "not_reporting"
    } else {
        "placement_not_configured"
    };
    let error_detail = if is_placement_configured {
        "machine has not reported occupancy yet"
    } else {
        "machine is not configured in herdr inventory"
    };
    let inv = if !is_placement_configured {
        serde_json::Value::Null
    } else if machine == crate::fixture::PEER {
        serde_json::json!({
            "herdr_machine": "private-route", "ssh_target": "private-target",
            "worktree_root": root, "repositories": [], "agents": [],
        })
    } else {
        serde_json::json!({
            "herdr_machine": null, "ssh_target": null,
            "worktree_root": root, "repositories": [],
            "agents": [{ "kind": "omp", "slots": 1 }],
        })
    };
    serde_json::json!({
        "machine": machine,
        "placement_configured": is_placement_configured,
        "herdr_windows_configured": is_placement_configured,
        "state": "not_reporting",
        "observed_at_ms": null, "last_seen_at_ms": null, "sessions": null,
        "health": "unavailable",
        "error": { "class": "unavailable", "code": error_code, "detail": error_detail },
        "slots": null, "active_attempts": [],
        "draining": false, "drain_reason": null, "drained_at_ms": null,
        "inventory": inv,
    })
}

fn strip_and_check_pressure(
    mut body: serde_json::Value,
    expect_observed_ms: u64,
) -> Result<serde_json::Value, String> {
    let machines = body
        .get_mut("machines")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("machines array missing")?;
    let coord = machines
        .iter_mut()
        .find(|entry| {
            entry.get("machine").and_then(serde_json::Value::as_str)
                == Some(crate::fixture::COORDINATOR)
        })
        .ok_or("coordinator entry missing")?;
    let pressure = coord
        .as_object_mut()
        .ok_or("coordinator object missing")?
        .remove("pressure")
        .ok_or("coordinator reports live pressure")?;
    assert!(
        pressure
            .get("cpu_permille")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|v| v <= 1_000)
    );
    assert!(
        pressure
            .get("memory_permille")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|v| v <= 1_000)
    );
    assert_eq!(
        pressure
            .get("observed_at_ms")
            .and_then(serde_json::Value::as_u64),
        Some(expect_observed_ms)
    );
    assert!(
        pressure
            .get("fresh")
            .is_some_and(serde_json::Value::is_boolean)
    );
    assert!(
        pressure
            .get("overloaded")
            .is_some_and(serde_json::Value::is_boolean)
    );
    assert!(
        pressure
            .get("score_permille")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|v| v <= 1_000)
    );
    Ok(body)
}

fn read_roster(service: &kiln_fleet::api::Service, now_ms: u64) -> serde_json::Value {
    let response = service.route(
        crate::fixture::PEER,
        &kiln_fleet::http::Request {
            method: "GET".into(),
            path: "/v1/machines".into(),
            query: None,
            body: Vec::new(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        now_ms,
    );
    assert_eq!(response.status, 200);
    response.body
}

fn build_roster_service(
    root: &std::path::Path,
) -> crate::fixture::TestResult<(
    std::sync::Arc<kiln_fleet::api::Service>,
    kiln_fleet::dispatch::Dispatcher,
)> {
    crate::fixture::write_enrollment(root)?;
    let herdr = crate::fixture::executable("roster-herdr", ROSTER_HERDR)?;
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": herdr,
        "session": "kiln-test",
        "environment": { "home": root, "path": "/bin" },
        "machines": [
            { "label": crate::fixture::COORDINATOR, "worktree_root": root, "agents": [{ "kind": "omp", "slots": 1 }] },
            { "label": crate::fixture::PEER, "worktree_root": root, "herdr_machine": "private-route", "ssh_target": "private-target" },
        ],
    });
    std::fs::write(root.join("inventory.json"), serde_json::to_vec(&inventory)?)?;
    let mut document = crate::fixture::config(root, std::path::Path::new("/nonexistent/tailscale"));
    let object = document
        .as_object_mut()
        .ok_or("configuration must be an object")?;
    object.insert(
        "dispatch".into(),
        serde_json::json!({ "enabled": true, "kinds": ["omp"] }),
    );
    object.insert(
        "capture".into(),
        serde_json::json!({
            "git": "/bin/git", "tar": "/bin/tar", "export_root": root,
            "verification_profiles": root, "repositories": {},
        }),
    );
    let mut service = kiln_fleet::api::Service::new(kiln_fleet::config::FleetConfig::from_json(
        &serde_json::to_vec(&document)?,
    )?)?;
    service.clock = || ROSTER_CLOCK.get();
    let service = std::sync::Arc::new(service);
    let dispatcher = kiln_fleet::dispatch::Dispatcher::new(std::sync::Arc::clone(&service))?;
    Ok((service, dispatcher))
}

fn check_unreachable_and_stale_roster(
    root: &std::path::Path,
    service: &kiln_fleet::api::Service,
    dispatcher: &mut kiln_fleet::dispatch::Dispatcher,
) -> crate::fixture::TestResult {
    ROSTER_CLOCK.set(3_000);
    std::fs::write(root.join("unreachable"), "")?;
    dispatcher.tick(3_000)?;
    let failure = strip_and_check_pressure(read_roster(service, 3_001), 2_000)?;
    assert_eq!(
        failure,
        serde_json::json!({ "machines": [
            not_reporting_entry(root, "aspen1", false),
            { "machine": crate::fixture::PEER, "placement_configured": true, "herdr_windows_configured": true, "state": "unreachable",
              "observed_at_ms": 3_000, "last_seen_at_ms": 2_000, "sessions": null,
              "health": "unavailable", "error": { "class": "unavailable", "code": null, "detail": "private remote failure details" }, "slots": null,
              "active_attempts": [], "draining": false, "drain_reason": null, "drained_at_ms": null,
              "inventory": { "herdr_machine": "private-route", "ssh_target": "private-target", "worktree_root": root, "repositories": [], "agents": [] } },
            { "machine": crate::fixture::COORDINATOR, "placement_configured": true, "herdr_windows_configured": true, "state": "reporting",
              "observed_at_ms": 3_000, "last_seen_at_ms": 3_000, "sessions": 1,
              "health": "available", "error": null, "slots": { "omp": { "used": 0, "capacity": 1, "free": 1 } },
              "active_attempts": [], "draining": false, "drain_reason": null, "drained_at_ms": null,
              "inventory": { "herdr_machine": null, "ssh_target": null, "worktree_root": root, "repositories": [], "agents": [{ "kind": "omp", "slots": 1 }] } },
        ] })
    );

    let stale = strip_and_check_pressure(
        read_roster(service, 3_000 + service.config.policy.tick_ms * 3),
        2_000,
    )?;
    assert_eq!(
        stale,
        serde_json::json!({ "machines": [
            not_reporting_entry(root, "aspen1", false),
            { "machine": crate::fixture::PEER, "placement_configured": true, "herdr_windows_configured": true, "state": "stale",
              "observed_at_ms": 3_000, "last_seen_at_ms": 2_000, "sessions": null,
              "health": "unavailable", "error": { "class": "unavailable", "code": "observation_stale", "detail": "machine occupancy observation exceeded its stale window" }, "slots": null,
              "active_attempts": [], "draining": false, "drain_reason": null, "drained_at_ms": null,
              "inventory": { "herdr_machine": "private-route", "ssh_target": "private-target", "worktree_root": root, "repositories": [], "agents": [] } },
            { "machine": crate::fixture::COORDINATOR, "placement_configured": true, "herdr_windows_configured": true, "state": "stale",
              "observed_at_ms": 3_000, "last_seen_at_ms": 3_000, "sessions": null,
              "health": "unavailable", "error": { "class": "unavailable", "code": "observation_stale", "detail": "machine occupancy observation exceeded its stale window" }, "slots": null,
              "active_attempts": [], "draining": false, "drain_reason": null, "drained_at_ms": null,
              "inventory": { "herdr_machine": null, "ssh_target": null, "worktree_root": root, "repositories": [], "agents": [{ "kind": "omp", "slots": 1 }] } },
        ] })
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.aggregate_workspace]
fn enrolled_roster_reports_only_fresh_successful_herdr_counts() -> crate::fixture::TestResult {
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let (service, mut dispatcher) = build_roster_service(root)?;
    assert_eq!(
        read_roster(&service, 1_000),
        serde_json::json!({ "machines": [
            not_reporting_entry(root, "aspen1", false),
            not_reporting_entry(root, crate::fixture::PEER, true),
            not_reporting_entry(root, crate::fixture::COORDINATOR, true),
        ] })
    );
    let log = root.join("roster.log");
    assert!(!log.exists());

    ROSTER_CLOCK.set(2_000);
    assert_eq!(dispatcher.tick(2_000)?.free_slots, 1);
    assert_eq!(
        strip_and_check_pressure(read_roster(&service, 2_001), 2_000)?,
        serde_json::json!({ "machines": [
            not_reporting_entry(root, "aspen1", false),
            { "machine": crate::fixture::PEER, "placement_configured": true, "herdr_windows_configured": true, "state": "reporting",
              "observed_at_ms": 2_000, "last_seen_at_ms": 2_000, "sessions": 0,
              "health": "available", "error": null, "slots": {},
              "active_attempts": [], "draining": false, "drain_reason": null, "drained_at_ms": null,
              "inventory": { "herdr_machine": "private-route", "ssh_target": "private-target", "worktree_root": root, "repositories": [], "agents": [] } },
            { "machine": crate::fixture::COORDINATOR, "placement_configured": true, "herdr_windows_configured": true, "state": "reporting",
              "observed_at_ms": 2_000, "last_seen_at_ms": 2_000, "sessions": 1,
              "health": "available", "error": null, "slots": { "omp": { "used": 0, "capacity": 1, "free": 1 } },
              "active_attempts": [], "draining": false, "drain_reason": null, "drained_at_ms": null,
              "inventory": { "herdr_machine": null, "ssh_target": null, "worktree_root": root, "repositories": [], "agents": [{ "kind": "omp", "slots": 1 }] } },
        ] })
    );
    check_unreachable_and_stale_roster(root, &service, &mut dispatcher)?;
    assert_eq!(
        std::fs::read_to_string(log)?,
        concat!(
            "--session kiln-test agent list\n--machine private-route agent list\n",
            "--session kiln-test agent list\n--machine private-route agent list\n",
        )
    );
    Ok(())
}
