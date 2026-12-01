#![cfg(unix)]
#![forbid(unsafe_code)]
//! Positive and negative integration tests for the WAL-backed pooled `Store`
//! and async HTTP/1.1 + HTTP/2 `kiln-fleet` server (`BlockingPool` + `WatchHub`).

mod common;

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use common::{COORDINATOR, TestResult, config, executable, write_enrollment};
use kiln_fleet::api::Service;
use kiln_fleet::config::FleetConfig;
use kiln_fleet::server::{serve_async, serve_async_with_config, spawn_async_runtime};
use kiln_http_shell::async_server::AsyncHttpLimits;
use kiln_http_shell::blocking_pool::BlockingPoolConfig;
use kiln_http_shell::watch_hub::{WatchHubConfig, WatchItem};
use kiln_implementer::Implementer;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TAILSCALE: &str = r#"#!/bin/sh
exit 1
"#;

static FAKE_TAILSCALE: LazyLock<PathBuf> =
    LazyLock::new(|| executable("async-wal-tailscale", TAILSCALE));

struct WalFixture {
    _directory: tempfile::TempDir,
    service: Arc<Service>,
}

fn wal_fixture() -> TestResult<WalFixture> {
    let directory = tempfile::tempdir()?;
    write_enrollment(directory.path())?;
    let document = config(directory.path(), &FAKE_TAILSCALE);
    let fleet_config = FleetConfig::from_json(&serde_json::to_vec(&document)?)?;
    let mut service = Service::new(fleet_config)?;
    service.store = service.store.with_wal(true);
    Ok(WalFixture {
        _directory: directory,
        service: Arc::new(service),
    })
}

async fn read_to_eof(stream: &mut TcpStream) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 2_048];
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(read)) => {
                if let Some(slice) = chunk.get(..read) {
                    buf.extend_from_slice(slice);
                }
            }
            Ok(Err(error)) => {
                if buf.is_empty() {
                    return Err(format!("read failed: {error}"));
                }
                break;
            }
            Err(_) => return Err("timed out reading HTTP response".to_owned()),
        }
    }
    String::from_utf8(buf).map_err(|error| format!("response was not UTF-8: {error}"))
}

async fn read_until_contains(
    stream: &mut TcpStream,
    buf: &mut String,
    needle: &str,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut chunk = [0_u8; 2_048];
    while !buf.contains(needle) {
        let outcome = tokio::time::timeout_at(deadline, stream.read(&mut chunk)).await;
        match outcome {
            Ok(Ok(0)) => {
                return Err(format!(
                    "stream closed before observing {needle:?}; received: {buf:?}"
                ));
            }
            Ok(Ok(read)) => {
                let slice = chunk
                    .get(..read)
                    .ok_or_else(|| "short chunk slice".to_owned())?;
                buf.push_str(&String::from_utf8_lossy(slice));
            }
            Ok(Err(error)) => return Err(format!("stream read error: {error}")),
            Err(_) => {
                return Err(format!(
                    "timed out waiting for {needle:?}; received: {buf:?}"
                ));
            }
        }
    }
    Ok(())
}

async fn http1_json_request(
    addr: SocketAddr,
    method: &str,
    target: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), String> {
    let payload = body.map(|value| value.to_string()).unwrap_or_default();
    let wire = if body.is_some() {
        format!(
            "{method} {target} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        )
    } else {
        format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
    };

    let mut stream = TcpStream::connect(addr)
        .await
        .map_err(|error| format!("connect failed: {error}"))?;
    stream
        .write_all(wire.as_bytes())
        .await
        .map_err(|error| format!("write failed: {error}"))?;
    stream
        .flush()
        .await
        .map_err(|error| format!("flush failed: {error}"))?;

    let raw = read_to_eof(&mut stream).await?;
    let (head, body_text) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("malformed HTTP response without header delimiter: {raw:?}"))?;
    let status_line = head
        .lines()
        .next()
        .ok_or_else(|| "missing HTTP status line".to_owned())?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("missing status code in {status_line:?}"))?
        .parse::<u16>()
        .map_err(|error| format!("invalid status code in {status_line:?}: {error}"))?;
    let json_body: Value = serde_json::from_str(body_text)
        .map_err(|error| format!("invalid JSON body {body_text:?}: {error}"))?;
    Ok((status, json_body))
}

