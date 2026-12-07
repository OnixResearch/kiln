//! Integration test of the unified supervisor: readiness, push-based watch
//! fanout, CI trigger state persistence, `/v1/health` exposure, and drain.

use std::io::{Read as _, Write as _};
use std::sync::Arc;

use super::{UnifiedPlan, run_with_shutdown};

fn dbg<E: std::fmt::Debug>(error: E) -> String {
    format!("{error:?}")
}

fn at(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
    value
        .pointer(pointer)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

fn test_service(root: &std::path::Path) -> Result<Arc<crate::api::Service>, String> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onix/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = root.join("enrollment.json");
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(dbg)?,
    )
    .map_err(dbg)?;
    let doc = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "britton-desktop",
        "listen": ["127.0.0.1:0"],
        "peers": {},
        "operators": ["britton-desktop"],
        "tailscale": root.join("tailscale"),
        "implementer": {
            "database": root.join("implementer.sqlite"),
            "enrollment": enrollment_path,
        },
        "inventory": root.join("inventory.json"),
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "britton-desktop",
        "wal_mode": true,
    });
    let config = crate::config::FleetConfig::from_json(&serde_json::to_vec(&doc).map_err(dbg)?)?;
    Ok(Arc::new(crate::api::Service::new(config)?))
}

fn limits() -> kiln_http_shell::async_server::AsyncHttpLimits {
    kiln_http_shell::async_server::AsyncHttpLimits {
        max_header_bytes: kiln_http_shell::DEFAULT_MAX_HEADER_BYTES,
        max_headers: kiln_http_shell::DEFAULT_MAX_HEADERS,
        max_body_bytes: kiln_http_shell::DEFAULT_MAX_BODY_BYTES,
        max_connections: kiln_http_shell::async_server::MAX_CONCURRENT_CONNECTIONS,
        header_read_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::HEADER_READ_TIMEOUT_MS,
        ),
        idle_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::IDLE_KEEPALIVE_TIMEOUT_MS,
        ),
        request_timeout: std::time::Duration::from_millis(
            kiln_http_shell::async_server::DEFAULT_REQUEST_TIMEOUT_MS,
        ),
        graceful_shutdown_timeout: std::time::Duration::from_secs(2),
    }
}

