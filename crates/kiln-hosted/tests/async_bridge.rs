//! Positive and negative integration tests for the async HTTP/1.1 + HTTP/2
//! hosted bridge (`kiln-hosted` over `kiln-http-shell`) and `BlockingPool`
//! service dispatch while preserving the `iroh` QUIC transport unchanged.

#![forbid(unsafe_code)]

use std::error::Error;
use std::fs;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::{Endpoint, EndpointAddr};
use kiln_hosted::bridge::{
    Profile as BridgeProfile, default_async_limits, serve_bridge_async,
    serve_bridge_async_with_pool, serve_service_async,
};
use kiln_hosted::service::{Profile as ServiceProfile, Service};
use kiln_hosted::transport::{self, NetworkProfile};
use kiln_hosted::{Request, SCHEMA};
use kiln_http_shell::async_server::AsyncHttpLimits;
use kiln_http_shell::blocking_pool::BlockingPoolConfig;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, oneshot};

const ORG: &str = "async-bridge-org";

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

struct Fixture {
    _directory: tempfile::TempDir,
    service_profile: ServiceProfile,
    owner: String,
    owner_network: NetworkProfile,
}

fn create_identity(
    directory: &Path,
    name: &str,
) -> Result<(String, NetworkProfile), Box<dyn Error + Send + Sync>> {
    let key_file = directory.join(format!("{name}.key"));
    let peer = transport::keygen(&key_file)?;
    let bind_address: SocketAddr = "127.0.0.1:0".parse()?;
    Ok((
        peer,
        NetworkProfile {
            key_file,
            bind_address,
            relay_urls: Vec::new(),
            allow_mdns: false,
            allowed_peers: None,
        },
    ))
}

impl Fixture {
    fn new() -> Result<Self, Box<dyn Error + Send + Sync>> {
        let directory = tempfile::tempdir()?;
        fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))?;
        let (owner, owner_network) = create_identity(directory.path(), "owner")?;
        let (_, server_network) = create_identity(directory.path(), "server")?;
        let service_profile = ServiceProfile {
            schema: SCHEMA.into(),
            service_id: "async-bridge-service".into(),
            state_directory: directory.path().join("state"),
            network: server_network,
            bootstrap_peer: owner.clone(),
            bootstrap_organization: ORG.into(),
            operator_peers: vec![owner.clone()],
            source_profiles: Vec::new(),
            operations: None,
            secrets: None,
            execution: None,
            lattice_execution: Vec::new(),
            fleet: None,
        };
        Ok(Self {
            _directory: directory,
            service_profile,
            owner,
            owner_network,
        })
    }

    fn bridge_profile(&self, remote: EndpointAddr, listen_address: SocketAddr) -> BridgeProfile {
        BridgeProfile {
            schema: SCHEMA.into(),
            network: self.owner_network.clone(),
            remote,
            organization: ORG.into(),
            listen_address,
            webhook: None,
        }
    }
}

fn loopback_ephemeral() -> Result<SocketAddr, Box<dyn Error + Send + Sync>> {
    Ok("127.0.0.1:0".parse()?)
}

fn local_address(endpoint: &Endpoint) -> Result<EndpointAddr, Box<dyn Error + Send + Sync>> {
    let sockets = endpoint.bound_sockets();
    let v4 = sockets
        .iter()
        .copied()
        .find(SocketAddr::is_ipv4)
        .ok_or("expected IPv4 loopback socket on iroh endpoint")?;
    Ok(EndpointAddr::new(endpoint.id()).with_ip_addr(v4))
}

async fn read_raw_response(stream: &mut TcpStream) -> Result<String, Box<dyn Error + Send + Sync>> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4_096];
    loop {
        match tokio::time::timeout(Duration::from_secs(3), stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(read)) => {
                if let Some(slice) = chunk.get(..read) {
                    buf.extend_from_slice(slice);
                }
            }
            Ok(Err(err)) => {
                if buf.is_empty() {
                    return Err(err.into());
                }
                break;
            }
            Err(_) => break,
        }
    }
    Ok(String::from_utf8(buf)?)
}

