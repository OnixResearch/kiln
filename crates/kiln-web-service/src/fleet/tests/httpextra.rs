use std::io::BufRead as _;
use std::io::Write as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn make_claim(scope: kiln_fleet_core::FleetScope) -> Result<kiln_fleet_core::FleetClaim, String> {
    let identity = kiln_types::ContentId::from_blake3_hex("f".repeat(64))
        .map_err(|e| format!("{e:?}"))?;
    Ok(kiln_fleet_core::FleetClaim {
        identity,
        scope,
        holder: kiln_fleet_core::FleetAgent {
            tool: "codex".into(),
            host: "aspen3".into(),
            session: "s-claim".into(),
        },
        purpose: "test".into(),
        fence: 1,
        initial_fence: None,
        granted_ms: 1_000,
        expires_ms: 600_000,
        state: kiln_fleet_core::ClaimState::Open,
        attempt: None,
        claim_mirror: kiln_fleet_core::MirrorStatus::Posted { message_id: None },
        release_mirror: kiln_fleet_core::MirrorStatus::Pending,
        extra_scopes: Vec::new(),
        touched: Vec::new(),
        pinned: Vec::new(),
        carved_units: Vec::new(),
        renew_count: 0,
        whole_reason: None,
        holder_pid: None,
        rex_block_id: None,
        last_heartbeat_ms: None,
        orphaned_since_ms: None,
    })
}

fn serve_once(
    body: String,
) -> std::io::Result<(
    std::net::SocketAddr,
    std::thread::JoinHandle<std::io::Result<()>>,
)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<()> {
        let (stream, _) = listener.accept()?;
        let mut reader = std::io::BufReader::new(stream.try_clone()?);
        loop {
            let mut line = String::new();
            reader.read_line(&mut line)?;
            if line == "\r\n" || line.is_empty() {
                break;
            }
        }
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.try_clone()?.write_all(response.as_bytes())?;
        Ok(())
    });
    Ok((address, server))
}

#[test]
fn live_claims_rejects_uncanonical_and_malformed_claim_scopes() -> TestResult {
    let cases = [
        (
            make_claim(kiln_fleet_core::FleetScope {
                target: kiln_fleet_core::FleetTarget::Repository("OnixResearch/Kiln".into()),
                path: kiln_fleet_core::ScopePath::Whole,
            })?,
            false,
        ),
        (
            make_claim(kiln_fleet_core::FleetScope {
                target: kiln_fleet_core::FleetTarget::Repository("onixresearch/kiln".into()),
                path: kiln_fleet_core::ScopePath::Path("./crates/".into()),
            })?,
            false,
        ),
        (
            make_claim(kiln_fleet_core::FleetScope {
                target: kiln_fleet_core::FleetTarget::Repository("onixresearch/kiln".into()),
                path: kiln_fleet_core::ScopePath::Path("crates/../secret".into()),
            })?,
            false,
        ),
        (
            make_claim(
                kiln_fleet_core::parse_scope_text("OnixResearch/Kiln .")
                    .map_err(|e| format!("{e:?}"))?,
            )?,
            true,
        ),
    ];
    for (claim, is_expected_ok) in cases {
        let body = serde_json::to_string(&serde_json::json!({ "claims": [claim] }))?;
        let (address, server) = serve_once(body)?;
        let client = super::super::Client::new(&super::profile(address))?;
        let res = client.live_claims();
        server.join().map_err(|_| "server panicked")??;
        if is_expected_ok {
            let claims = res.map_err(|()| "canonical claim should pass")?;
            assert_eq!(claims.len(), 1);
        } else {
            assert!(res.is_err(), "non-canonical claim scope must fail closed");
        }
    }
    Ok(())
}

fn spawn_header_echo_server() -> std::io::Result<(
    std::net::SocketAddr,
    std::thread::JoinHandle<std::io::Result<Vec<String>>>,
)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    let server = std::thread::spawn(move || -> std::io::Result<Vec<String>> {
        let mut seen = Vec::with_capacity(3);
        for step in 0..3 {
            let (stream, _) = listener.accept()?;
            let mut reader = std::io::BufReader::new(stream.try_clone()?);
            let mut request = String::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line)?;
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                request.push_str(&line);
            }
            seen.push(request);
            let response: &[u8] = match step {
                0 => b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nETag: \"rv-42\"\r\nContent-Length: 9\r\nConnection: close\r\n\r\n{\"rv\":42}",
                1 => b"HTTP/1.1 304 Not Modified\r\nETag: \"rv-42\"\r\nConnection: close\r\n\r\n",
                _ => b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: 7\r\nConnection: close\r\n\r\n: ok\n\n\n",
            };
            stream.try_clone()?.write_all(response)?;
        }
        Ok(seen)
    });
    Ok((address, server))
}

#[test]
fn forwards_if_none_match_authorization_and_handles_etag_and_304() -> TestResult {
    let (address, server) = spawn_header_echo_server()?;
    let client = super::super::Client::new(&super::profile(address))?;

    let initial = client
        .call_with_headers(
            "GET",
            "/v1/snapshot",
            None,
            super::super::ForwardHeaders {
                if_none_match: None,
                authorization: Some("Bearer kiln_test_token_123"),
            },
        )
        .map_err(|()| "initial 200 reply")?;
    assert_eq!(initial.status, 200);
    assert_eq!(initial.content_type, super::super::JSON_CONTENT_TYPE);
    assert_eq!(initial.etag.as_deref(), Some("\"rv-42\""));
    assert_eq!(initial.body, br#"{"rv":42}"#);

    let cached = client
        .call_with_headers(
            "GET",
            "/v1/snapshot",
            None,
            super::super::ForwardHeaders {
                if_none_match: Some("\"rv-42\""),
                authorization: Some("Bearer kiln_test_token_123"),
            },
        )
        .map_err(|()| "304 reply")?;
    assert_eq!(cached.status, 304);
    assert_eq!(cached.etag.as_deref(), Some("\"rv-42\""));
    assert!(cached.body.is_empty());

    let sanitized = client
        .call_with_headers(
            "GET",
            "/v1/machines/aspen3/windows/w1:p1/stream",
            None,
            super::super::ForwardHeaders {
                if_none_match: Some("\"rv-1\"\r\nX-Injected: 1"),
                authorization: Some("Bearer bad\ntoken"),
            },
        )
        .map_err(|()| "sanitized reply")?;
    assert_eq!(sanitized.status, 200);
    assert_eq!(sanitized.content_type, super::super::SSE_CONTENT_TYPE);
    assert_eq!(sanitized.etag, None);

    let seen = server.join().map_err(|_| "server panicked")??;
    assert_forwarded_headers(&seen)?;
    Ok(())
}

fn assert_forwarded_headers(seen: &[String]) -> TestResult {
    assert_eq!(seen.len(), 3);
    let req0 = seen.first().ok_or("req0")?.to_ascii_lowercase();
    assert!(req0.contains("authorization: bearer kiln_test_token_123\r\n"));
    assert!(!req0.contains("if-none-match:"));
    let req1 = seen.get(1).ok_or("req1")?.to_ascii_lowercase();
    assert!(req1.contains("if-none-match: \"rv-42\"\r\n"));
    assert!(req1.contains("authorization: bearer kiln_test_token_123\r\n"));
    let req2 = seen.get(2).ok_or("req2")?.to_ascii_lowercase();
    assert!(!req2.contains("if-none-match:"));
    assert!(!req2.contains("authorization:"));
    assert!(!req2.contains("x-injected:"));
    Ok(())
}
