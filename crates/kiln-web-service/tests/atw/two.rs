use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CONCURRENT_SSE_SUBSCRIBERS: usize = 256;
const EVENTS_SUBSCRIBER_COUNT: usize = 192;

struct SubscriberSpec {
    idx: usize,
    addr: std::net::SocketAddr,
    token: String,
    path: &'static str,
    ready_tx: tokio::sync::mpsc::Sender<usize>,
    received_tx: tokio::sync::mpsc::Sender<usize>,
}

fn spawn_sse_subscriber(
    spec: SubscriberSpec,
) -> tokio::task::JoinHandle<super::support::TestResult> {
    tokio::spawn(async move {
        let mut stream = tokio::net::TcpStream::connect(spec.addr)
            .await
            .map_err(super::support::err)?;
        let req = format!(
            "GET {} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {}\r\n\r\n",
            spec.path, spec.token
        );
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(super::support::err)?;

        let mut buf = String::with_capacity(1024);
        let mut chunk = [0_u8; 1024];
        let mut has_sent_ready = false;
        let mut has_sent_event = false;

        loop {
            let read = tokio::time::timeout(super::support::IO_DEADLINE, stream.read(&mut chunk))
                .await
                .map_err(|_| String::from("sse read timeout"))?
                .map_err(super::support::err)?;
            if read == 0 {
                break;
            }
            let slice = chunk
                .get(..read)
                .ok_or_else(|| String::from("short sse slice"))?;
            buf.push_str(&String::from_utf8_lossy(slice));
            if !has_sent_ready && buf.contains("event: ready") {
                assert!(
                    buf.contains("200 OK"),
                    "subscriber {} missing 200 OK: {buf}",
                    spec.idx
                );
                assert!(
                    buf.contains("text/event-stream"),
                    "subscriber {} missing text/event-stream: {buf}",
                    spec.idx
                );
                has_sent_ready = true;
                spec.ready_tx
                    .send(spec.idx)
                    .await
                    .map_err(super::support::err)?;
            }
            if has_sent_ready && !has_sent_event && buf.contains("ci_fanout_tick_256") {
                has_sent_event = true;
                spec.received_tx
                    .send(spec.idx)
                    .await
                    .map_err(super::support::err)?;
            }
        }
        assert!(has_sent_ready, "subscriber {} never became ready", spec.idx);
        assert!(
            has_sent_event,
            "subscriber {} never received broadcast event",
            spec.idx
        );
        Ok(())
    })
}

#[test]
fn async_web_watch_hub_exceeds_legacy_64_stream_ceiling_and_drains() -> super::support::TestResult {
    super::support::run_async(async {
        let (_root, context, operator_token, _worker_token) =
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

        let (ready_tx, mut ready_rx) =
            tokio::sync::mpsc::channel::<usize>(CONCURRENT_SSE_SUBSCRIBERS);
        let (received_tx, mut received_rx) =
            tokio::sync::mpsc::channel::<usize>(CONCURRENT_SSE_SUBSCRIBERS);
        let mut handles = Vec::with_capacity(CONCURRENT_SSE_SUBSCRIBERS);

        for idx in 0..CONCURRENT_SSE_SUBSCRIBERS {
            let path = if idx < EVENTS_SUBSCRIBER_COUNT {
                "/api/events"
            } else {
                "/api/fleet/watch?format=sse"
            };
            handles.push(spawn_sse_subscriber(SubscriberSpec {
                idx,
                addr,
                token: operator_token.clone(),
                path,
                ready_tx: ready_tx.clone(),
                received_tx: received_tx.clone(),
            }));
        }

        for _ in 0..CONCURRENT_SSE_SUBSCRIBERS {
            let _idx = tokio::time::timeout(super::support::IO_DEADLINE, ready_rx.recv())
                .await
                .map_err(super::support::err)?
                .ok_or_else(|| String::from("ready channel closed"))?;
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
            let _idx = tokio::time::timeout(super::support::IO_DEADLINE, received_rx.recv())
                .await
                .map_err(super::support::err)?
                .ok_or_else(|| String::from("received channel closed"))?;
        }

        // Graceful shutdown must close all 256 live SSE streams and drain cleanly.
        assert!(server.shutdown().await.is_ok());
        for handle in handles {
            handle.await.map_err(super::support::err)??;
        }
        Ok(())
    })
}

