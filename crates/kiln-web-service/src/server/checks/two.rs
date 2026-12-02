use std::io::{Read as _, Write as _};
use std::os::unix::fs::PermissionsExt as _;

// r[verify kiln.web.multiplexed_sse_events]
#[test]
fn event_hub_parses_channels_fans_out_to_five_subscribers_and_prunes_drops() {
    assert_eq!(
        crate::server::bus::sse::parse_channels("/api/events"),
        Ok([true, true, true, true])
    );
    assert_eq!(
        crate::server::bus::sse::parse_channels("/api/events?channels=ci,attention"),
        Ok([true, false, false, true])
    );
    assert_eq!(
        crate::server::bus::sse::parse_channels("/api/events?channels="),
        Err(())
    );
    assert_eq!(
        crate::server::bus::sse::parse_channels("/api/events?channels=bogus"),
        Err(())
    );
    assert_eq!(
        crate::server::bus::sse::parse_channels("/api/events?other=1"),
        Err(())
    );

    let hub = crate::server::bus::fanout::EventHub::new();
    let subs: Vec<_> = (0..5)
        .map(|_| hub.subscribe([true, true, true, true]).0)
        .collect();
    assert_eq!(
        hub.state
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .subscribers
            .len(),
        5
    );

    assert!(hub.publish_ci(1, b"{\"version\":1,\"runs\":[]}".to_vec()));
    assert!(!hub.publish_ci(1, b"{\"version\":1,\"runs\":[]}".to_vec()));
    assert!(hub.publish_cairn("1:1:0".into(), b"{\"invalidated\":true}".to_vec()));

    for sub in &subs {
        let q = sub.queue.0.lock().unwrap_or_else(|_| unreachable!());
        assert_eq!(q.events.len(), 2);
        assert_eq!(q.events.front().map(|event| event.event_name()), Some("ci"));
        assert_eq!(
            q.events.get(1).map(|event| event.event_name()),
            Some("cairn")
        );
    }

    let mut iter = subs.into_iter();
    let keeper = iter.next().unwrap_or_else(|| unreachable!());
    drop(iter);
    assert_eq!(
        hub.state
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .subscribers
            .len(),
        1
    );
    drop(keeper);
    assert_eq!(
        hub.state
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .subscribers
            .len(),
        0
    );
}

fn build_watcher_engine(
    dir: &std::path::Path,
) -> Result<std::sync::Mutex<crate::engine::Engine>, Box<dyn std::error::Error>> {
    let repo_dir = dir.join("repo");
    git2::Repository::init(&repo_dir)?;
    let op_tok = dir.join("op.token");
    let wk_tok = dir.join("wk.token");
    std::fs::write(&op_tok, "a".repeat(64))?;
    std::fs::write(&wk_tok, "b".repeat(64))?;
    std::fs::set_permissions(&op_tok, std::fs::Permissions::from_mode(0o400))?;
    std::fs::set_permissions(&wk_tok, std::fs::Permissions::from_mode(0o400))?;
    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, "dummy")?;
    std::fs::write(&key_path, "dummy")?;
    let profile: crate::profile::ServiceProfile = serde_json::from_value(serde_json::json!({
        "schema": "kiln.web-service.v1",
        "service_id": "watcher-test",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {"certificate_path": cert_path, "private_key_path": key_path, "min_version": "TLS1.3"},
        "operator_token_file": op_tok,
        "worker_token_file": wk_tok,
        "state_directory": dir.join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": repo_dir,
            "reference": "refs/heads/main",
            "source_limits": {"max_entries": 32, "max_path_bytes": 1024, "max_file_bytes": 4096, "max_total_bytes": 16384},
            "workflow": {
                "socket_path": dir.join("lattice.sock"),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {"maximum_frame_bytes": 1048576, "maximum_log_bytes": 65536, "maximum_connections": 4, "read_deadline_milliseconds": 1000, "write_deadline_milliseconds": 1000},
                "adapter_limits": {"maximum_request_bytes": 1048576, "maximum_response_bytes": 1048576},
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{"id": "job", "kind": "test", "effect_class": "test", "adapter_kind": "local", "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}],
                "edges": [],
                "controls": {"cancel": true, "pause": false, "resume": false},
                "bounds": {"max_nodes": 8, "max_edges": 16, "max_log_references": 32, "max_log_read_bytes": 4096, "max_total_log_bytes": 65536}
            }
        }],
        "bounds": {
            "max_request_bytes": 16384, "max_response_bytes": 1048576, "max_header_bytes": 4096,
            "max_connections": 8, "timeout_seconds": 2, "poll_interval_ms": 10, "max_projects": 2,
            "max_runs": 4, "max_artifact_bytes": 1024, "max_artifacts": 2, "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096, "max_log_read_bytes": 4096, "max_requests": 32,
            "max_events_per_run": 8, "max_state_bytes": 1048576
        }
    }))?;
    let capability = profile
        .projects
        .first()
        .ok_or("missing project")?
        .execution_capabilities(profile.bounds.max_runs)?;
    let engine = crate::engine::Engine::open_with_ports(
        profile,
        std::collections::BTreeMap::from([(
            "fixture".to_owned(),
            Box::new(crate::server::inv::tests::DummyWorkflowPort(capability))
                as Box<dyn kiln_provider_api::WorkflowPort + Send>,
        )]),
    )?;
    Ok(std::sync::Mutex::new(engine))
}

