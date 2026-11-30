// r[verify kiln.transport.async.hyper_shell]
// r[verify kiln.transport.async.watch_fanout]
// r[verify kiln.transport.async.bounds]

use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use kiln_http_shell::async_server::AsyncHttpLimits;
use kiln_web_service::preview::service::{PreviewServer, serve_preview_async};
use kiln_web_service::profile::ServiceProfile;
use kiln_web_service::server::{Options, ServiceContext, serve_async_http};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const TOKEN_LEN: usize = 64;
const IO_DEADLINE: Duration = Duration::from_secs(10);
const CONCURRENT_SSE_SUBSCRIBERS: usize = 256;
const EVENTS_SUBSCRIBER_COUNT: usize = 192;

fn checked<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|error| unreachable!("fixture failed: {error:?}"))
}

fn present<T>(value: Option<T>) -> T {
    value.unwrap_or_else(|| unreachable!("fixture value missing"))
}

fn build_service_context() -> (tempfile::TempDir, Arc<ServiceContext>, String, String) {
    let root = checked(tempfile::tempdir());
    let repository_path = root.path().join("repository");
    let repository = checked(git2::Repository::init(&repository_path));
    checked(fs::write(
        repository_path.join("source.txt"),
        b"exact reviewed source\n",
    ));
    let mut index = checked(repository.index());
    checked(index.add_path(std::path::Path::new("source.txt")));
    let tree_id = checked(index.write_tree());
    let tree = checked(repository.find_tree(tree_id));
    let signature = checked(git2::Signature::now("test", "test@example.invalid"));
    let _revision = checked(repository.commit(
        Some("refs/heads/main"),
        &signature,
        &signature,
        "fixture",
        &tree,
        &[],
    ));

    let operator_token = "a".repeat(TOKEN_LEN);
    let worker_token = "b".repeat(TOKEN_LEN);
    let operator_path = root.path().join("operator.token");
    let worker_path = root.path().join("worker.token");
    for (path, token) in [
        (&operator_path, operator_token.as_bytes()),
        (&worker_path, worker_token.as_bytes()),
    ] {
        checked(fs::write(path, token));
        checked(fs::set_permissions(path, fs::Permissions::from_mode(0o400)));
    }

    let profile: ServiceProfile = checked(serde_json::from_value(json!({
        "schema": "kiln.web-service.v1",
        "service_id": "async-transport-tests",
        "listen_address": "127.0.0.1:9443",
        "origin": "https://localhost:9443",
        "tls": {
            "certificate_path": root.path().join("cert.pem"),
            "private_key_path": root.path().join("key.pem"),
            "min_version": "TLS1.3"
        },
        "operator_token_file": operator_path,
        "worker_token_file": worker_path,
        "state_directory": root.path().join("state"),
        "projects": [{
            "id": "fixture",
            "label": "Fixture",
            "repository_path": repository_path,
            "reference": "refs/heads/main",
            "source_limits": {
                "max_entries": 32,
                "max_path_bytes": 1024,
                "max_file_bytes": 4096,
                "max_total_bytes": 16384
            },
            "workflow": {
                "socket_path": root.path().join("lattice.sock"),
                "allowed_user_ids": [nix::unistd::geteuid().as_raw()],
                "transport_limits": {
                    "maximum_frame_bytes": 1_048_576,
                    "maximum_log_bytes": 65_536,
                    "maximum_connections": 4,
                    "read_deadline_milliseconds": 1000,
                    "write_deadline_milliseconds": 1000
                },
                "adapter_limits": {
                    "maximum_request_bytes": 1_048_576,
                    "maximum_response_bytes": 1_048_576
                },
                "policy_id": "reviewed-policy",
                "provider_profile_id": "reviewed-lattice",
                "platform": "linux-x86_64",
                "nodes": [{
                    "id": "job",
                    "kind": "test",
                    "effect_class": "test",
                    "adapter_kind": "local",
                    "operation_identity": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                }],
                "edges": [],
                "controls": {
                    "cancel": true,
                    "pause": false,
                    "resume": false
                },
                "bounds": {
                    "max_nodes": 8,
                    "max_edges": 16,
                    "max_log_references": 32,
                    "max_log_read_bytes": 4096,
                    "max_total_log_bytes": 65_536
                }
            }
        }],
        "bounds": {
            "max_request_bytes": 16_384,
            "max_response_bytes": 1_048_576,
            "max_header_bytes": 4096,
            "max_connections": 4,
            "timeout_seconds": 2,
            "poll_interval_ms": 10,
            "max_projects": 2,
            "max_runs": 4,
            "max_artifact_bytes": 1024,
            "max_artifacts": 2,
            "max_run_artifact_bytes": 2048,
            "max_total_artifact_bytes": 4096,
            "max_log_read_bytes": 4096,
            "max_requests": 32,
            "max_events_per_run": 8,
            "max_state_bytes": 1_048_576
        }
    })));

    let context = checked(ServiceContext::from_profile(profile, &Options::default()));
    (root, Arc::new(context), operator_token, worker_token)
}