fn wait_for(what: &str, mut condition: impl FnMut() -> bool) -> Result<(), String> {
    for _ in 0..1_000 {
        if condition() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(format!("timed out waiting for {what}"))
}

fn http_get(address: &str, path: &str) -> Result<String, String> {
    let mut stream = std::net::TcpStream::connect(address).map_err(dbg)?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .map_err(dbg)?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .map_err(dbg)?;
    let mut response = String::new();
    stream.read_to_string(&mut response).map_err(dbg)?;
    Ok(response)
}

#[test]
fn unified_plane_is_ready_pushes_watch_epochs_and_drains_in_order() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    // One hourly scheduler: the actor must record its mark and then sleep.
    std::fs::write(
        dir.path()
            .join(crate::orchestrate::triggers::CONFIG_FILE_NAME),
        serde_json::json!({
            "schedulers": [{
                "id": "hourly",
                "rule": { "kind": "periodic", "schedule": {
                    "interval_seconds": 3600,
                    "timezone": { "iana_label": "UTC", "utc_offset_minutes": 0 },
                    "missed_tick_policy": "skip",
                } },
            }],
        })
        .to_string(),
    )
    .map_err(dbg)?;
    let service = test_service(dir.path())?;
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let plan = UnifiedPlan {
        service: Arc::clone(&service),
        addresses: vec![std::net::SocketAddr::from(([127, 0, 0, 1], 0))],
        limits: limits(),
        has_wal: true,
    };
    let supervisor = std::thread::spawn(move || run_with_shutdown(plan, shutdown_rx));

    wait_for("readiness", || {
        service
            .control_plane_snapshot()
            .is_some_and(|snapshot| at(&snapshot, "/ready") == true)
    })?;
    let snapshot = service
        .control_plane_snapshot()
        .ok_or("control plane status missing")?;
    assert_eq!(at(&snapshot, "/mode"), "unified");
    assert_eq!(at(&snapshot, "/healthy"), true);
    for component in ["api", "dispatcher", "watch_fanout", "ci_triggers"] {
        assert_eq!(
            at(&snapshot, &format!("/components/{component}/state")),
            "running",
            "{snapshot}"
        );
    }

    // The CI actor ticked once at start-up and persisted the scheduler mark.
    let state_path = dir
        .path()
        .join(crate::orchestrate::triggers::STATE_FILE_NAME);
    wait_for("trigger state", || state_path.exists())?;
    let state = crate::orchestrate::triggers::StateFile::new(state_path).load()?;
    assert!(state.tick_marks.contains_key("hourly"));

    // `/v1/health` carries the structured readiness document.
    let address = at(&snapshot, "/bound/0")
        .as_str()
        .ok_or("bound address missing")?
        .to_owned();
    let health = http_get(&address, "/v1/health")?;
    assert!(health.starts_with("HTTP/1.1 200"), "{health}");
    assert!(health.contains("\"control_plane\""), "{health}");
    assert!(health.contains("\"mode\":\"unified\""), "{health}");

    // Push-based fanout: a committed mutation wakes the observer without polling.
    service.notify_watch();
    wait_for("watch epoch push", || {
        service.control_plane_snapshot().is_some_and(|value| {
            at(&value, "/watch/epoch")
                .as_u64()
                .is_some_and(|epoch| epoch >= 1)
        })
    })?;

    if shutdown_tx.send(true).is_err() {
        return Err("supervisor exited before shutdown".to_owned());
    }
    supervisor
        .join()
        .map_err(|_| "supervisor panicked".to_owned())??;
    let stopped = service
        .control_plane_snapshot()
        .ok_or("control plane status missing after drain")?;
    assert_eq!(at(&stopped, "/phase"), "stopped");
    assert_eq!(at(&stopped, "/ready"), false);
    for component in ["api", "dispatcher", "watch_fanout", "ci_triggers"] {
        assert_eq!(
            at(&stopped, &format!("/components/{component}/state")),
            "stopped",
            "{stopped}"
        );
    }
    Ok(())
}

#[test]
fn unified_plane_without_trigger_config_reports_ci_disabled() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    let service = test_service(dir.path())?;
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let plan = UnifiedPlan {
        service: Arc::clone(&service),
        addresses: vec![std::net::SocketAddr::from(([127, 0, 0, 1], 0))],
        limits: limits(),
        has_wal: true,
    };
    let supervisor = std::thread::spawn(move || run_with_shutdown(plan, shutdown_rx));
    wait_for("readiness", || {
        service
            .control_plane_snapshot()
            .is_some_and(|snapshot| at(&snapshot, "/ready") == true)
    })?;
    let snapshot = service
        .control_plane_snapshot()
        .ok_or("control plane status missing")?;
    assert_eq!(at(&snapshot, "/components/ci_triggers/state"), "disabled");
    assert_eq!(at(&snapshot, "/healthy"), true);
    if shutdown_tx.send(true).is_err() {
        return Err("supervisor exited before shutdown".to_owned());
    }
    supervisor
        .join()
        .map_err(|_| "supervisor panicked".to_owned())??;
    Ok(())
}

#[test]
fn invalid_trigger_config_fails_start_closed_and_stops_the_dispatcher() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    std::fs::write(
        dir.path().join(crate::orchestrate::triggers::CONFIG_FILE_NAME),
        br#"{"pollers":[{"repository":"a/b","remote":"x","ref_name":"refs/heads/main","interval_ms":5000}]}"#,
    )
    .map_err(dbg)?;
    let service = test_service(dir.path())?;
    let (_shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let plan = UnifiedPlan {
        service,
        addresses: vec![std::net::SocketAddr::from(([127, 0, 0, 1], 0))],
        limits: limits(),
        has_wal: true,
    };
    // Pollers without `capture.git` are refused before anything is served,
    // and the already-started dispatch thread is joined (the call returns).
    let error = run_with_shutdown(plan, shutdown_rx)
        .err()
        .ok_or("start succeeded with an unusable poller configuration")?;
    assert!(error.contains("capture.git"), "{error}");
    Ok(())
}