#[tokio::test]
// r[verify kiln.storage.wal_writer]
// r[verify kiln.storage.read_only_snapshot]
// r[verify kiln.transport.async.hyper_shell]
// r[verify kiln.transport.async.sqlite_pool]
// r[verify kiln.transport.async.watch_fanout]
async fn async_wal_server_serves_concurrent_requests_snapshot_observes_claims_and_drains()
-> TestResult {
    let fixture = wal_fixture()?;
    assert!(fixture.service.store.wal_mode());

    let server = serve_async(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::clone(&fixture.service),
        AsyncHttpLimits::default(),
    )
    .await?;
    let addr = server.local_addr();

    // Subscribe to WatchHub before concurrent writes so mutation fanout is observed.
    let mut watch_sub = server.watch_hub().subscribe()?;

    let mut tasks = Vec::new();
    for index in 0_u32..3 {
        tasks.push(tokio::spawn(async move {
            let (status, body) = http1_json_request(addr, "GET", "/v1/health", None).await?;
            if status != 200 {
                return Err(format!("health #{index} returned {status}: {body}"));
            }
            if body.get("machine").and_then(Value::as_str) != Some(COORDINATOR) {
                return Err(format!("unexpected health payload: {body}"));
            }
            Ok::<_, String>("health")
        }));
    }
    for index in 0_u32..2 {
        tasks.push(tokio::spawn(async move {
            let (status, body) =
                http1_json_request(addr, "GET", "/.well-known/openid-configuration", None).await?;
            if status != 200 {
                return Err(format!("oidc #{index} returned {status}: {body}"));
            }
            if body.get("issuer").and_then(Value::as_str).is_none() {
                return Err(format!("missing issuer in discovery document: {body}"));
            }
            Ok::<_, String>("oidc")
        }));
    }
    for path_suffix in ["crates/a", "crates/b", "crates/c"] {
        let claim = json!({
            "scope": format!("OnixResearch/kiln {path_suffix}"),
            "tool": "omp",
            "session": format!("session-{path_suffix}"),
            "purpose": "concurrent WAL async server verification",
        });
        tasks.push(tokio::spawn(async move {
            let (status, body) =
                http1_json_request(addr, "POST", "/v1/claims", Some(&claim)).await?;
            if status != 201 {
                return Err(format!("claim {path_suffix} returned {status}: {body}"));
            }
            if body
                .pointer("/claim/fence")
                .and_then(Value::as_u64)
                .is_none()
                && body.get("fence").and_then(Value::as_u64).is_none()
            {
                return Err(format!("missing fence in claim response: {body}"));
            }
            Ok::<_, String>("claim")
        }));
    }

    for task in tasks {
        let label = task.await??;
        assert!(!label.is_empty());
    }

    // All 3 claim mutations should have fanned out over WatchHub.
    let mut watch_notifications = 0_usize;
    for _ in 0..3 {
        let item = tokio::time::timeout(Duration::from_secs(2), watch_sub.recv()).await?;
        if let Some(WatchItem::Event(payload)) = item {
            assert!(payload.contains("/v1/claims"), "{payload}");
            watch_notifications = watch_notifications.saturating_add(1);
        }
    }
    assert_eq!(watch_notifications, 3);
    assert!(fixture.service.store.pooled_count() >= 1);

    // Hold an active WAL writer open while taking a point-in-time read-only snapshot.
    {
        let _active_writer = fixture.service.store.open_pooled(&BTreeSet::new())?;

        // Negative check: in-place open_read_only refuses WAL-mode ledgers.
        let refused = Implementer::open_read_only(
            &fixture.service.store.database,
            fixture.service.store.enrollment.clone(),
        );
        assert!(refused.is_err(), "in-place open_read_only must refuse WAL");

        let mut snapshot = fixture.service.store.open_read_only_snapshot()?;
        let state = snapshot.fleet_state()?;
        assert_eq!(state.claims.claims.len(), 3);
    }

    // Graceful shutdown drains cleanly and closes the listener.
    server.shutdown().await?;
    assert!(TcpStream::connect(addr).await.is_err());
    Ok(())
}