async fn assert_preview_assets_and_budget(
    addr: std::net::SocketAddr,
    cap_prefix: &str,
    identity: &str,
) -> super::support::TestResult {
    // Positive: capability-scoped index.html and descriptor.json succeed.
    let (status, head, body) = super::support::send_http(
        addr,
        &format!(
            "GET {cap_prefix}index.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await?;
    assert_eq!(status, 200);
    assert!(head.contains("text/html"), "expected HTML header: {head}");
    assert!(!body.is_empty());

    let (status, _head, body) = super::support::send_http(
        addr,
        &format!(
            "GET {cap_prefix}descriptor.json HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await?;
    assert_eq!(status, 200);
    let descriptor: serde_json::Value = serde_json::from_str(&body).map_err(super::support::err)?;
    assert_eq!(
        descriptor
            .get("identity")
            .and_then(serde_json::Value::as_str),
        Some(identity)
    );

    // Positive + Negative: browser-session budget permits 2 starts, rejects 3rd with 429.
    for attempt in 0..3 {
        let (status, _head, _body) = super::support::send_http(
            addr,
            &format!(
                "GET {cap_prefix}engine/frame.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await?;
        let expected = if attempt < 2 { 200 } else { 429 };
        assert_eq!(status, expected, "frame start attempt {attempt}");
    }
    Ok(())
}

async fn assert_preview_rejections(
    addr: std::net::SocketAddr,
    cap_prefix: &str,
) -> super::support::TestResult {
    // Negative: wrong capability prefix -> 404.
    let (status, _head, _body) = super::support::send_http(
        addr,
        &format!(
            "GET /wrong/prefix/index.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await?;
    assert_eq!(status, 404);

    // Negative: unsupported method -> 405.
    let (status, _head, _body) = super::support::send_http(
        addr,
        &format!(
            "DELETE {cap_prefix}index.html HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"
        ),
    )
    .await?;
    assert_eq!(status, 405);

    // Negative: slowloris on preview listener -> 408.
    let mut slow = tokio::net::TcpStream::connect(addr)
        .await
        .map_err(super::support::err)?;
    slow.write_all(format!("GET {cap_prefix}index.html HTTP/1.1\r\nHost: {addr}").as_bytes())
        .await
        .map_err(super::support::err)?;
    let mut slow_resp = Vec::new();
    let _read = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        slow.read_to_end(&mut slow_resp),
    )
    .await
    .map_err(|_| String::from("preview slowloris timeout"))?
    .map_err(super::support::err)?;
    let (status, _head, _body) = super::support::parse_http_response(&slow_resp)?;
    assert_eq!(status, 408);

    // Negative: oversized body -> 413.
    let big_body = "y".repeat(256);
    let (status, _head, _body) = super::support::send_http(
        addr,
        &format!(
            "POST {cap_prefix}observation HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{big_body}",
            big_body.len()
        ),
    )
    .await?;
    assert_eq!(status, 413);
    Ok(())
}

#[test]
fn async_preview_serves_capability_assets_enforces_bounds_and_drains() -> super::support::TestResult
{
    super::support::run_async(async {
        let identity = "a".repeat(64);
        let preview = kiln_web_service::preview::service::PreviewServer::static_loopback(
            identity.clone(),
            300,
        )
        .map_err(super::support::err)?;
        let server = kiln_web_service::preview::service::serve_preview_async(
            preview,
            super::support::tight_limits(),
        )
        .await
        .map_err(super::support::err)?;
        let addr = server.local_addr();
        let launch_url = server.launch_url().to_owned();
        let cap_prefix = launch_url
            .strip_prefix(&format!("http://{addr}"))
            .and_then(|path| path.strip_suffix("index.html"))
            .ok_or_else(|| String::from("missing capability prefix"))?
            .to_owned();

        assert_preview_assets_and_budget(addr, &cap_prefix, &identity).await?;
        assert_preview_rejections(addr, &cap_prefix).await?;

        assert!(server.shutdown().await.is_ok());
        Ok(())
    })
}
