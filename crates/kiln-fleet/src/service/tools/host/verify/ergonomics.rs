//! Unit tests for ergonomic `kiln_work` filtering, `kiln_status` digest assembly
//! & partial-failure degradation, and `kiln_fence` polymorphic dispatch.

use std::io::Read as _;
use std::io::Write as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn kiln_work_builds_filtered_compact_paginated_queries_and_rejects_invalid_args() -> TestResult {
    let tracker = super::super::cadence::ClaimTracker::new();

    // Unfiltered empty object stays backwards-compatible with plain GET /v1/work.
    let plain = super::super::actions::resolve_request(
        "kiln_work",
        &serde_json::json!({}),
        "omp",
        &tracker,
    )?;
    assert_json_get(plain, "/v1/work")?;

    let filtered = super::super::actions::resolve_request(
        "kiln_work",
        &serde_json::json!({
            "repo": "onixresearch/kiln",
            "actionable_only": true,
            "compact": true,
            "limit": 25,
            "offset": 50
        }),
        "omp",
        &tracker,
    )?;
    assert_json_get(
        filtered,
        "/v1/work?repo=onixresearch%2Fkiln&actionable_only=true&compact=true&limit=25&offset=50",
    )?;

    for (bad_args, expected_fragment) in [
        (serde_json::json!({ "limit": 0 }), "limit"),
        (serde_json::json!({ "limit": 201 }), "limit"),
        (serde_json::json!({ "limit": "10" }), "limit"),
        (serde_json::json!({ "offset": -1 }), "offset"),
        (serde_json::json!({ "offset": "0" }), "offset"),
        (
            serde_json::json!({ "actionable_only": "true" }),
            "actionable_only",
        ),
        (serde_json::json!({ "compact": 1 }), "compact"),
        (serde_json::json!({ "repo": "../escape" }), "repo"),
        (serde_json::json!({ "bogus": true }), "bogus"),
    ] {
        let err = super::super::actions::resolve_request("kiln_work", &bad_args, "omp", &tracker)
            .err()
            .unwrap_or_default();
        assert!(
            !err.is_empty() && err.contains(expected_fragment),
            "expected error containing `{expected_fragment}` for {bad_args}, got `{err}`"
        );
    }
    Ok(())
}