#[tokio::test]
// r[verify kiln.transport.async.bounds]
// r[verify kiln.transport.async.watch_fanout]
async fn async_wal_server_enforces_transport_bounds_and_live_sse_watch_hub() -> TestResult {
    let fixture = wal_fixture()?;
    let limits = AsyncHttpLimits {
        max_header_bytes: 512,
        max_body_bytes: 256,
        header_read_timeout: Duration::from_millis(150),
        graceful_shutdown_timeout: Duration::from_secs(2),
        ..AsyncHttpLimits::default()
    };
    let watch_config = WatchHubConfig {
        max_subscribers: 2,
        broadcast_capacity: 16,
    };

    let server = serve_async_with_config(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::clone(&fixture.service),
        limits,
        BlockingPoolConfig::default(),
        watch_config,
    )
    .await?;
    let addr = server.local_addr();

    // Negative: slowloris partial header times out with 408 Request Timeout.
    {
        let mut slow = TcpStream::connect(addr).await?;
        slow.write_all(b"GET /v1/health HTTP/1.1\r\nHost: slow")
            .await?;
        slow.flush().await?;
        let response = read_to_eof(&mut slow).await?;
        assert!(
            response.starts_with("HTTP/1.1 408"),
            "expected 408, got {response:?}"
        );
    }

    // Negative: oversized headers rejected with 431 Request Header Fields Too Large.
    {
        let mut oversized = TcpStream::connect(addr).await?;
        let huge_header = format!(
            "GET /v1/health HTTP/1.1\r\nHost: localhost\r\nX-Pad: {}\r\n\r\n",
            "a".repeat(600)
        );
        oversized.write_all(huge_header.as_bytes()).await?;
        oversized.flush().await?;
        let response = read_to_eof(&mut oversized).await?;
        assert!(
            response.starts_with("HTTP/1.1 431"),
            "expected 431, got {response:?}"
        );
    }

    // Negative: oversized body rejected with 413 Payload Too Large.
    {
        let mut big_body = TcpStream::connect(addr).await?;
        let req = format!(
            "POST /v1/claims HTTP/1.1\r\nHost: localhost\r\nContent-Length: 512\r\nConnection: close\r\n\r\n{}",
            "x".repeat(512)
        );
        big_body.write_all(req.as_bytes()).await?;
        big_body.flush().await?;
        let response = read_to_eof(&mut big_body).await?;
        assert!(
            response.starts_with("HTTP/1.1 413"),
            "expected 413, got {response:?}"
        );
    }

    // Positive: live SSE /v1/watch?format=sse&stream=live backed by WatchHub.
    let mut sse_one = TcpStream::connect(addr).await?;
    sse_one
        .write_all(
            b"GET /v1/watch?since=0&format=sse&stream=live HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await?;
    sse_one.flush().await?;
    let mut sse_one_buf = String::new();
    read_until_contains(
        &mut sse_one,
        &mut sse_one_buf,
        "event: bookmark",
        Duration::from_secs(2),
    )
    .await?;
    assert!(
        sse_one_buf.starts_with("HTTP/1.1 200 OK") && sse_one_buf.contains("text/event-stream"),
        "{sse_one_buf:?}"
    );

    let mut sse_two = TcpStream::connect(addr).await?;
    sse_two
        .write_all(
            b"GET /v1/watch?since=0&format=sse&stream=live HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await?;
    sse_two.flush().await?;
    let mut sse_two_buf = String::new();
    read_until_contains(
        &mut sse_two,
        &mut sse_two_buf,
        "event: bookmark",
        Duration::from_secs(2),
    )
    .await?;
    assert_eq!(server.watch_hub().active_subscribers(), 2);

    // Negative: 3rd live SSE subscriber exceeds max_subscribers (2) -> 503.
    let (status, body) = http1_json_request(
        addr,
        "GET",
        "/v1/watch?since=0&format=sse&stream=live",
        None,
    )
    .await?;
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        body.get("code").and_then(Value::as_str),
        Some("watch_hub_saturated")
    );

    // Triggering a mutation fans out a live SSE event to active subscribers.
    let claim = json!({
        "scope": "OnixResearch/kiln crates/kiln-fleet",
        "tool": "omp",
        "session": "sse-writer",
        "purpose": "verify live WatchHub SSE fanout",
    });
    let (claim_status, _) = http1_json_request(addr, "POST", "/v1/claims", Some(&claim)).await?;
    assert_eq!(claim_status, 201);

    read_until_contains(
        &mut sse_one,
        &mut sse_one_buf,
        "/v1/claims",
        Duration::from_secs(2),
    )
    .await?;
    read_until_contains(
        &mut sse_two,
        &mut sse_two_buf,
        "/v1/claims",
        Duration::from_secs(2),
    )
    .await?;

    // Graceful shutdown closes live SSE streams and drains promptly.
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
// r[verify kiln.transport.async.sqlite_pool]
async fn async_wal_server_returns_503_when_blocking_pool_is_saturated() -> TestResult {
    let fixture = wal_fixture()?;
    let pool_config = BlockingPoolConfig {
        reader_permits: 1,
        writer_permits: 1,
        acquire_timeout: Duration::from_millis(40),
    };

    let server = serve_async_with_config(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::clone(&fixture.service),
        AsyncHttpLimits::default(),
        pool_config,
        WatchHubConfig::default(),
    )
    .await?;
    let addr = server.local_addr();

    // Saturate the single reader permit so GET /v1/health fails closed with 503.
    let held_reader = server.blocking_pool().acquire_reader().await?;
    let (status, body) = http1_json_request(addr, "GET", "/v1/health", None).await?;
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        body.get("code").and_then(Value::as_str),
        Some("blocking_pool_saturated")
    );
    drop(held_reader);

    // Once released, requests succeed again immediately.
    let (status, body) = http1_json_request(addr, "GET", "/v1/health", None).await?;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body.get("machine").and_then(Value::as_str),
        Some(COORDINATOR)
    );

    server.shutdown().await?;
    Ok(())
}

