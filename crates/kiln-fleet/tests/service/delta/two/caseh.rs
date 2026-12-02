use std::io::Write as _;

const MAX_FENCE_POLL_ATTEMPTS: usize = 300;

fn mock_reply(
    path: &str,
    body_val: &serde_json::Value,
    claim_id: &str,
    now: u64,
    current_fence: &mut u64,
) -> (&'static str, serde_json::Value) {
    if path == "/v1/claims" {
        return (
            "201 Created",
            serde_json::json!({
                "outcome": "granted",
                "claim": { "identity": claim_id, "fence": *current_fence, "expires_ms": now + 180_000 },
                "next_renew_after_ms": 60_000,
            }),
        );
    }
    if path.ends_with("/renew") {
        *current_fence += 1;
        return (
            "200 OK",
            serde_json::json!({
                "outcome": "renewed",
                "claim": { "identity": claim_id, "fence": *current_fence, "expires_ms": now + 180_000 },
                "next_renew_after_ms": 60_000,
            }),
        );
    }
    if !path.ends_with("/release") {
        return ("404 Not Found", serde_json::json!({}));
    }
    if body_val.get("fence").and_then(serde_json::Value::as_u64) == Some(*current_fence) {
        return ("200 OK", serde_json::json!({ "outcome": "released" }));
    }
    (
        "409 Conflict",
        serde_json::json!({ "code": "fleet_claim_stale", "error": "stale fence" }),
    )
}

fn spawn_fence_bump_server(
    claim_id: String,
    clock: std::sync::Arc<std::sync::atomic::AtomicU64>,
) -> crate::support::harness::TestResult<(
    std::net::SocketAddr,
    std::thread::JoinHandle<Result<(), String>>,
)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let handle = std::thread::spawn(move || -> Result<(), String> {
        let mut current_fence: u64 = 100;
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().map_err(|err| err.to_string())?;
            let req = kiln_fleet::http::read_request(&mut stream)
                .map_err(|err| format!("mock read_request failed: {err:?}"))?;
            let body_val = serde_json::from_slice(&req.body).unwrap_or(serde_json::Value::Null);
            let now = clock.load(std::sync::atomic::Ordering::SeqCst);
            let (status, resp) = mock_reply(
                req.path.as_str(),
                &body_val,
                &claim_id,
                now,
                &mut current_fence,
            );
            let encoded = resp.to_string();
            let http = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{encoded}",
                encoded.len()
            );
            stream
                .write_all(http.as_bytes())
                .map_err(|err| err.to_string())?;
            stream.flush().map_err(|err| err.to_string())?;
        }
        Ok(())
    });
    Ok((addr, handle))
}

fn wait_for_tracked_fence(
    mcp: &kiln_fleet::mcp::McpServer,
    claim_id: &str,
    expected: u64,
) -> crate::support::harness::TestResult {
    for _ in 0..MAX_FENCE_POLL_ATTEMPTS {
        if mcp.tracked_fence(claim_id) == Some(expected) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("timed out waiting for bumped fence {expected}").into())
}