#[test]
fn kiln_status_composes_compact_digest_from_five_endpoints() -> TestResult {
    let stub = spawn_routed_stub(5, |path| match path {
        "/v1/health" => (
            200,
            serde_json::json!({
                "machine": "britton-desktop",
                "version": "0.1.0",
                "control_plane": {
                    "healthy": true,
                    "cluster": {
                        "enabled": true,
                        "role": "leader",
                        "term": 7,
                        "has_quorum": true,
                        "quorum_size": 2,
                        "commit_index": 420,
                        "leader_id": "britton-desktop"
                    }
                }
            }),
        ),
        "/v1/claims" => (
            200,
            serde_json::json!({
                "claims": [
                    { "identity": "a".repeat(64) },
                    { "identity": "b".repeat(64) }
                ]
            }),
        ),
        "/v1/machines" => (
            200,
            serde_json::json!({
                "machines": [
                    {
                        "machine": "aspen3",
                        "health": "available",
                        "draining": false,
                        "drift": { "state": "converged" },
                        "pressure": { "overloaded": false, "score_permille": 180 },
                        "slots": {
                            "claude": { "used": 1, "capacity": 4, "free": 3 },
                            "codex": { "used": 0, "capacity": 2, "free": 2 }
                        }
                    },
                    {
                        "machine": "britton-desktop",
                        "health": "available",
                        "draining": true,
                        "drift": { "state": "drifted" },
                        "pressure": { "overloaded": true, "score_permille": 920 },
                        "slots": {
                            "claude": { "used": 2, "capacity": 2, "free": 0 }
                        }
                    }
                ]
            }),
        ),
        "/v1/work?actionable_only=true&compact=true&limit=10" => (
            200,
            serde_json::json!({
                "ready_unclaimed": 4,
                "total_matched": 4,
                "actionable_total": 4,
                "deferred_total": 364,
                "queue_total": 368,
                "ranked": [
                    {
                        "identity": "c".repeat(64),
                        "repository": "onixresearch/kiln",
                        "title": "Top actionable task",
                        "priority": 90,
                        "permitted_paths": ["crates/kiln-fleet"],
                        "attempt_count": 0,
                        "exhausted": false,
                        "deferral_reason": null
                    }
                ]
            }),
        ),
        "/v1/decisions" => (
            200,
            serde_json::json!({
                "decisions": [
                    { "identity": "1".repeat(64), "answer": null, "closed_ms": null },
                    { "identity": "2".repeat(64), "answer": { "text": "ok" }, "closed_ms": null },
                    { "identity": "3".repeat(64), "answer": null, "closed_ms": 12345 }
                ]
            }),
        ),
        other => (404, serde_json::json!({ "error": format!("unexpected {other}") })),
    })?;

    let client = crate::client::ApiClient::new(&format!("http://{}", stub.addr))?;
    let mut server = super::super::McpServer::new(client, Some("omp".to_owned()));
    let result = server.invoke_tool("kiln_status", serde_json::json!({}))?;

    stub.handle
        .join()
        .map_err(|_| "stub server thread panicked")?;

    assert_eq!(result.get("isError"), Some(&serde_json::json!(false)));
    let structured = result
        .get("structuredContent")
        .ok_or("missing structuredContent")?;
    assert_eq!(structured.get("ok"), Some(&serde_json::json!(true)));
    assert_eq!(structured.get("degraded"), Some(&serde_json::json!(false)));
    assert_eq!(structured.get("errors"), Some(&serde_json::json!({})));
    assert_eq!(
        structured.pointer("/cluster/role"),
        Some(&serde_json::json!("leader"))
    );
    assert_eq!(
        structured.pointer("/cluster/term"),
        Some(&serde_json::json!(7))
    );
    assert_eq!(
        structured.pointer("/cluster/quorum"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        structured.pointer("/cluster/commit_index"),
        Some(&serde_json::json!(420))
    );
    assert_eq!(
        structured.get("open_claims_count"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        structured.pointer("/machines/total"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        structured.pointer("/machines/available"),
        Some(&serde_json::json!(2))
    );
    assert_eq!(
        structured.pointer("/machines/draining"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        structured.pointer("/machines/overloaded"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        structured.pointer("/machines/drifted"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        structured.pointer("/machines/free_slots"),
        Some(&serde_json::json!(5))
    );
    assert_eq!(
        structured.pointer("/work/total"),
        Some(&serde_json::json!(368))
    );
    assert_eq!(
        structured.pointer("/work/actionable"),
        Some(&serde_json::json!(4))
    );
    assert_eq!(
        structured.pointer("/work/deferred"),
        Some(&serde_json::json!(364))
    );
    assert_eq!(
        structured.pointer("/work/top_actionable/0/title"),
        Some(&serde_json::json!("Top actionable task"))
    );
    assert_eq!(
        structured.get("open_decisions_count"),
        Some(&serde_json::json!(1))
    );
    Ok(())
}

#[test]
fn kiln_status_degrades_gracefully_on_partial_failure_and_flags_total_failure() -> TestResult {
    // Partial failure: /v1/machines returns 503 while the other 4 succeed.
    let partial_stub = spawn_routed_stub(5, |path| match path {
        "/v1/health" => (
            200,
            serde_json::json!({
                "machine": "aspen3",
                "version": "0.1.0",
                "control_plane": { "healthy": true, "cluster": { "enabled": true, "role": "follower", "term": 4, "has_quorum": true, "commit_index": 99 } }
            }),
        ),
        "/v1/claims" => (200, serde_json::json!({ "claims": [] })),
        "/v1/machines" => (503, serde_json::json!({ "error": "herdr unavailable" })),
        "/v1/work?actionable_only=true&compact=true&limit=10" => (
            200,
            serde_json::json!({
                "ready_unclaimed": 1,
                "actionable_total": 1,
                "deferred_total": 0,
                "queue_total": 1,
                "ranked": []
            }),
        ),
        "/v1/decisions" => (200, serde_json::json!({ "decisions": [] })),
        other => (404, serde_json::json!({ "error": format!("unexpected {other}") })),
    })?;

    let client = crate::client::ApiClient::new(&format!("http://{}", partial_stub.addr))?;
    let mut server = super::super::McpServer::new(client, Some("omp".to_owned()));
    let partial = server.invoke_tool("kiln_status", serde_json::json!({}))?;
    partial_stub
        .handle
        .join()
        .map_err(|_| "partial stub panicked")?;

    assert_eq!(partial.get("isError"), Some(&serde_json::json!(false)));
    let structured = partial
        .get("structuredContent")
        .ok_or("missing structuredContent")?;
    assert_eq!(structured.get("ok"), Some(&serde_json::json!(false)));
    assert_eq!(structured.get("degraded"), Some(&serde_json::json!(true)));
    assert!(
        structured
            .pointer("/errors/machines")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|msg| msg.contains("503") && msg.contains("herdr unavailable"))
    );
    assert!(structured.pointer("/machines/error").is_some());
    assert_eq!(
        structured.pointer("/cluster/role"),
        Some(&serde_json::json!("follower"))
    );
    assert_eq!(
        structured.get("open_claims_count"),
        Some(&serde_json::json!(0))
    );
    assert_eq!(
        structured.pointer("/work/actionable"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        structured.get("open_decisions_count"),
        Some(&serde_json::json!(0))
    );

    // Total failure: all 5 endpoints return 503 -> isError: true.
    let failed_stub = spawn_routed_stub(5, |_| {
        (503, serde_json::json!({ "error": "coordinator down" }))
    })?;
    let failed_client = crate::client::ApiClient::new(&format!("http://{}", failed_stub.addr))?;
    let mut failed_server = super::super::McpServer::new(failed_client, Some("omp".to_owned()));
    let failed = failed_server.invoke_tool("kiln_status", serde_json::json!({}))?;
    failed_stub
        .handle
        .join()
        .map_err(|_| "failed stub panicked")?;
    assert_eq!(failed.get("isError"), Some(&serde_json::json!(true)));
    assert_eq!(
        failed.pointer("/structuredContent/degraded"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        failed
            .pointer("/structuredContent/errors")
            .and_then(serde_json::Value::as_object)
            .map(serde_json::Map::len),
        Some(5)
    );

    // Invalid kiln_status arguments fail closed.
    let tracker = super::super::cadence::ClaimTracker::new();
    for bad in [
        serde_json::json!({ "work_limit": 0 }),
        serde_json::json!({ "work_limit": 51 }),
        serde_json::json!({ "repo": "../bad" }),
        serde_json::json!({ "unknown": true }),
    ] {
        assert!(
            super::super::actions::resolve_request("kiln_status", &bad, "omp", &tracker).is_err(),
            "expected kiln_status to reject {bad}"
        );
    }
    Ok(())
}

#[test]
fn kiln_fence_dispatches_all_six_actions_and_fails_closed_on_invalid_inputs() -> TestResult {
    let tracker = super::super::cadence::ClaimTracker::new();
    let claim_id = "d".repeat(64);

    // 1. claim
    let claim_req = super::super::actions::resolve_request(
        "kiln_fence",
        &serde_json::json!({
            "action": "claim",
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "purpose": "ergonomics",
            "session": "sess-fence",
            "lease_minutes": 30
        }),
        "antigravity",
        &tracker,
    )?;
    assert_json_post(
        claim_req,
        "/v1/claims",
        &serde_json::json!({
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "purpose": "ergonomics",
            "session": "sess-fence",
            "tool": "antigravity",
            "lease_minutes": 30
        }),
    )?;

    // 2. widen
    let widen_req = super::super::actions::resolve_request(
        "kiln_fence",
        &serde_json::json!({
            "action": "widen",
            "claim": claim_id,
            "fence": 3,
            "scope": "onixresearch/kiln crates",
            "lease_minutes": 45
        }),
        "antigravity",
        &tracker,
    )?;
    assert_json_post(
        widen_req,
        &format!("/v1/claims/{claim_id}/widen"),
        &serde_json::json!({
            "fence": 3,
            "scope": "onixresearch/kiln crates",
            "lease_minutes": 45
        }),
    )?;

    // 3. narrow
    let narrow_req = super::super::actions::resolve_request(
        "kiln_fence",
        &serde_json::json!({
            "action": "narrow",
            "claim": claim_id,
            "fence": 4,
            "scope": "onixresearch/kiln crates/kiln-fleet"
        }),
        "antigravity",
        &tracker,
    )?;
    assert_json_post(
        narrow_req,
        &format!("/v1/claims/{claim_id}/narrow"),
        &serde_json::json!({
            "fence": 4,
            "scope": "onixresearch/kiln crates/kiln-fleet"
        }),
    )?;

    // 4. renew
    let renew_req = super::super::actions::resolve_request(
        "kiln_fence",
        &serde_json::json!({
            "action": "renew",
            "claim": claim_id,
            "fence": 5,
            "lease_minutes": 60
        }),
        "antigravity",
        &tracker,
    )?;
    assert_json_post(
        renew_req,
        &format!("/v1/claims/{claim_id}/renew"),
        &serde_json::json!({
            "fence": 5,
            "lease_minutes": 60
        }),
    )?;

    // 5. touched
    let touched_req = super::super::actions::resolve_request(
        "kiln_fence",
        &serde_json::json!({
            "action": "touched",
            "claim": claim_id,
            "fence": 6,
            "files": ["crates/kiln-fleet/src/lib.rs"],
            "pinned": ["crates/kiln-fleet"]
        }),
        "antigravity",
        &tracker,
    )?;
    assert_json_post(
        touched_req,
        &format!("/v1/claims/{claim_id}/touched"),
        &serde_json::json!({
            "fence": 6,
            "files": ["crates/kiln-fleet/src/lib.rs"],
            "pinned": ["crates/kiln-fleet"]
        }),
    )?;

    // 6. release
    let release_req = super::super::actions::resolve_request(
        "kiln_fence",
        &serde_json::json!({
            "action": "release",
            "claim": claim_id,
            "fence": 7,
            "note": "all done"
        }),
        "antigravity",
        &tracker,
    )?;
    assert_json_post(
        release_req,
        &format!("/v1/claims/{claim_id}/release"),
        &serde_json::json!({
            "fence": 7,
            "note": "all done"
        }),
    )?;

    // Negative fail-closed cases: missing/unknown action, wrong param for action, invalid params.
    for (bad_args, expected_fragment) in [
        (serde_json::json!({}), "requires a string `action`"),
        (serde_json::json!({ "action": 42 }), "requires a string `action`"),
        (
            serde_json::json!({ "action": "destroy", "claim": claim_id }),
            "unknown action `destroy`",
        ),
        (
            serde_json::json!({ "action": "", "claim": claim_id }),
            "unknown action ``",
        ),
        (
            serde_json::json!({ "action": "release", "claim": claim_id, "fence": 1, "scope": "a/b c" }),
            "does not accept parameter `scope`",
        ),
        (
            serde_json::json!({ "action": "narrow", "claim": claim_id, "fence": 1, "scope": "a/b c", "lease_minutes": 10 }),
            "does not accept parameter `lease_minutes`",
        ),
        (
            serde_json::json!({ "action": "claim", "scope": "a/b c", "purpose": "p", "session": "s", "note": "extra" }),
            "does not accept parameter `note`",
        ),
        (
            serde_json::json!({ "action": "widen", "claim": "short", "fence": 1, "scope": "a/b c" }),
            "64-character lowercase hex",
        ),
        (
            serde_json::json!({ "action": "touched", "claim": claim_id, "fence": 1 }),
            "files",
        ),
    ] {
        let err =
            super::super::actions::resolve_request("kiln_fence", &bad_args, "omp", &tracker)
                .err()
                .unwrap_or_default();
        assert!(
            !err.is_empty() && err.contains(expected_fragment),
            "expected error containing `{expected_fragment}` for {bad_args}, got `{err}`"
        );
    }
    Ok(())
}

#[test]
fn kiln_fence_tracks_and_substitutes_fences_across_lifecycle() -> TestResult {
    let claim_id = "e".repeat(64);
    let claim_id_for_stub = claim_id.clone();
    let stub = spawn_routed_stub(4, move |path| {
        if path == "/v1/claims" {
            (
                201,
                serde_json::json!({
                    "outcome": "granted",
                    "claim": { "identity": claim_id_for_stub, "fence": 20, "expires_ms": 2_000_000_000_000u64 }
                }),
            )
        } else if path.ends_with("/widen") {
            (
                200,
                serde_json::json!({
                    "outcome": "widened",
                    "claim": { "identity": claim_id_for_stub, "fence": 21, "expires_ms": 2_000_000_500_000u64 }
                }),
            )
        } else if path.ends_with("/touched") {
            (
                200,
                serde_json::json!({
                    "outcome": "touched",
                    "claim": { "identity": claim_id_for_stub, "fence": 21, "expires_ms": 2_000_000_500_000u64 }
                }),
            )
        } else if path.ends_with("/release") {
            (200, serde_json::json!({ "released": true }))
        } else {
            (404, serde_json::json!({ "error": format!("unexpected {path}") }))
        }
    })?;

    let client = crate::client::ApiClient::new(&format!("http://{}", stub.addr))?;
    let mut server = super::super::McpServer::new(client, Some("antigravity".to_owned()))
        .with_clock(std::sync::Arc::new(|| 1_700_000_000_000u64));

    let r1 = server.invoke_tool(
        "kiln_fence",
        serde_json::json!({
            "action": "claim",
            "scope": "onixresearch/kiln crates/kiln-fleet",
            "purpose": "fence lifecycle test",
            "session": "s-fence"
        }),
    )?;
    assert_eq!(r1.get("isError"), Some(&serde_json::json!(false)));
    assert_eq!(server.tracked_fence(&claim_id), Some(20));

    // Omit fence: auto-resolved from session tracker, then bumped to 21 on widen.
    let r2 = server.invoke_tool(
        "kiln_fence",
        serde_json::json!({
            "action": "widen",
            "claim": claim_id,
            "scope": "onixresearch/kiln crates"
        }),
    )?;
    assert_eq!(r2.get("isError"), Some(&serde_json::json!(false)));
    assert_eq!(server.tracked_fence(&claim_id), Some(21));

    // Omit fence on touched: auto-resolved to 21.
    let r3 = server.invoke_tool(
        "kiln_fence",
        serde_json::json!({
            "action": "touched",
            "claim": claim_id,
            "files": ["crates/kiln-fleet/src/lib.rs"]
        }),
    )?;
    assert_eq!(r3.get("isError"), Some(&serde_json::json!(false)));

    // Omit fence on release: auto-resolved to 21, then untracked.
    let r4 = server.invoke_tool(
        "kiln_fence",
        serde_json::json!({
            "action": "release",
            "claim": claim_id,
            "note": "done"
        }),
    )?;
    assert_eq!(r4.get("isError"), Some(&serde_json::json!(false)));
    assert_eq!(server.tracked_fence(&claim_id), None);

    stub.handle
        .join()
        .map_err(|_| "fence lifecycle stub panicked")?;
    Ok(())
}

fn assert_json_get(req: super::super::actions::PreparedRequest, path: &str) -> TestResult {
    let super::super::actions::PreparedRequest::Json(json_req) = req else {
        return Err("expected PreparedRequest::Json".into());
    };
    assert_eq!(json_req.method, "GET");
    assert_eq!(json_req.path, path);
    assert_eq!(json_req.body, None);
    Ok(())
}

fn assert_json_post(
    req: super::super::actions::PreparedRequest,
    path: &str,
    expected_body: &serde_json::Value,
) -> TestResult {
    let super::super::actions::PreparedRequest::Json(json_req) = req else {
        return Err("expected PreparedRequest::Json".into());
    };
    assert_eq!(json_req.method, "POST");
    assert_eq!(json_req.path, path);
    assert_eq!(json_req.body.as_ref(), Some(expected_body));
    Ok(())
}

struct RoutedStub {
    addr: std::net::SocketAddr,
    handle: std::thread::JoinHandle<()>,
}

fn spawn_routed_stub<F>(expected_requests: usize, handler: F) -> Result<RoutedStub, std::io::Error>
where
    F: Fn(&str) -> (u16, serde_json::Value) + Send + 'static,
{
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    let handle = std::thread::spawn(move || {
        for _ in 0..expected_requests {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let target = read_http_target(&mut stream);
            let (status, body) = handler(&target);
            let body_bytes = body.to_string();
            let reason = match status {
                200 => "OK",
                201 => "Created",
                404 => "Not Found",
                _ => "Service Unavailable",
            };
            let reply = format!(
                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body_bytes.len(),
                body_bytes
            );
            let _ = stream.write_all(reply.as_bytes());
            let _ = stream.flush();
        }
    });
    Ok(RoutedStub { addr, handle })
}

fn read_http_target(stream: &mut std::net::TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 2048];
    let mut header_end: Option<usize> = None;
    let mut content_len = 0_usize;
    while let Ok(read) = stream.read(&mut chunk) {
        if read == 0 {
            break;
        }
        if let Some(slice) = chunk.get(..read) {
            raw.extend_from_slice(slice);
        }
        if header_end.is_none()
            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos.saturating_add(4));
            let header_text = String::from_utf8_lossy(raw.get(..pos).unwrap_or(&[]));
            for line in header_text.lines() {
                if let Some((name, val)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_len = val.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && raw.len() >= end.saturating_add(content_len)
        {
            break;
        }
    }
    let text = String::from_utf8_lossy(&raw);
    let request_line = text.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let _method = parts.next();
    parts.next().unwrap_or("").to_owned()
}