#[test]
fn spawn_async_runtime_binds_serves_and_shuts_down_cleanly() -> TestResult {
    let fixture = wal_fixture()?;
    let runtime = spawn_async_runtime(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::clone(&fixture.service),
        AsyncHttpLimits::default(),
    )?;
    let url = format!("http://{}", runtime.local_addr());
    let client = kiln_fleet::client::ApiClient::new(&url)?;
    let (status, body) = client.request("GET", "/v1/health", None)?;
    assert_eq!(status, 200);
    assert_eq!(
        body.get("machine").and_then(Value::as_str),
        Some(COORDINATOR)
    );
    runtime.shutdown()?;
    Ok(())
}

#[tokio::test]
async fn async_server_serves_etag_304_and_live_brokered_pane_sse_stream() -> TestResult {
    use std::os::unix::fs::PermissionsExt;

    let fixture = wal_fixture()?;
    let root = fixture._directory.path();
    let fake_hc = root.join("fake-stream-hc");
    std::fs::write(
        &fake_hc,
        "#!/bin/sh\nif [ \"$1\" = \"attach\" ]; then\n  printf 'live-pty-bytes'\n  sleep 10\n  exit 0\nfi\nexit 0\n",
    )?;
    let mut perms = std::fs::metadata(&fake_hc)?.permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_hc, perms)?;

    let path_env = std::env::var("PATH").unwrap_or_else(|_| "/bin:/usr/bin".to_owned());
    let inventory = json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake_hc,
        "backend": "hc",
        "session": "fixture",
        "environment": { "home": root, "path": path_env },
        "machines": [
            { "label": COORDINATOR, "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);

    let server = serve_async(
        SocketAddr::from(([127, 0, 0, 1], 0)),
        Arc::clone(&fixture.service),
        AsyncHttpLimits::default(),
    )
    .await?;
    let addr = server.local_addr();

    // 1. ETag + If-None-Match -> 304 Not Modified over async hyper HTTP/1.1.
    let mut conn1 = TcpStream::connect(addr).await?;
    conn1
        .write_all(b"GET /v1/snapshot HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    conn1.flush().await?;
    let mut raw1 = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut conn1, &mut raw1).await?;
    let text1 = String::from_utf8_lossy(&raw1);
    assert!(text1.starts_with("HTTP/1.1 200 OK"), "{text1}");
    let etag = text1
        .lines()
        .find_map(|line| {
            let (name, val) = line.split_once(':')?;
            name.eq_ignore_ascii_case("etag")
                .then(|| val.trim().to_owned())
        })
        .ok_or_else(|| format!("missing ETag header in async snapshot response: {text1}"))?;

    let mut conn2 = TcpStream::connect(addr).await?;
    let cond_req = format!(
        "GET /v1/snapshot HTTP/1.1\r\nHost: localhost\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n"
    );
    conn2.write_all(cond_req.as_bytes()).await?;
    conn2.flush().await?;
    let mut raw2 = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut conn2, &mut raw2).await?;
    let text2 = String::from_utf8_lossy(&raw2);
    assert!(text2.starts_with("HTTP/1.1 304 Not Modified"), "{text2}");
    assert!(
        text2.ends_with("\r\n\r\n"),
        "304 body must be empty: {text2}"
    );

    // 2. Live brokered SSE PTY stream fans out base64 chunks to concurrent subscribers.
    let mut sse = TcpStream::connect(addr).await?;
    let stream_req = format!(
        "GET /v1/machines/{COORDINATOR}/windows/t2p/stream?history=100&observe=true HTTP/1.1\r\nHost: localhost\r\n\r\n"
    );
    sse.write_all(stream_req.as_bytes()).await?;
    sse.flush().await?;
    let mut sse_buf = String::new();
    let expected_b64 = kiln_fleet::pane_hub::encode_base64(b"live-pty-bytes");
    read_until_contains(
        &mut sse,
        &mut sse_buf,
        &expected_b64,
        Duration::from_secs(3),
    )
    .await?;
    assert!(sse_buf.contains("event: chunk"), "{sse_buf}");
    assert_eq!(
        fixture.service.pane_stream_broker().active_stream_count(),
        1
    );

    drop(sse);
    server.shutdown().await?;
    Ok(())
}