async fn send_http(addr: SocketAddr, request: &str) -> (u16, String, String) {
    let stream = checked(tokio::time::timeout(IO_DEADLINE, TcpStream::connect(addr)).await);
    let mut stream = checked(stream);
    checked(
        tokio::time::timeout(IO_DEADLINE, stream.write_all(request.as_bytes()))
            .await
            .map_err(|_| "write timeout")
            .and_then(|res| res.map_err(|_| "write error")),
    );
    let mut raw = Vec::new();
    checked(
        tokio::time::timeout(IO_DEADLINE, stream.read_to_end(&mut raw))
            .await
            .map_err(|_| "read timeout")
            .and_then(|res| res.map_err(|_| "read error")),
    );
    parse_http_response(&raw)
}

fn parse_http_response(raw: &[u8]) -> (u16, String, String) {
    let split = present(raw.windows(4).position(|window| window == b"\r\n\r\n"));
    let head = String::from_utf8_lossy(present(raw.get(..split))).into_owned();
    let body = String::from_utf8_lossy(present(raw.get(split + 4..))).into_owned();
    let status = present(
        head.lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok()),
    );
    (status, head, body)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn async_web_serves_public_badges_and_enforces_api_auth() {
    let (_root, context, operator_token, worker_token) = build_service_context();
    let bind: SocketAddr = checked("127.0.0.1:0".parse());
    let server = checked(serve_async_http(bind, context, AsyncHttpLimits::default()).await);
    let addr = server.local_addr();

    // Positive: public SVG badge does not require Authorization.
    let (status, _head, body) = send_http(
        addr,
        "GET /badges/OnixResearch/kiln.svg HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 200);
    assert!(body.contains("<svg"), "expected SVG badge, got: {body}");
    assert!(body.contains("kiln"), "expected repo label, got: {body}");

    // Negative: unauthenticated /api/projects is rejected with 401.
    let (status, _head, body) = send_http(
        addr,
        "GET /api/projects HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401);
    let err: Value = checked(serde_json::from_str(&body));
    assert_eq!(
        err.get("code").and_then(Value::as_str),
        Some("unauthorized")
    );

    // Positive: authenticated operator /api/projects succeeds with JSON list.
    let (status, _head, body) = send_http(
        addr,
        &format!(
            "GET /api/projects HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {operator_token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 200);
    let projects: Value = checked(serde_json::from_str(&body));
    assert!(
        projects
            .get("available")
            .and_then(Value::as_array)
            .is_some()
            && projects.get("enrolled").and_then(Value::as_array).is_some(),
        "expected available and enrolled arrays, got: {body}"
    );

    // Negative: unauthenticated /api/events and worker-role /api/events are rejected.
    let (status, _head, _body) = send_http(
        addr,
        "GET /api/events HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401);

    let (status, _head, body) = send_http(
        addr,
        &format!(
            "GET /api/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {worker_token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 403);
    assert!(body.contains("events_forbidden"), "unexpected body: {body}");

    // Negative: malformed /api/fleet/watch query rejected fail-closed via FLEET_RPC_REGISTRY.
    let (status, _head, body) = send_http(
        addr,
        &format!(
            "GET /api/fleet/watch?format=xml HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {operator_token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 404);
    assert!(
        body.contains("fleet_route_denied"),
        "unexpected body: {body}"
    );

    assert!(server.shutdown().await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn async_web_enforces_slowloris_408_and_oversized_body_413() {
    let (_root, context, operator_token, _worker_token) = build_service_context();
    let bind: SocketAddr = checked("127.0.0.1:0".parse());
    let limits = AsyncHttpLimits {
        header_read_timeout: Duration::from_millis(150),
        max_body_bytes: 64,
        ..AsyncHttpLimits::default()
    };
    let server = checked(serve_async_http(bind, context, limits).await);
    let addr = server.local_addr();

    // Negative: slowloris client stalls mid-header -> 408 Request Timeout.
    let mut slow = checked(TcpStream::connect(addr).await);
    checked(
        slow.write_all(b"GET /badges/OnixResearch/kiln.svg HTTP/1.1\r\nHost: localhost")
            .await,
    );
    let mut slow_resp = Vec::new();
    checked(
        tokio::time::timeout(Duration::from_secs(3), slow.read_to_end(&mut slow_resp))
            .await
            .map_err(|_| "slowloris response timeout")
            .and_then(|res| res.map_err(|_| "slowloris read error")),
    );
    let (status, _head, body) = parse_http_response(&slow_resp);
    assert_eq!(status, 408);
    assert!(
        body.contains("http_request_timeout"),
        "expected timeout code, got: {body}"
    );

    // Negative: oversized request body -> 413 Payload Too Large.
    let big_body = "x".repeat(256);
    let (status, _head, body) = send_http(
        addr,
        &format!(
            "POST /api/projects HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {operator_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big_body}",
            big_body.len()
        ),
    )
    .await;
    assert_eq!(status, 413);
    assert!(
        body.contains("http_payload_too_large"),
        "expected payload too large code, got: {body}"
    );

    assert!(server.shutdown().await.is_ok());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn async_web_watch_hub_exceeds_legacy_64_stream_ceiling_and_drains() {
    let (_root, context, operator_token, _worker_token) = build_service_context();
    let bind: SocketAddr = checked("127.0.0.1:0".parse());
    let server = checked(serve_async_http(bind, context, AsyncHttpLimits::default()).await);
    let addr = server.local_addr();

    let (ready_tx, mut ready_rx) = mpsc::channel::<usize>(CONCURRENT_SSE_SUBSCRIBERS);
    let (received_tx, mut received_rx) = mpsc::channel::<usize>(CONCURRENT_SSE_SUBSCRIBERS);
    let mut handles = Vec::with_capacity(CONCURRENT_SSE_SUBSCRIBERS);

    for idx in 0..CONCURRENT_SSE_SUBSCRIBERS {
        let ready_tx = ready_tx.clone();
        let received_tx = received_tx.clone();
        let token = operator_token.clone();
        let path = if idx < EVENTS_SUBSCRIBER_COUNT {
            "/api/events"
        } else {
            "/api/fleet/watch?format=sse"
        };
        handles.push(tokio::spawn(async move {
            let mut stream = checked(TcpStream::connect(addr).await);
            let req = format!(
                "GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
            );
            checked(stream.write_all(req.as_bytes()).await);

            let mut buf = String::new();
            let mut chunk = [0_u8; 1024];
            let mut sent_ready = false;
            let mut sent_event = false;

            loop {
                let read = checked(
                    tokio::time::timeout(IO_DEADLINE, stream.read(&mut chunk))
                        .await
                        .map_err(|_| "sse read timeout")
                        .and_then(|res| res.map_err(|_| "sse read error")),
                );
                if read == 0 {
                    break;
                }
                let slice = present(chunk.get(..read));
                buf.push_str(&String::from_utf8_lossy(slice));
                if !sent_ready && buf.contains("event: ready") {
                    assert!(
                        buf.contains("200 OK") && buf.contains("text/event-stream"),
                        "subscriber {idx} missing SSE headers: {buf}"
                    );
                    sent_ready = true;
                    let _ = ready_tx.send(idx).await;
                }
                if sent_ready && !sent_event && buf.contains("ci_fanout_tick_256") {
                    sent_event = true;
                    let _ = received_tx.send(idx).await;
                }
            }
            assert!(sent_ready, "subscriber {idx} never became ready");
            assert!(
                sent_event,
                "subscriber {idx} never received broadcast event"
            );
        }));
    }

    for _ in 0..CONCURRENT_SSE_SUBSCRIBERS {
        let _ = present(checked(
            tokio::time::timeout(IO_DEADLINE, ready_rx.recv()).await,
        ));
    }
    assert_eq!(
        server.watch_hub().active_subscribers(),
        CONCURRENT_SSE_SUBSCRIBERS,
        "WatchHub must admit >64 concurrent SSE streams"
    );

    let notified = server
        .watch_hub()
        .publish(r#"{"kind":"ci_fanout_tick_256","rev":256}"#.to_owned());
    assert_eq!(notified, CONCURRENT_SSE_SUBSCRIBERS);

    for _ in 0..CONCURRENT_SSE_SUBSCRIBERS {
        let _ = present(checked(
            tokio::time::timeout(IO_DEADLINE, received_rx.recv()).await,
        ));
    }

    // Graceful shutdown must close all 256 live SSE streams and drain cleanly.
    assert!(server.shutdown().await.is_ok());

    for handle in handles {
        checked(handle.await);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn async_preview_serves_capability_assets_enforces_bounds_and_drains() {
    let identity = "a".repeat(64);
    let preview = checked(PreviewServer::static_loopback(identity.clone(), 300));
    let limits = AsyncHttpLimits {
        header_read_timeout: Duration::from_millis(150),
        max_body_bytes: 64,
        ..AsyncHttpLimits::default()
    };
    let server = checked(serve_preview_async(preview, limits).await);
    let addr = server.local_addr();
    let launch_url = server.launch_url().to_owned();
    let cap_prefix = present(
        launch_url
            .strip_prefix(&format!("http://{addr}"))
            .and_then(|path| path.strip_suffix("index.html")),
    )
    .to_owned();

    // Positive: capability-scoped index.html and descriptor.json succeed.
    let (status, head, body) = send_http(
        addr,
        &format!(
            "GET {cap_prefix}index.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert!(head.contains("text/html"), "expected HTML header: {head}");
    assert!(!body.is_empty());

    let (status, _head, body) = send_http(
        addr,
        &format!(
            "GET {cap_prefix}descriptor.json HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 200);
    let descriptor: Value = checked(serde_json::from_str(&body));
    assert_eq!(
        descriptor.get("identity").and_then(Value::as_str),
        Some(identity.as_str())
    );

    // Positive + Negative: browser-session budget permits 2 starts, rejects 3rd with 429.
    for attempt in 0..3 {
        let (status, _head, _body) = send_http(
            addr,
            &format!(
                "GET {cap_prefix}engine/frame.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        let expected = if attempt < 2 { 200 } else { 429 };
        assert_eq!(status, expected, "frame start attempt {attempt}");
    }

    // Negative: wrong capability prefix -> 404.
    let (status, _head, _body) = send_http(
        addr,
        &format!(
            "GET /wrong/prefix/index.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 404);

    // Negative: unsupported method -> 405.
    let (status, _head, _body) = send_http(
        addr,
        &format!(
            "DELETE {cap_prefix}index.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await;
    assert_eq!(status, 405);

    // Negative: slowloris on preview listener -> 408.
    let mut slow = checked(TcpStream::connect(addr).await);
    checked(
        slow.write_all(format!("GET {cap_prefix}index.html HTTP/1.1\r\nHost: {addr}").as_bytes())
            .await,
    );
    let mut slow_resp = Vec::new();
    checked(
        tokio::time::timeout(Duration::from_secs(3), slow.read_to_end(&mut slow_resp))
            .await
            .map_err(|_| "preview slowloris timeout")
            .and_then(|res| res.map_err(|_| "preview slowloris read error")),
    );
    let (status, _head, _body) = parse_http_response(&slow_resp);
    assert_eq!(status, 408);

    // Negative: oversized body -> 413.
    let big_body = "y".repeat(256);
    let (status, _head, _body) = send_http(
        addr,
        &format!(
            "POST {cap_prefix}observation HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big_body}",
            big_body.len()
        ),
    )
    .await;
    assert_eq!(status, 413);

    assert!(server.shutdown().await.is_ok());
}