fn parse_http_response(raw: &str) -> Result<(u16, String), Box<dyn Error + Send + Sync>> {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("malformed HTTP response: {raw}"))?;
    let status_line = head
        .lines()
        .next()
        .ok_or_else(|| format!("missing status line: {raw}"))?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| format!("missing status code in: {status_line}"))?
        .parse::<u16>()?;
    Ok((status, body.to_owned()))
}

async fn read_one_http1_response(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
) -> Result<(u16, String), Box<dyn Error + Send + Sync>> {
    let mut chunk = [0_u8; 4_096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos;
        }
        let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut chunk)).await??;
        if read == 0 {
            return Err("connection closed before HTTP response headers completed".into());
        }
        if let Some(slice) = chunk.get(..read) {
            buf.extend_from_slice(slice);
        }
    };

    let head = std::str::from_utf8(buf.get(..header_end).ok_or("invalid header slice")?)?;
    let status_line = head.lines().next().ok_or("missing status line")?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or("missing status code")?
        .parse::<u16>()?;
    let content_length = head
        .lines()
        .skip(1)
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);

    let total_needed = header_end
        .checked_add(4)
        .and_then(|v| v.checked_add(content_length))
        .ok_or("response length overflow")?;
    while buf.len() < total_needed {
        let read = tokio::time::timeout(Duration::from_secs(3), stream.read(&mut chunk)).await??;
        if read == 0 {
            return Err("connection closed before HTTP response body completed".into());
        }
        if let Some(slice) = chunk.get(..read) {
            buf.extend_from_slice(slice);
        }
    }

    let body_start = header_end.saturating_add(4);
    let body = String::from_utf8(
        buf.get(body_start..total_needed)
            .ok_or("invalid body slice")?
            .to_vec(),
    )?;
    let trailing = buf.split_off(total_needed);
    *buf = trailing;
    Ok((status, body))
}

async fn send_http1_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: &[u8],
) -> Result<(u16, String), Box<dyn Error + Send + Sync>> {
    let mut stream = TcpStream::connect(addr).await?;
    let headers = if body.is_empty() {
        format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
    } else {
        format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
    };
    stream.write_all(headers.as_bytes()).await?;
    if !body.is_empty() {
        let _ = stream.write_all(body).await;
    }
    let _ = stream.flush().await;
    let raw = read_raw_response(&mut stream).await?;
    parse_http_response(&raw)
}

