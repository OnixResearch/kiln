use std::os::unix::fs::PermissionsExt as _;

use tokio::io::AsyncReadExt as _;
use tokio::io::AsyncWriteExt as _;

async fn assert_transport_bounds(addr: std::net::SocketAddr) -> crate::fixture::TestResult {
    // Negative: slowloris partial header times out with 408 Request Timeout.
    let mut slow = tokio::net::TcpStream::connect(addr).await?;
    slow.write_all(b"GET /v1/health HTTP/1.1\r\nHost: slow")
        .await?;
    slow.flush().await?;
    let slow_resp = crate::wire::read_to_eof(&mut slow).await?;
    assert!(
        slow_resp.starts_with("HTTP/1.1 408"),
        "expected 408, got {slow_resp:?}"
    );

    // Negative: oversized headers rejected with 431 Request Header Fields Too Large.
    let mut oversized = tokio::net::TcpStream::connect(addr).await?;
    let huge_header = format!(
        "GET /v1/health HTTP/1.1\r\nHost: localhost\r\nX-Pad: {}\r\n\r\n",
        "a".repeat(600)
    );
    oversized.write_all(huge_header.as_bytes()).await?;
    oversized.flush().await?;
    let header_resp = crate::wire::read_to_eof(&mut oversized).await?;
    assert!(
        header_resp.starts_with("HTTP/1.1 431"),
        "expected 431, got {header_resp:?}"
    );

    // Negative: oversized body rejected with 413 Payload Too Large.
    let mut big_body = tokio::net::TcpStream::connect(addr).await?;
    let req = format!(
        "POST /v1/claims HTTP/1.1\r\nHost: localhost\r\nContent-Length: 512\r\nConnection: close\r\n\r\n{}",
        "x".repeat(512)
    );
    big_body.write_all(req.as_bytes()).await?;
    big_body.flush().await?;
    let body_resp = crate::wire::read_to_eof(&mut big_body).await?;
    assert!(
        body_resp.starts_with("HTTP/1.1 413"),
        "expected 413, got {body_resp:?}"
    );
    Ok(())
}

async fn assert_live_sse_watch(
    addr: std::net::SocketAddr,
    server: &kiln_fleet::server::AsyncFleetServer,
) -> crate::fixture::TestResult {
    let sse_req =
        b"GET /v1/watch?since=0&format=sse&stream=live HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let mut sse_one = crate::wire::BufferedStream::connect_and_send(addr, sse_req).await?;
    sse_one
        .read_until_contains("event: bookmark", std::time::Duration::from_secs(2))
        .await?;
    assert!(
        sse_one.text().starts_with("HTTP/1.1 200 OK"),
        "{:?}",
        sse_one.text()
    );
    assert!(
        sse_one.text().contains("text/event-stream"),
        "{:?}",
        sse_one.text()
    );

    let mut sse_two = crate::wire::BufferedStream::connect_and_send(addr, sse_req).await?;
    sse_two
        .read_until_contains("event: bookmark", std::time::Duration::from_secs(2))
        .await?;
    assert_eq!(server.watch_hub().active_subscribers(), 2);

    // Negative: 3rd live SSE subscriber exceeds max_subscribers (2) -> 503.
    let (status, body) = crate::wire::http1_json_request(
        addr,
        "GET",
        "/v1/watch?since=0&format=sse&stream=live",
        None,
    )
    .await?;
    assert_eq!(status, 503, "{body}");
    assert_eq!(
        body.get("code").and_then(serde_json::Value::as_str),
        Some("watch_hub_saturated")
    );

    // Triggering a mutation fans out a live SSE event to active subscribers.
    let claim = serde_json::json!({
        "scope": "OnixResearch/kiln crates/kiln-fleet",
        "tool": "omp",
        "session": "sse-writer",
        "purpose": "verify live WatchHub SSE fanout",
    });
    let (claim_status, _) =
        crate::wire::http1_json_request(addr, "POST", "/v1/claims", Some(&claim)).await?;
    assert_eq!(claim_status, 201);

    sse_one
        .read_until_contains("sse-writer", std::time::Duration::from_secs(2))
        .await?;
    assert!(
        sse_one.text().contains("\"resource\":\"claim\""),
        "{}",
        sse_one.text()
    );
    assert!(
        sse_one.text().contains("\"kind\":\"added\""),
        "{}",
        sse_one.text()
    );
    sse_two
        .read_until_contains("sse-writer", std::time::Duration::from_secs(2))
        .await?;
    assert!(
        sse_two.text().contains("\"resource\":\"claim\""),
        "{}",
        sse_two.text()
    );
    assert!(
        sse_two.text().contains("\"kind\":\"added\""),
        "{}",
        sse_two.text()
    );
    Ok(())
}

