use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn assert_badges_and_projects(
    addr: std::net::SocketAddr,
    operator_token: &str,
) -> super::support::TestResult {
    // Positive: public SVG badge does not require Authorization.
    let (status, _head, body) = super::support::send_http(
        addr,
        "GET /badges/OnixResearch/kiln.svg HTTP/1.1\r\nHost: localhost:9443\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert_eq!(status, 200);
    assert!(body.contains("<svg"), "expected SVG badge, got: {body}");
    assert!(body.contains("kiln"), "expected repo label, got: {body}");

    // Negative: unauthenticated /api/projects is rejected with 401.
    let (status, _head, body) = super::support::send_http(
        addr,
        "GET /api/projects HTTP/1.1\r\nHost: localhost:9443\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert_eq!(status, 401);
    let parsed_err: serde_json::Value = serde_json::from_str(&body).map_err(super::support::err)?;
    assert_eq!(
        parsed_err.get("code").and_then(serde_json::Value::as_str),
        Some("unauthorized")
    );

    // Positive: authenticated operator /api/projects succeeds with JSON list.
    let (status, _head, body) = super::support::send_http(
        addr,
        &format!(
            "GET /api/projects HTTP/1.1\r\nHost: localhost:9443\r\nAuthorization: Bearer {operator_token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await?;
    assert_eq!(status, 200);
    let projects: serde_json::Value = serde_json::from_str(&body).map_err(super::support::err)?;
    assert!(
        projects
            .get("available")
            .and_then(serde_json::Value::as_array)
            .is_some(),
        "expected available array, got: {body}"
    );
    assert!(
        projects
            .get("enrolled")
            .and_then(serde_json::Value::as_array)
            .is_some(),
        "expected enrolled array, got: {body}"
    );

    // Negative: POST without Origin MUST fail CSRF admission (never forged by shell_request_to_internal).
    let post_body = r#"{"project_id":"fixture","request_id":"csrf-check"}"#;
    let (status, _head, body) = super::support::send_http(
        addr,
        &format!(
            "POST /api/projects HTTP/1.1\r\nHost: localhost:9443\r\nAuthorization: Bearer {operator_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{post_body}",
            post_body.len()
        ),
    )
    .await?;
    assert_eq!(status, 403);
    assert!(body.contains("origin_required"), "unexpected body: {body}");

    // Positive: POST with matching Origin and Host succeeds.
    let (status, _head, _body) = super::support::send_http(
        addr,
        &format!(
            "POST /api/projects HTTP/1.1\r\nHost: localhost:9443\r\nOrigin: https://localhost:9443\r\nAuthorization: Bearer {operator_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{post_body}",
            post_body.len()
        ),
    )
    .await?;
    assert_eq!(status, 200);
    Ok(())
}

async fn assert_events_and_watch_denials(
    addr: std::net::SocketAddr,
    operator_token: &str,
    worker_token: &str,
) -> super::support::TestResult {
    // Negative: unauthenticated /api/events and worker-role /api/events are rejected.
    let (status, _head, _body) = super::support::send_http(
        addr,
        "GET /api/events HTTP/1.1\r\nHost: localhost:9443\r\nConnection: close\r\n\r\n",
    )
    .await?;
    assert_eq!(status, 401);

    let (status, _head, body) = super::support::send_http(
        addr,
        &format!(
            "GET /api/events HTTP/1.1\r\nHost: localhost:9443\r\nAuthorization: Bearer {worker_token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await?;
    assert_eq!(status, 403);
    assert!(body.contains("events_forbidden"), "unexpected body: {body}");

    // Negative: malformed /api/fleet/watch query rejected fail-closed via FLEET_RPC_REGISTRY.
    let (status, _head, body) = super::support::send_http(
        addr,
        &format!(
            "GET /api/fleet/watch?format=xml HTTP/1.1\r\nHost: localhost:9443\r\nAuthorization: Bearer {operator_token}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await?;
    assert_eq!(status, 404);
    assert!(
        body.contains("fleet_route_denied"),
        "unexpected body: {body}"
    );
    Ok(())
}

#[test]
fn async_web_serves_public_badges_and_enforces_api_auth() -> super::support::TestResult {
    super::support::run_async(async {
        let (_root, context, operator_token, worker_token) =
            super::support::build_service_context()?;
        let bind: std::net::SocketAddr = "127.0.0.1:0".parse().map_err(super::support::err)?;
        let server = kiln_web_service::server::serve_async_http(
            bind,
            context,
            super::support::default_limits(),
        )
        .await
        .map_err(super::support::err)?;
        let addr = server.local_addr();

        assert_badges_and_projects(addr, &operator_token).await?;
        assert_events_and_watch_denials(addr, &operator_token, &worker_token).await?;

        assert!(server.shutdown().await.is_ok());
        Ok(())
    })
}

#[test]
fn async_web_enforces_slowloris_408_and_oversized_body_413() -> super::support::TestResult {
    super::support::run_async(async {
        let (_root, context, operator_token, _worker_token) =
            super::support::build_service_context()?;
        let bind: std::net::SocketAddr = "127.0.0.1:0".parse().map_err(super::support::err)?;
        let server = kiln_web_service::server::serve_async_http(
            bind,
            context,
            super::support::tight_limits(),
        )
        .await
        .map_err(super::support::err)?;
        let addr = server.local_addr();

        // Negative: slowloris client stalls mid-header -> 408 Request Timeout.
        let mut slow = tokio::net::TcpStream::connect(addr)
            .await
            .map_err(super::support::err)?;
        slow.write_all(b"GET /badges/OnixResearch/kiln.svg HTTP/1.1\r\nHost: localhost")
            .await
            .map_err(super::support::err)?;
        let mut slow_resp = Vec::new();
        let _read = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            slow.read_to_end(&mut slow_resp),
        )
        .await
        .map_err(|_| String::from("slowloris response timeout"))?
        .map_err(super::support::err)?;
        let (status, _head, body) = super::support::parse_http_response(&slow_resp)?;
        assert_eq!(status, 408);
        assert!(
            body.contains("http_request_timeout"),
            "expected timeout code, got: {body}"
        );

        // Negative: oversized request body -> 413 Payload Too Large.
        let big_body = "x".repeat(256);
        let (status, _head, body) = super::support::send_http(
            addr,
            &format!(
                "POST /api/projects HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {operator_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big_body}",
                big_body.len()
            ),
        )
        .await?;
        assert_eq!(status, 413);
        assert!(
            body.contains("http_payload_too_large"),
            "expected payload too large code, got: {body}"
        );

        assert!(server.shutdown().await.is_ok());
        Ok(())
    })
}