#[tokio::test]
async fn http1_requests_and_iroh_rpc_roundtrip() -> TestResult {
    let fixture = Fixture::new()?;
    let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));
    let server_endpoint = transport::bind(&fixture.service_profile.network).await?;
    let remote = local_address(&server_endpoint)?;
    let client_endpoint = transport::bind(&fixture.owner_network).await?;

    let (shutdown_server, receive_shutdown) = oneshot::channel();
    let serving = tokio::spawn(transport::serve(server_endpoint, service, async {
        let _ = receive_shutdown.await;
    }));

    // Non-loopback bind address must fail closed before binding.
    let non_loopback: SocketAddr = "0.0.0.0:0".parse()?;
    let rejected_non_loopback = serve_bridge_async(
        fixture.bridge_profile(remote.clone(), non_loopback),
        client_endpoint.clone(),
        default_async_limits(),
    )
    .await;
    assert!(
        rejected_non_loopback.is_err(),
        "non-loopback bridge listener must be rejected"
    );

    let bridge = serve_bridge_async(
        fixture.bridge_profile(remote.clone(), loopback_ephemeral()?),
        client_endpoint,
        default_async_limits(),
    )
    .await?;
    let addr = bridge.local_addr();

    // Positive: GET / (HTML), /app.js, /app.css, and /session over HTTP/1.1.
    let (html_status, html_body) = send_http1_request(addr, "GET", "/", b"").await?;
    assert_eq!(html_status, 200);
    assert!(!html_body.is_empty());

    let (js_status, js_body) = send_http1_request(addr, "GET", "/app.js", b"").await?;
    assert_eq!(js_status, 200);
    assert!(!js_body.is_empty());

    let (css_status, css_body) = send_http1_request(addr, "GET", "/app.css", b"").await?;
    assert_eq!(css_status, 200);
    assert!(!css_body.is_empty());

    // Positive: HTTP/1.1 keep-alive serves two requests on one TCP socket.
    let mut keepalive_stream = TcpStream::connect(addr).await?;
    let mut keepalive_buf = Vec::new();
    let first_req =
        format!("GET /session HTTP/1.1\r\nHost: {addr}\r\nConnection: keep-alive\r\n\r\n");
    keepalive_stream.write_all(first_req.as_bytes()).await?;
    keepalive_stream.flush().await?;
    let (session_status, session_body) =
        read_one_http1_response(&mut keepalive_stream, &mut keepalive_buf).await?;
    assert_eq!(session_status, 200);
    let session_json: Value = serde_json::from_str(&session_body)?;
    assert_eq!(
        session_json.get("organization").and_then(Value::as_str),
        Some(ORG)
    );
    assert_eq!(
        session_json.get("transport").and_then(Value::as_str),
        Some("iroh")
    );
    assert_eq!(
        session_json.get("peer").and_then(Value::as_str),
        Some(fixture.owner.as_str())
    );

    let second_req = format!("GET /missing HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    keepalive_stream.write_all(second_req.as_bytes()).await?;
    keepalive_stream.flush().await?;
    let (missing_status, _) =
        read_one_http1_response(&mut keepalive_stream, &mut keepalive_buf).await?;
    assert_eq!(missing_status, 404);
    drop(keepalive_stream);

    // Positive: POST /rpc traverses async HTTP -> iroh QUIC -> Service::handle.
    let info_req = Request {
        schema: SCHEMA.into(),
        organization: ORG.into(),
        request_id: "bridge-async-system-info".into(),
        action: "system.info".into(),
        input: json!({}),
    };
    let info_bytes = serde_json::to_vec(&info_req)?;
    let (rpc_status, rpc_body) = send_http1_request(addr, "POST", "/rpc", &info_bytes).await?;
    assert_eq!(rpc_status, 200, "unexpected RPC failure: {rpc_body}");
    let rpc_json: Value = serde_json::from_str(&rpc_body)?;
    assert!(rpc_json.get("error").is_none_or(Value::is_null));
    assert_eq!(
        rpc_json.pointer("/result/role").and_then(Value::as_str),
        Some("owner")
    );
    assert_eq!(
        rpc_json
            .pointer("/result/connection")
            .and_then(Value::as_str),
        Some("iroh")
    );

    // Negative: organization mismatch rejected with 403.
    let wrong_org = Request {
        schema: SCHEMA.into(),
        organization: "other-org".into(),
        request_id: "bridge-async-wrong-org".into(),
        action: "system.info".into(),
        input: json!({}),
    };
    let wrong_org_bytes = serde_json::to_vec(&wrong_org)?;
    let (org_status, _) = send_http1_request(addr, "POST", "/rpc", &wrong_org_bytes).await?;
    assert_eq!(org_status, 403);

    // Negative: malformed RPC JSON rejected with 400.
    let (bad_json_status, _) = send_http1_request(addr, "POST", "/rpc", b"{not-json").await?;
    assert_eq!(bad_json_status, 400);

    // Negative: GET with body rejected with 400.
    let (get_body_status, _) = send_http1_request(addr, "GET", "/session", b"unexpected").await?;
    assert_eq!(get_body_status, 400);

    bridge.shutdown().await?;
    let _ = shutdown_server.send(());
    serving.await??;
    Ok(())
}