#[test]
// r[verify kiln.transport.async.bounds]
// r[verify kiln.transport.async.watch_fanout]
fn async_wal_server_enforces_transport_bounds_and_live_sse_watch_hub() -> crate::fixture::TestResult
{
    crate::fixture::run_async(async {
        let fixture = crate::fixture::wal_fixture()?;
        let base_limits = crate::fixture::default_http_limits();
        let limits = kiln_http_shell::async_server::AsyncHttpLimits {
            max_header_bytes: 512,
            max_headers: base_limits.max_headers,
            max_body_bytes: 256,
            max_connections: base_limits.max_connections,
            header_read_timeout: std::time::Duration::from_millis(150),
            idle_timeout: base_limits.idle_timeout,
            request_timeout: base_limits.request_timeout,
            graceful_shutdown_timeout: std::time::Duration::from_secs(2),
        };
        let watch_config = kiln_http_shell::watch_hub::WatchHubConfig {
            max_subscribers: 2,
            broadcast_capacity: 16,
        };

        let server = kiln_fleet::server::serve_async_with_config(
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            std::sync::Arc::clone(&fixture.service),
            limits,
            crate::fixture::default_pool_config(),
            watch_config,
        )
        .await?;
        let addr = server.local_addr();

        assert_transport_bounds(addr).await?;
        assert_live_sse_watch(addr, &server).await?;

        server.shutdown().await?;
        Ok(())
    })
}

fn install_fake_herdr(fixture: &crate::fixture::WalFixture) -> crate::fixture::TestResult {
    let root = fixture.directory.path();
    let fake_hc = root.join("fake-stream-hc");
    std::fs::write(
        &fake_hc,
        "#!/bin/sh\nif [ \"$1\" = \"attach\" ]; then\n  printf 'live-pty-bytes'\n  sleep 10\n  exit 0\nfi\nexit 0\n",
    )?;
    let mut perms = std::fs::metadata(&fake_hc)?.permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&fake_hc, perms)?;

    let path_env =
        kiln_fleet::runtime::env_var("PATH").unwrap_or_else(|| "/bin:/usr/bin".to_owned());
    let inventory = serde_json::json!({
        "schema": "kiln.fleet-inventory.v1",
        "executable": fake_hc,
        "backend": "hc",
        "session": "fixture",
        "environment": { "home": root, "path": path_env },
        "machines": [
            { "label": crate::fixture::COORDINATOR, "worktree_root": root },
        ],
    });
    fixture
        .service
        .set_herdr(kiln_adapter_herdr::HerdrClient::new(
            kiln_adapter_herdr::HerdrInventory::from_json(&inventory.to_string())?,
        )?);
    Ok(())
}

async fn assert_etag_304(addr: std::net::SocketAddr) -> crate::fixture::TestResult {
    let mut conn1 = tokio::net::TcpStream::connect(addr).await?;
    conn1
        .write_all(b"GET /v1/snapshot HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    conn1.flush().await?;
    let mut raw1 = Vec::new();
    conn1.read_to_end(&mut raw1).await?;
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

    let mut conn2 = tokio::net::TcpStream::connect(addr).await?;
    let cond_req = format!(
        "GET /v1/snapshot HTTP/1.1\r\nHost: localhost\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n"
    );
    conn2.write_all(cond_req.as_bytes()).await?;
    conn2.flush().await?;
    let mut raw2 = Vec::new();
    conn2.read_to_end(&mut raw2).await?;
    let text2 = String::from_utf8_lossy(&raw2);
    assert!(text2.starts_with("HTTP/1.1 304 Not Modified"), "{text2}");
    assert!(
        text2.ends_with("\r\n\r\n"),
        "304 body must be empty: {text2}"
    );
    Ok(())
}

async fn assert_live_pane_sse(
    addr: std::net::SocketAddr,
    fixture: &crate::fixture::WalFixture,
) -> crate::fixture::TestResult {
    let stream_req = format!(
        "GET /v1/machines/{}/windows/t2p/stream?history=100&observe=true HTTP/1.1\r\nHost: localhost\r\n\r\n",
        crate::fixture::COORDINATOR
    );
    let mut sse =
        crate::wire::BufferedStream::connect_and_send(addr, stream_req.as_bytes()).await?;
    let expected_b64 = kiln_fleet::pane_hub::encode_base64(b"live-pty-bytes");
    sse.read_until_contains(&expected_b64, std::time::Duration::from_secs(3))
        .await?;
    assert!(sse.text().contains("event: chunk"), "{}", sse.text());
    assert_eq!(
        fixture.service.pane_stream_broker().active_stream_count(),
        1
    );
    drop(sse);
    Ok(())
}

#[test]
fn async_server_serves_etag_304_and_live_brokered_pane_sse_stream() -> crate::fixture::TestResult {
    crate::fixture::run_async(async {
        let fixture = crate::fixture::wal_fixture()?;
        install_fake_herdr(&fixture)?;

        let server = kiln_fleet::server::serve_async(
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            std::sync::Arc::clone(&fixture.service),
            crate::fixture::default_http_limits(),
        )
        .await?;
        let addr = server.local_addr();

        assert_etag_304(addr).await?;
        assert_live_pane_sse(addr, &fixture).await?;

        server.shutdown().await?;
        Ok(())
    })
}
