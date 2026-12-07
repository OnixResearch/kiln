fn spawn_claim_tasks(
    addr: std::net::SocketAddr,
) -> Vec<tokio::task::JoinHandle<Result<&'static str, String>>> {
    let mut tasks = Vec::with_capacity(3);
    for path_suffix in ["crates/a", "crates/b", "crates/c"] {
        let claim = serde_json::json!({
            "scope": format!("OnixResearch/kiln {path_suffix}"),
            "tool": "omp",
            "session": format!("session-{path_suffix}"),
            "purpose": "concurrent WAL async server verification",
        });
        tasks.push(tokio::spawn(async move {
            let (status, body) =
                crate::wire::http1_json_request(addr, "POST", "/v1/claims", Some(&claim)).await?;
            if status != 201 {
                return Err(format!("claim {path_suffix} returned {status}: {body}"));
            }
            let has_nested_fence = body
                .pointer("/claim/fence")
                .and_then(serde_json::Value::as_u64)
                .is_some();
            let has_top_fence = body
                .get("fence")
                .and_then(serde_json::Value::as_u64)
                .is_some();
            if !has_nested_fence && !has_top_fence {
                return Err(format!("missing fence in claim response: {body}"));
            }
            Ok::<_, String>("claim")
        }));
    }
    tasks
}

fn spawn_concurrent_tasks(
    addr: std::net::SocketAddr,
) -> Vec<tokio::task::JoinHandle<Result<&'static str, String>>> {
    let mut tasks = Vec::with_capacity(8);
    for index in 0_u32..3 {
        tasks.push(tokio::spawn(async move {
            let (status, body) =
                crate::wire::http1_json_request(addr, "GET", "/v1/health", None).await?;
            if status != 200 {
                return Err(format!("health #{index} returned {status}: {body}"));
            }
            if body.get("machine").and_then(serde_json::Value::as_str)
                != Some(crate::fixture::COORDINATOR)
            {
                return Err(format!("unexpected health payload: {body}"));
            }
            Ok::<_, String>("health")
        }));
    }
    for index in 0_u32..2 {
        tasks.push(tokio::spawn(async move {
            let (status, body) = crate::wire::http1_json_request(
                addr,
                "GET",
                "/.well-known/openid-configuration",
                None,
            )
            .await?;
            if status != 200 {
                return Err(format!("oidc #{index} returned {status}: {body}"));
            }
            if body
                .get("issuer")
                .and_then(serde_json::Value::as_str)
                .is_none()
            {
                return Err(format!("missing issuer in discovery document: {body}"));
            }
            Ok::<_, String>("oidc")
        }));
    }
    tasks.extend(spawn_claim_tasks(addr));
    tasks
}

async fn assert_watch_fanout_and_snapshot(
    fixture: &crate::fixture::WalFixture,
    watch_sub: &mut kiln_http_shell::watch_hub::WatchSubscription<String>,
) -> crate::fixture::TestResult {
    let mut watch_notifications = 0_usize;
    for _ in 0..3 {
        let item =
            tokio::time::timeout(std::time::Duration::from_secs(2), watch_sub.recv()).await?;
        if let Some(kiln_http_shell::watch_hub::WatchItem::Event(payload)) = item {
            let event: kiln_fleet_core::watch::WatchEvent = serde_json::from_str(&payload)?;
            assert_eq!(event.kind, kiln_fleet_core::watch::WatchEventKind::Added);
            assert_eq!(
                event.resource,
                kiln_fleet_core::watch::WatchResourceKind::Claim
            );
            assert!(event.rv >= 1, "{payload}");
            assert!(
                event
                    .payload_json
                    .as_deref()
                    .is_some_and(|json| json.contains("onixresearch/kiln")),
                "{payload}"
            );
            watch_notifications = watch_notifications.saturating_add(1);
        }
    }
    assert_eq!(watch_notifications, 3);
    assert!(fixture.service.store.pooled_count() >= 1);

    // Hold an active WAL writer open while taking a point-in-time read-only snapshot.
    let _active_writer = fixture
        .service
        .store
        .open_pooled(&std::collections::BTreeSet::new())?;

    // Negative check: in-place open_read_only refuses WAL-mode ledgers.
    let refused = kiln_implementer::Implementer::open_read_only(
        &fixture.service.store.database,
        fixture.service.store.enrollment.clone(),
    );
    assert!(refused.is_err(), "in-place open_read_only must refuse WAL");

    let mut snapshot = fixture.service.store.open_read_only_snapshot()?;
    let state = snapshot.fleet_state()?;
    assert_eq!(state.claims.claims.len(), 3);
    Ok(())
}