#[tokio::test]
async fn oversized_body_returns_413_and_oversized_headers_return_431() -> TestResult {
    let fixture = Fixture::new()?;
    let client_endpoint = transport::bind(&fixture.owner_network).await?;
    let dummy_remote = local_address(&client_endpoint)?;

    let limits = AsyncHttpLimits {
        max_header_bytes: 256,
        max_body_bytes: 64,
        ..default_async_limits()
    };
    let bridge = serve_bridge_async(
        fixture.bridge_profile(dummy_remote, loopback_ephemeral()?),
        client_endpoint,
        limits,
    )
    .await?;
    let addr = bridge.local_addr();

    // Negative: oversized body refused with 413 Payload Too Large.
    let oversized_payload = vec![b'x'; 256];
    let (body_status, body_text) =
        send_http1_request(addr, "POST", "/rpc", &oversized_payload).await?;
    assert_eq!(body_status, 413, "expected 413, got: {body_text}");
    let body_json: Value = serde_json::from_str(&body_text)?;
    assert_eq!(
        body_json.get("code").and_then(Value::as_str),
        Some("http_payload_too_large")
    );

    // Negative: oversized header block refused with 431 Request Header Fields Too Large.
    let mut hdr_stream = TcpStream::connect(addr).await?;
    let huge_header = "A".repeat(512);
    let hdr_req =
        format!("GET /session HTTP/1.1\r\nHost: {addr}\r\nX-Oversized: {huge_header}\r\n\r\n");
    hdr_stream.write_all(hdr_req.as_bytes()).await?;
    let _ = hdr_stream.flush().await;
    let hdr_raw = read_raw_response(&mut hdr_stream).await?;
    assert!(
        hdr_raw.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"),
        "expected 431 for oversized headers, got: {hdr_raw}"
    );
    assert!(
        hdr_raw.contains("http_headers_too_large"),
        "expected http_headers_too_large code, got: {hdr_raw}"
    );

    bridge.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn slowloris_header_timeout_returns_408_without_blocking_healthy_clients() -> TestResult {
    let fixture = Fixture::new()?;
    let client_endpoint = transport::bind(&fixture.owner_network).await?;
    let dummy_remote = local_address(&client_endpoint)?;

    let limits = AsyncHttpLimits {
        header_read_timeout: Duration::from_millis(120),
        ..default_async_limits()
    };
    let bridge = serve_bridge_async(
        fixture.bridge_profile(dummy_remote, loopback_ephemeral()?),
        client_endpoint,
        limits,
    )
    .await?;
    let addr = bridge.local_addr();

    // Slowloris peer 1: partial header without terminator.
    let mut slow_partial = TcpStream::connect(addr).await?;
    slow_partial
        .write_all(b"GET /session HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Slow: stalled")
        .await?;

    // Slowloris peer 2: connects and sends zero bytes.
    let mut slow_silent = TcpStream::connect(addr).await?;

    // Healthy client succeeds immediately while slowloris sockets are stalled.
    let (ok_status, _) = send_http1_request(addr, "GET", "/session", b"").await?;
    assert_eq!(ok_status, 200);

    // Both stalled connections fail closed with HTTP 408 Request Timeout.
    let partial_raw = read_raw_response(&mut slow_partial).await?;
    assert!(
        partial_raw.starts_with("HTTP/1.1 408 Request Timeout\r\n"),
        "expected 408 for partial slowloris, got: {partial_raw}"
    );
    assert!(
        partial_raw.contains("http_request_timeout"),
        "expected http_request_timeout code, got: {partial_raw}"
    );

    let silent_raw = read_raw_response(&mut slow_silent).await?;
    assert!(
        silent_raw.starts_with("HTTP/1.1 408 Request Timeout\r\n"),
        "expected 408 for silent slowloris, got: {silent_raw}"
    );

    bridge.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn connection_limit_rejects_excess_with_503() -> TestResult {
    let fixture = Fixture::new()?;
    let client_endpoint = transport::bind(&fixture.owner_network).await?;
    let dummy_remote = local_address(&client_endpoint)?;

    let limits = AsyncHttpLimits {
        max_connections: 2,
        header_read_timeout: Duration::from_secs(5),
        ..default_async_limits()
    };
    let bridge = serve_bridge_async(
        fixture.bridge_profile(dummy_remote, loopback_ephemeral()?),
        client_endpoint,
        limits,
    )
    .await?;
    let addr = bridge.local_addr();

    let held1 = TcpStream::connect(addr).await?;
    let held2 = TcpStream::connect(addr).await?;
    for _ in 0..40 {
        if bridge.active_connections() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(bridge.active_connections(), 2);

    // Excess connection fails closed with 503 Service Unavailable.
    let mut excess = TcpStream::connect(addr).await?;
    let excess_raw = read_raw_response(&mut excess).await?;
    assert!(
        excess_raw.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "expected 503 when connection cap saturated, got: {excess_raw}"
    );
    assert!(
        excess_raw.contains("http_busy"),
        "expected http_busy code, got: {excess_raw}"
    );

    // Releasing held sockets restores service immediately.
    drop(held1);
    drop(held2);
    for _ in 0..40 {
        if bridge.active_connections() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (ok_status, _) = send_http1_request(addr, "GET", "/session", b"").await?;
    assert_eq!(ok_status, 200);

    bridge.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn graceful_shutdown_drains_inflight_rpc_and_closes_listener() -> TestResult {
    let fixture = Fixture::new()?;
    let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));
    let server_endpoint = transport::bind(&fixture.service_profile.network).await?;
    let remote = local_address(&server_endpoint)?;
    let client_endpoint = transport::bind(&fixture.owner_network).await?;

    let (shutdown_server, receive_shutdown) = oneshot::channel();
    let serving = tokio::spawn(transport::serve(server_endpoint, service, async {
        let _ = receive_shutdown.await;
    }));

    let limits = AsyncHttpLimits {
        graceful_shutdown_timeout: Duration::from_secs(5),
        ..default_async_limits()
    };
    let pool_config = BlockingPoolConfig {
        reader_permits: 1,
        writer_permits: 1,
        acquire_timeout: Duration::from_secs(5),
    };
    let bridge = serve_bridge_async_with_pool(
        fixture.bridge_profile(remote, loopback_ephemeral()?),
        client_endpoint,
        limits,
        pool_config,
    )
    .await?;
    let addr = bridge.local_addr();

    // Hold the sole BlockingPool reader slot so POST /rpc pauses deterministically
    // inside the request handler while we trigger graceful shutdown.
    let held_permit = bridge.blocking_pool().acquire_reader().await?;

    let info_req = Request {
        schema: SCHEMA.into(),
        organization: ORG.into(),
        request_id: "bridge-async-drain-info".into(),
        action: "system.info".into(),
        input: json!({}),
    };
    let info_bytes = serde_json::to_vec(&info_req)?;
    let request_sent = Arc::new(Notify::new());
    let request_sent_client = Arc::clone(&request_sent);

    let client_task = tokio::spawn(async move {
        let mut stream = TcpStream::connect(addr).await?;
        let wire = format!(
            "POST /rpc HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            info_bytes.len()
        );
        stream.write_all(wire.as_bytes()).await?;
        stream.write_all(&info_bytes).await?;
        stream.flush().await?;
        request_sent_client.notify_one();
        let raw = read_raw_response(&mut stream).await?;
        parse_http_response(&raw)
    });

    request_sent.notified().await;
    for _ in 0..40 {
        if bridge.active_connections() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(bridge.active_connections(), 1);
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Trigger graceful shutdown while the RPC handler is actively in flight.
    let shutdown_task = tokio::spawn(async move { bridge.shutdown().await });
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !shutdown_task.is_finished(),
        "graceful shutdown must wait for the in-flight RPC to finish"
    );

    // Release the held permit; both the RPC response and shutdown must succeed cleanly.
    drop(held_permit);
    let (status, body) = client_task.await??;
    assert_eq!(status, 200, "in-flight RPC failed during drain: {body}");
    let parsed: Value = serde_json::from_str(&body)?;
    assert_eq!(
        parsed.pointer("/result/role").and_then(Value::as_str),
        Some("owner")
    );
    shutdown_task.await??;

    // Listener must no longer accept new connections after shutdown completes.
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "listener should be closed after graceful shutdown"
    );

    let _ = shutdown_server.send(());
    serving.await??;
    Ok(())
}

#[tokio::test]
async fn service_async_blocking_pool_dispatch_and_saturation_503() -> TestResult {
    let fixture = Fixture::new()?;
    let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));
    let pool_config = BlockingPoolConfig {
        reader_permits: 2,
        writer_permits: 1,
        acquire_timeout: Duration::from_millis(80),
    };
    let bridge = serve_service_async(
        loopback_ephemeral()?,
        ORG.into(),
        fixture.owner.clone(),
        service,
        default_async_limits(),
        pool_config,
    )
    .await?;
    let addr = bridge.local_addr();

    // Positive: GET /session reports local-service transport.
    let (session_status, session_body) = send_http1_request(addr, "GET", "/session", b"").await?;
    assert_eq!(session_status, 200);
    let session_json: Value = serde_json::from_str(&session_body)?;
    assert_eq!(
        session_json.get("transport").and_then(Value::as_str),
        Some("local-service")
    );

    // Positive: POST /rpc dispatches through Service::handle_async via BlockingPool.
    let ok_req = Request {
        schema: SCHEMA.into(),
        organization: ORG.into(),
        request_id: "local-service-info-ok".into(),
        action: "system.info".into(),
        input: json!({}),
    };
    let (ok_status, ok_body) =
        send_http1_request(addr, "POST", "/rpc", &serde_json::to_vec(&ok_req)?).await?;
    assert_eq!(ok_status, 200, "unexpected local service error: {ok_body}");
    let ok_json: Value = serde_json::from_str(&ok_body)?;
    assert_eq!(
        ok_json.pointer("/result/role").and_then(Value::as_str),
        Some("owner")
    );

    // Negative: saturating the serialized writer slot returns 503 blocking_pool_saturated.
    let held_writer = bridge.blocking_pool().acquire_writer().await?;
    let saturated_req = Request {
        schema: SCHEMA.into(),
        organization: ORG.into(),
        request_id: "local-service-info-saturated".into(),
        action: "system.info".into(),
        input: json!({}),
    };
    let (sat_status, sat_body) =
        send_http1_request(addr, "POST", "/rpc", &serde_json::to_vec(&saturated_req)?).await?;
    assert_eq!(
        sat_status, 503,
        "expected 503 on saturated writer pool: {sat_body}"
    );
    let sat_json: Value = serde_json::from_str(&sat_body)?;
    assert_eq!(
        sat_json.get("code").and_then(Value::as_str),
        Some("blocking_pool_saturated")
    );

    // Releasing the writer permit restores POST /rpc immediately.
    drop(held_writer);
    let recovered_req = Request {
        schema: SCHEMA.into(),
        organization: ORG.into(),
        request_id: "local-service-info-recovered".into(),
        action: "system.info".into(),
        input: json!({}),
    };
    let (rec_status, _) =
        send_http1_request(addr, "POST", "/rpc", &serde_json::to_vec(&recovered_req)?).await?;
    assert_eq!(rec_status, 200);

    bridge.shutdown().await?;
    Ok(())
}