struct MockFleetCounters {
    version_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    snapshot_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    version: std::sync::Arc<std::sync::Mutex<String>>,
}

fn spawn_mock_fleet(
    listener: std::net::TcpListener,
    counters: &MockFleetCounters,
) -> std::thread::JoinHandle<()> {
    let vc = std::sync::Arc::clone(&counters.version_calls);
    let sc = std::sync::Arc::clone(&counters.snapshot_calls);
    let fs = std::sync::Arc::clone(&counters.stop);
    let fv = std::sync::Arc::clone(&counters.version);
    std::thread::spawn(move || {
        while !fs.load(std::sync::atomic::Ordering::Acquire) {
            match listener.accept() {
                Ok((mut sock, _)) => serve_mock_fleet_conn(&mut sock, &vc, &sc, &fv),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    })
}

fn serve_mock_fleet_conn(
    sock: &mut std::net::TcpStream,
    vc: &std::sync::atomic::AtomicUsize,
    sc: &std::sync::atomic::AtomicUsize,
    fv: &std::sync::Mutex<String>,
) {
    if sock.set_nonblocking(false).is_err() {
        return;
    }
    let mut buf = [0u8; 2048];
    let n = sock.read(&mut buf).unwrap_or(0);
    let req = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
    let path = req
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    let body = match path {
        "/v1/version" => {
            vc.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let v = fv.lock().unwrap_or_else(|_| unreachable!()).clone();
            format!("{{\"version\":\"{v}\"}}")
        }
        "/v1/health" => {
            sc.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            "{\"api\":\"v1\",\"machine\":\"local\",\"version\":\"0.1.0\"}".to_owned()
        }
        "/v1/claims?include=foreign,expired" | "/v1/claims" => {
            "{\"claims\":[],\"foreign_claims\":[]}".to_owned()
        }
        "/v1/work" => "{\"ready_unclaimed\":0,\"ranked\":[],\"blocked\":[]}".to_owned(),
        "/v1/attempts" => "{\"attempts\":[]}".to_owned(),
        "/v1/decisions" => "{\"decisions\":[]}".to_owned(),
        "/v1/machines" => "{\"machines\":[]}".to_owned(),
        _ => "{\"error\":\"not_found\"}".to_owned(),
    };
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    if sock.write_all(resp.as_bytes()).is_ok() && sock.flush().is_err() {
        // Test peer closed after reading response.
    }
}

fn assert_fleet_call_counts(
    counters: &MockFleetCounters,
    expected_versions: usize,
    expected_snapshots: usize,
) {
    let ord = std::sync::atomic::Ordering::Relaxed;
    assert_eq!(counters.version_calls.load(ord), expected_versions);
    assert_eq!(counters.snapshot_calls.load(ord), expected_snapshots);
}

#[test]
fn shared_watcher_polls_upstream_fleet_once_regardless_of_subscriber_count()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let engine = build_watcher_engine(dir.path())?;
    let fleet_listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let fleet_addr = fleet_listener.local_addr()?;
    fleet_listener.set_nonblocking(true)?;
    let counters = MockFleetCounters {
        version_calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        snapshot_calls: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        stop: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        version: std::sync::Arc::new(std::sync::Mutex::new("a".repeat(64))),
    };
    let mock_handle = spawn_mock_fleet(fleet_listener, &counters);
    let fleet_client = crate::fleet::Client::new(&crate::fleet::FleetProfile {
        schema: crate::fleet::FLEET_PROFILE_SCHEMA.into(),
        address: fleet_addr.to_string(),
        timeout_ms: 2_000,
        max_response_bytes: 1_048_576,
    })?;
    let hub = crate::server::bus::fanout::EventHub::new();
    let subs: Vec<_> = (0..5)
        .map(|_| hub.subscribe([true, true, true, true]).0)
        .collect();

    crate::server::bus::poll::watcher_step(&hub, &engine, Some(&fleet_client), None);
    assert_fleet_call_counts(&counters, 1, 1);

    crate::server::bus::poll::watcher_step(&hub, &engine, Some(&fleet_client), None);
    assert_fleet_call_counts(&counters, 2, 1);

    *counters.version.lock().unwrap_or_else(|_| unreachable!()) = "b".repeat(64);
    crate::server::bus::poll::watcher_step(&hub, &engine, Some(&fleet_client), None);
    assert_fleet_call_counts(&counters, 3, 2);

    for sub in subs {
        let q = sub.queue.0.lock().unwrap_or_else(|_| unreachable!());
        let fleet_events = q
            .events
            .iter()
            .filter(|ev| ev.event_name() == "fleet")
            .count();
        assert_eq!(fleet_events, 2);
    }

    counters
        .stop
        .store(true, std::sync::atomic::Ordering::Release);
    assert!(mock_handle.join().is_ok());
    Ok(())
}