fn check_stale_fence_substitution() -> crate::support::harness::TestResult {
    let mock_claim_id = "a".repeat(64);
    let mock_clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(30_000_000_000));
    let (addr, mock_server) =
        spawn_fence_bump_server(mock_claim_id.clone(), std::sync::Arc::clone(&mock_clock))?;
    let mock_clock_client = std::sync::Arc::clone(&mock_clock);
    let mut mcp_bump = kiln_fleet::mcp::McpServer::new(
        kiln_fleet::client::ApiClient::new(&format!("http://{addr}"))?,
        Some("codex".to_owned()),
    )
    .with_heartbeat_interval(std::time::Duration::from_millis(10))
    .with_clock(std::sync::Arc::new(move || {
        mock_clock_client.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let claim_bump = crate::support::harness::mcp_call(
        &mut mcp_bump,
        10,
        "tools/call",
        serde_json::json!({
            "name": "kiln_claim",
            "arguments": {
                "scope": "OnixResearch/kiln crates/kiln-fleet",
                "purpose": "fence bump substitution",
                "session": "mcp-bump-sess",
                "lease_minutes": 3
            }
        }),
    )?;
    assert_eq!(
        claim_bump.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(mcp_bump.tracked_fence(&mock_claim_id), Some(100));
    mock_clock.store(30_000_061_000, std::sync::atomic::Ordering::SeqCst);
    wait_for_tracked_fence(&mcp_bump, &mock_claim_id, 101)?;

    // Pass stale initial_fence (100); MCP must substitute 101 so mock returns 200 (not 409).
    let bump_rel = crate::support::harness::mcp_call(
        &mut mcp_bump,
        11,
        "tools/call",
        serde_json::json!({
            "name": "kiln_release",
            "arguments": { "claim": mock_claim_id, "fence": 100, "note": "stale initial_fence substituted" }
        }),
    )?;
    assert_eq!(
        bump_rel.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "{bump_rel}"
    );
    drop(mcp_bump);
    mock_server.join().map_err(|_| "mock server panicked")??;
    Ok(())
}

fn claim_via_mcp(
    mcp: &mut kiln_fleet::mcp::McpServer,
) -> crate::support::harness::TestResult<String> {
    let claim_outer = crate::support::harness::mcp_call(
        mcp,
        1,
        "tools/call",
        serde_json::json!({
            "name": "kiln_claim",
            "arguments": {
                "scope": "OnixResearch/kiln crates/kiln-fleet",
                "purpose": "mcp heartbeat test",
                "session": "mcp-hb-sess",
                "lease_minutes": 3
            }
        }),
    )?;
    assert_eq!(
        claim_outer.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let claim_inner: serde_json::Value = serde_json::from_str(crate::support::harness::text(
        &claim_outer,
        "/result/content/0/text",
    ))?;
    let claim_id =
        crate::support::harness::text(&claim_inner, "/response/claim/identity").to_owned();
    let initial_fence = claim_inner
        .pointer("/response/claim/fence")
        .and_then(serde_json::Value::as_u64)
        .ok_or("missing initial_fence")?;
    assert_eq!(mcp.tracked_fence(&claim_id), Some(initial_fence));
    Ok(claim_id)
}

fn check_session_renew_and_omitted_fence_release(
    mcp: &mut kiln_fleet::mcp::McpServer,
    claim_id: &str,
) -> crate::support::harness::TestResult {
    let sess_outer = crate::support::harness::mcp_call(
        mcp,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_renew_session",
            "arguments": { "session": "mcp-hb-sess", "lease_minutes": 3 }
        }),
    )?;
    assert_eq!(
        sess_outer.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );

    let rel_outer = crate::support::harness::mcp_call(
        mcp,
        3,
        "tools/call",
        serde_json::json!({
            "name": "kiln_release",
            "arguments": { "claim": claim_id, "note": "released with omitted fence" }
        }),
    )?;
    assert_eq!(
        rel_outer.pointer("/result/isError"),
        Some(&serde_json::json!(false)),
        "{rel_outer}"
    );
    let rel_inner: serde_json::Value = serde_json::from_str(crate::support::harness::text(
        &rel_outer,
        "/result/content/0/text",
    ))?;
    assert_eq!(rel_inner.get("status"), Some(&serde_json::json!(200)));
    assert_eq!(mcp.tracked_fence(claim_id), None);
    Ok(())
}

fn wait_for_renewed_expiry(
    service: &kiln_fleet::api::Service,
    claim_id: &str,
    expected_expires_ms: u64,
) -> crate::support::harness::TestResult {
    for _ in 0..MAX_FENCE_POLL_ATTEMPTS {
        let state = service.store.open_coordinator()?.fleet_state()?;
        let is_updated = state
            .claims
            .claims
            .values()
            .find(|c| c.identity.as_str() == claim_id)
            .is_some_and(|c| c.expires_ms == expected_expires_ms);
        if is_updated {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("timed out waiting for renewed expires_ms {expected_expires_ms}").into())
}

#[test]
fn mcp_auto_renews_claims_in_background_and_substitutes_stale_initial_fence()
-> crate::support::harness::TestResult {
    let f = crate::support::harness::fixture()?;
    let t0: u64 = 20_000_000_000;
    let fake_clock = crate::support::relay::FakeHoldClock::new(t0);
    let mode = std::sync::Arc::new(std::sync::Mutex::new(
        crate::support::relay::ProxyMode::Forward,
    ));
    let proxy = crate::support::relay::spawn_recording_proxy(
        std::sync::Arc::clone(&f.service),
        std::sync::Arc::clone(&fake_clock.now_ms),
        mode,
    )?;

    let clock_ref = std::sync::Arc::clone(&fake_clock.now_ms);
    let mut mcp = kiln_fleet::mcp::McpServer::new(
        kiln_fleet::client::ApiClient::new(&proxy.url)?,
        Some("codex".to_owned()),
    )
    .with_heartbeat_interval(std::time::Duration::from_millis(15))
    .with_clock(std::sync::Arc::new(move || {
        clock_ref.load(std::sync::atomic::Ordering::SeqCst)
    }));

    let claim_id = claim_via_mcp(&mut mcp)?;
    fake_clock
        .now_ms
        .store(t0 + 61_000, std::sync::atomic::Ordering::SeqCst);
    crate::support::relay::wait_for_recorded(&proxy.log, |reqs| {
        reqs.iter()
            .any(|req| req.method == "POST" && req.path == format!("/v1/claims/{claim_id}/renew"))
    })?;
    wait_for_renewed_expiry(&f.service, &claim_id, t0 + 61_000 + 180_000)?;

    fake_clock
        .now_ms
        .store(t0 + 70_000, std::sync::atomic::Ordering::SeqCst);
    check_session_renew_and_omitted_fence_release(&mut mcp, &claim_id)?;
    drop(mcp);
    drop(proxy);
    check_stale_fence_substitution()
}