#[test]
// r[verify kiln.storage.wal_writer]
// r[verify kiln.storage.read_only_snapshot]
// r[verify kiln.transport.async.hyper_shell]
// r[verify kiln.transport.async.sqlite_pool]
// r[verify kiln.transport.async.watch_fanout]
fn async_wal_server_serves_concurrent_requests_snapshot_observes_claims_and_drains()
-> crate::fixture::TestResult {
    crate::fixture::run_async(async {
        let fixture = crate::fixture::wal_fixture()?;
        assert!(fixture.service.store.wal_mode());

        let server = kiln_fleet::server::serve_async(
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            std::sync::Arc::clone(&fixture.service),
            crate::fixture::default_http_limits(),
        )
        .await?;
        let addr = server.local_addr();

        let mut watch_sub = server.watch_hub().subscribe()?;
        let tasks = spawn_concurrent_tasks(addr);
        for task in tasks {
            let label = task.await??;
            assert!(!label.is_empty());
        }

        assert_watch_fanout_and_snapshot(&fixture, &mut watch_sub).await?;

        server.shutdown().await?;
        let mut is_closed = false;
        for _ in 0..25 {
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                is_closed = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(is_closed, "listener on {addr} remained open after shutdown");
        Ok(())
    })
}

#[test]
// r[verify kiln.transport.async.sqlite_pool]
fn async_wal_server_returns_503_when_blocking_pool_is_saturated() -> crate::fixture::TestResult {
    crate::fixture::run_async(async {
        let fixture = crate::fixture::wal_fixture()?;
        let pool_config = kiln_http_shell::blocking_pool::BlockingPoolConfig {
            reader_permits: 1,
            writer_permits: 1,
            acquire_timeout: std::time::Duration::from_millis(40),
        };

        let server = kiln_fleet::server::serve_async_with_config(
            std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
            std::sync::Arc::clone(&fixture.service),
            crate::fixture::default_http_limits(),
            pool_config,
            crate::fixture::default_watch_config(),
        )
        .await?;
        let addr = server.local_addr();

        // Saturate the single reader permit so GET /v1/health fails closed with 503.
        let held_reader = server.blocking_pool().acquire_reader().await?;
        let (status, body) =
            crate::wire::http1_json_request(addr, "GET", "/v1/health", None).await?;
        assert_eq!(status, 503, "{body}");
        assert_eq!(
            body.get("code").and_then(serde_json::Value::as_str),
            Some("blocking_pool_saturated")
        );
        drop(held_reader);

        // Once released, requests succeed again immediately.
        let (status, body) =
            crate::wire::http1_json_request(addr, "GET", "/v1/health", None).await?;
        assert_eq!(status, 200, "{body}");
        assert_eq!(
            body.get("machine").and_then(serde_json::Value::as_str),
            Some(crate::fixture::COORDINATOR)
        );

        server.shutdown().await?;
        Ok(())
    })
}

#[test]
fn spawn_async_runtime_binds_serves_and_shuts_down_cleanly() -> crate::fixture::TestResult {
    let fixture = crate::fixture::wal_fixture()?;
    let runtime = kiln_fleet::server::spawn_async_runtime(
        std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        std::sync::Arc::clone(&fixture.service),
        crate::fixture::default_http_limits(),
    )?;
    let url = format!("http://{}", runtime.local_addr());
    let client = kiln_fleet::client::ApiClient::new(&url)?;
    let (status, body) = client.request("GET", "/v1/health", None)?;
    assert_eq!(status, 200);
    assert_eq!(
        body.get("machine").and_then(serde_json::Value::as_str),
        Some(crate::fixture::COORDINATOR)
    );
    runtime.shutdown()?;
    Ok(())
}
