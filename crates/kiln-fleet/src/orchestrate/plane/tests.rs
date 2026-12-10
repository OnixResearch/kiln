//! Integration test of the unified supervisor: readiness, push-based watch
//! observer, CI trigger state persistence, `/v1/health` exposure, and drain.

use std::io::{Read as _, Write as _};
use std::sync::Arc;

use super::{UnifiedPlan, run_with_shutdown};

pub(super) fn dbg<E: std::fmt::Debug>(error: E) -> String {
    format!("{error:?}")
}

pub(super) fn at(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
    value
        .pointer(pointer)
        .cloned()
        .unwrap_or(serde_json::Value::Null)
}

pub(super) fn test_service(root: &std::path::Path) -> Result<Arc<crate::api::Service>, String> {
    test_service_with_authority(root, Some("britton-desktop"))
}

pub(super) fn test_service_with_authority(
    root: &std::path::Path,
    authority_operator: Option<&str>,
) -> Result<Arc<crate::api::Service>, String> {
    test_service_with_authority_and_kek(root, authority_operator, None)
}

pub(super) fn test_service_with_authority_and_kek(
    root: &std::path::Path,
    authority_operator: Option<&str>,
    secrets_kek_file: Option<&std::path::Path>,
) -> Result<Arc<crate::api::Service>, String> {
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
    let mut doc = serde_json::json!({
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
        "wal_mode": true,
    });
    if let Some(op) = authority_operator
        && let Some(obj) = doc.as_object_mut()
    {
        obj.insert("authority_operator".to_owned(), serde_json::json!(op));
    }
    if let Some(kek) = secrets_kek_file
        && let Some(obj) = doc.as_object_mut()
    {
        obj.insert("secrets_kek_file".to_owned(), serde_json::json!(kek));
    }
    let config = crate::config::FleetConfig::from_json(&serde_json::to_vec(&doc).map_err(dbg)?)?;
    Ok(Arc::new(crate::api::Service::new(config)?))
}

pub(super) fn limits() -> kiln_http_shell::async_server::AsyncHttpLimits {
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

pub(super) fn wait_for(what: &str, mut condition: impl FnMut() -> bool) -> Result<(), String> {
    for _ in 0..2_000 {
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
            "work_targets": [{ "scheduler": "hourly", "repository": "onix/kiln" }],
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
        cluster: None,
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
    for component in ["api", "dispatcher", "watch_observer", "ci_triggers"] {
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

    // Push-based observer: a committed mutation wakes the observer without polling.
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
    for component in ["api", "dispatcher", "watch_observer", "ci_triggers"] {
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
        cluster: None,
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
        cluster: None,
    };
    // Pollers without `capture.git` are refused before anything is served,
    // and the already-started dispatch thread is joined (the call returns).
    let error = run_with_shutdown(plan, shutdown_rx)
        .err()
        .ok_or("start succeeded with an unusable poller configuration")?;
    assert!(error.contains("capture.git"), "{error}");
    Ok(())
}

pub(super) fn http_post(
    address: &str,
    path: &str,
    body: &serde_json::Value,
) -> Result<(u16, serde_json::Value), String> {
    http_post_with_headers(address, path, &[], body)
}

pub(super) fn http_post_with_headers(
    address: &str,
    path: &str,
    extra_headers: &[(&str, &str)],
    body: &serde_json::Value,
) -> Result<(u16, serde_json::Value), String> {
    let payload = body.to_string();
    let mut stream = std::net::TcpStream::connect(address).map_err(dbg)?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
        .map_err(dbg)?;
    let mut head = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        payload.len()
    );
    for (name, value) in extra_headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream
        .write_all(head.as_bytes())
        .and_then(|()| stream.write_all(payload.as_bytes()))
        .map_err(dbg)?;
    let mut response = String::new();
    stream.read_to_string(&mut response).map_err(dbg)?;
    parse_response(&response)
}

pub(super) fn http_get_json(address: &str, path: &str) -> Result<(u16, serde_json::Value), String> {
    parse_response(&http_get(address, path)?)
}

fn parse_response(response: &str) -> Result<(u16, serde_json::Value), String> {
    let status = response
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| format!("no status line in {response}"))?;
    // The body is the outermost JSON object, whatever the transfer framing.
    let (Some(start), Some(end)) = (response.find('{'), response.rfind('}')) else {
        return Err(format!("no JSON body in {response}"));
    };
    let json = response
        .get(start..=end)
        .ok_or("response body out of range")?;
    let body = serde_json::from_str(json).map_err(dbg)?;
    Ok((status, body))
}

fn work_total(address: &str) -> Result<u64, String> {
    let (status, listing) = http_get_json(address, "/v1/work")?;
    assert_eq!(status, 200, "{listing}");
    at(&listing, "/work_total")
        .as_u64()
        .ok_or_else(|| format!("work_total missing in {listing}"))
}

fn outcome(body: &serde_json::Value, pointer: &str) -> String {
    at(body, pointer).as_str().unwrap_or_default().to_owned()
}

/// `base` with the given top-level fields set.
fn with_fields(
    base: &serde_json::Value,
    fields: &[(&str, serde_json::Value)],
) -> serde_json::Value {
    let mut document = base.clone();
    if let Some(object) = document.as_object_mut() {
        for (key, value) in fields {
            object.insert((*key).to_owned(), value.clone());
        }
    }
    document
}

const REV_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

#[test]
fn http_trigger_ingress_admits_each_start_as_one_durable_work_item() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(dbg)?;
    std::fs::write(
        dir.path()
            .join(crate::orchestrate::triggers::CONFIG_FILE_NAME),
        serde_json::json!({
            "schedulers": [
                { "id": "main-ci", "rule": { "kind": "single_branch", "branch": "main" } },
                { "id": "deploy", "rule": { "kind": "force", "schema": { "params": [
                    { "name": "target",
                      "param_type": { "type": "choice", "allowed": ["x86", "arm"] },
                      "required": true },
                ] } } },
                { "id": "post-build", "rule": {
                    "kind": "dependent", "upstream_scheduler": "main-ci", "require_green": true } },
            ],
            "work_targets": [
                { "scheduler": "deploy", "repository": "onix/kiln" },
                { "scheduler": "post-build", "repository": "onix/kiln" },
            ],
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
        cluster: None,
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
    let address = at(&snapshot, "/bound/0")
        .as_str()
        .ok_or("bound address missing")?
        .to_owned();
    assert_eq!(work_total(&address)?, 0);

    // HTTP webhook -> TriggerHandle -> admitted start -> one durable work item.
    let webhook = serde_json::json!({
        "delivery_id": "delivery-1",
        "repository": "onix/kiln",
        "ref": "refs/heads/main",
        "revision": REV_A,
        "author": "alice",
    });
    let (status, first) = http_post(&address, "/v1/triggers/webhook", &webhook)?;
    assert_eq!(status, 200, "{first}");
    assert_eq!(outcome(&first, "/decisions/0/scheduler"), "main-ci");
    assert_eq!(
        outcome(&first, "/decisions/0/decision/outcome"),
        "admitted",
        "{first}"
    );
    let start_id = outcome(&first, "/decisions/0/decision/logical_start_id");
    assert_eq!(work_total(&address)?, 1);
    let (_, listing) = http_get_json(&address, "/v1/work")?;
    assert!(
        listing.to_string().contains(&start_id),
        "the work item is keyed by the logical start id: {listing}"
    );

    // Replays and redeliveries never double-admit.
    let (_, replay) = http_post(&address, "/v1/triggers/webhook", &webhook)?;
    assert_eq!(
        outcome(&replay, "/decisions/0/decision/outcome"),
        "deduplicated"
    );
    let redelivery = with_fields(&webhook, &[("delivery_id", "delivery-2".into())]);
    let (_, again) = http_post(&address, "/v1/triggers/webhook", &redelivery)?;
    assert_eq!(
        outcome(&again, "/decisions/0/decision/outcome"),
        "deduplicated"
    );
    assert_eq!(work_total(&address)?, 1);

    // Force: typed params, idempotent nonce, work lands on the configured target.
    let force = serde_json::json!({
        "scheduler": "deploy",
        "candidate_id": "cand-1",
        "request_nonce": "nonce-1",
        "params": { "target": { "type": "choice", "value": "x86" } },
    });
    let (status, forced) = http_post(&address, "/v1/triggers/force", &force)?;
    assert_eq!(status, 200, "{forced}");
    assert_eq!(outcome(&forced, "/decision/outcome"), "admitted");
    assert_eq!(work_total(&address)?, 2);
    let (_, forced_again) = http_post(&address, "/v1/triggers/force", &force)?;
    assert_eq!(outcome(&forced_again, "/decision/outcome"), "deduplicated");
    assert_eq!(work_total(&address)?, 2);
    let invalid_force = serde_json::json!({
        "scheduler": "deploy", "candidate_id": "cand-1", "request_nonce": "nonce-2", "params": {},
    });
    let (status, refused) = http_post(&address, "/v1/triggers/force", &invalid_force)?;
    assert_eq!(status, 400, "{refused}");
    assert_eq!(work_total(&address)?, 2);

    // Parent result: success fires the dependent start, failure only blocks.
    let parent = |evaluation: &str, status: &str| {
        serde_json::json!({
            "scheduler": "post-build", "upstream_scheduler": "main-ci",
            "evaluation_id": evaluation, "candidate_id": format!("git:{REV_A}"), "status": status,
        })
    };
    let (code, fired) = http_post(
        &address,
        "/v1/triggers/parent-result",
        &parent("eval-1", "succeeded"),
    )?;
    assert_eq!(code, 200, "{fired}");
    assert_eq!(outcome(&fired, "/decision/outcome"), "admitted");
    assert_eq!(work_total(&address)?, 3);
    let (_, blocked) = http_post(
        &address,
        "/v1/triggers/parent-result",
        &parent("eval-2", "failed"),
    )?;
    assert_eq!(outcome(&blocked, "/decision/outcome"), "blocked");
    assert_eq!(work_total(&address)?, 3);

    // A refused work admission acknowledges nothing: the unenrolled
    // repository is a 503, and no phantom start or work item remains.
    let stray = with_fields(
        &webhook,
        &[
            ("repository", "stranger/repo".into()),
            ("delivery_id", "delivery-3".into()),
            (
                "revision",
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
            ),
        ],
    );
    let (status, unenrolled) = http_post(&address, "/v1/triggers/webhook", &stray)?;
    assert_eq!(status, 503, "{unenrolled}");
    assert_eq!(work_total(&address)?, 3);

    // Malformed input, unknown routes and unauthorised callers are refused.
    let unknown_field = with_fields(&webhook, &[("surprise", true.into())]);
    assert_eq!(
        http_post(&address, "/v1/triggers/webhook", &unknown_field)?.0,
        400
    );
    let ghost = serde_json::json!({
        "scheduler": "ghost", "candidate_id": "c", "request_nonce": "n", "params": {},
    });
    assert_eq!(http_post(&address, "/v1/triggers/force", &ghost)?.0, 404);
    assert_eq!(http_post(&address, "/v1/triggers/nope", &webhook)?.0, 404);
    assert_eq!(http_get_json(&address, "/v1/triggers/webhook")?.0, 405);
    let peer = service.route(
        "some-peer",
        &crate::http::Request {
            method: "POST".to_owned(),
            path: "/v1/triggers/webhook".to_owned(),
            query: None,
            body: webhook.to_string().into_bytes(),
            headers: Vec::new(),
            authorization: None,
            if_none_match: None,
        },
        (service.clock)(),
    );
    assert_eq!(peer.status, 403, "{}", peer.body);
    assert_eq!(work_total(&address)?, 3);

    if shutdown_tx.send(true).is_err() {
        return Err("supervisor exited before shutdown".to_owned());
    }
    supervisor
        .join()
        .map_err(|_| "supervisor panicked".to_owned())??;
    Ok(())
}
