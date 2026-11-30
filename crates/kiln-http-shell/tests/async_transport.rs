//! Positive and negative integration tests for the async HTTP/1.1 + HTTP/2
//! transport shell, `WatchHub`, and `BlockingPool`.

#![cfg(feature = "async-server")]
#![forbid(unsafe_code)]

use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use http::Request;
use http_body_util::{BodyExt, Empty, Full};
use hyper::client::conn::{http1, http2};
use hyper_util::rt::{TokioExecutor, TokioIo};
use kiln_http_shell::async_server::{
    AsyncHttpLimits, AsyncHttpResponse, SseStreamHandle, serve_async,
};
use kiln_http_shell::blocking_pool::{
    BlockingPool, BlockingPoolConfig, MAX_WRITERS, PoolError, SlotKind,
};
use kiln_http_shell::watch_hub::{
    MAX_CONCURRENT_WATCH_STREAMS, WatchHub, WatchHubConfig, WatchItem, WatchSubscribeError,
    WatchTryRecvError,
};
use kiln_http_shell::{HttpRequest, HttpResponse};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

async fn bind_loopback() -> Result<TcpListener, Box<dyn Error + Send + Sync>> {
    let addr = SocketAddr::from(([127, 0, 0, 1], 0));
    Ok(TcpListener::bind(addr).await?)
}

async fn read_raw_response(stream: &mut TcpStream) -> Result<String, Box<dyn Error + Send + Sync>> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 1024];
    loop {
        match tokio::time::timeout(Duration::from_secs(2), stream.read(&mut chunk)).await {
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

#[tokio::test]
async fn http1_keepalive_and_concurrent_requests() -> TestResult {
    let listener = bind_loopback().await?;
    let handle = serve_async(
        listener,
        AsyncHttpLimits::default(),
        |req: HttpRequest, _peer: SocketAddr| async move {
            let body_text = String::from_utf8(req.body).unwrap_or_default();
            HttpResponse::json(
                200,
                serde_json::json!({
                    "method": req.method,
                    "path": req.path,
                    "query": req.query,
                    "auth": req.authorization,
                    "keep_alive": req.keep_alive,
                    "body": body_text,
                }),
            )
        },
    )
    .await?;
    let addr = handle.local_addr();

    // Two sequential keep-alive requests on one HTTP/1.1 connection.
    let stream = TokioIo::new(TcpStream::connect(addr).await?);
    let (mut sender, conn) = http1::handshake(stream).await?;
    let conn_task = tokio::spawn(conn);

    sender.ready().await?;
    let req1 = Request::builder()
        .method("GET")
        .uri("/v1/health?mode=fast")
        .header("host", "localhost")
        .header("authorization", "  Bearer tok-alpha  ")
        .body(Full::new(Bytes::new()))?;
    let resp1 = sender.send_request(req1).await?;
    assert_eq!(resp1.status().as_u16(), 200);
    let body1 = resp1.into_body().collect().await?.to_bytes();
    let json1: serde_json::Value = serde_json::from_slice(&body1)?;
    assert_eq!(
        json1.get("path").and_then(serde_json::Value::as_str),
        Some("/v1/health")
    );
    assert_eq!(
        json1.get("query").and_then(serde_json::Value::as_str),
        Some("mode=fast")
    );
    assert_eq!(
        json1.get("auth").and_then(serde_json::Value::as_str),
        Some("Bearer tok-alpha")
    );
    assert_eq!(
        json1.get("keep_alive").and_then(serde_json::Value::as_bool),
        Some(true)
    );

    sender.ready().await?;
    let req2 = Request::builder()
        .method("POST")
        .uri("/v1/claims")
        .header("host", "localhost")
        .header("connection", "close")
        .body(Full::new(Bytes::from_static(b"hello-kiln")))?;
    let resp2 = sender.send_request(req2).await?;
    assert_eq!(resp2.status().as_u16(), 200);
    let body2 = resp2.into_body().collect().await?.to_bytes();
    let json2: serde_json::Value = serde_json::from_slice(&body2)?;
    assert_eq!(
        json2.get("body").and_then(serde_json::Value::as_str),
        Some("hello-kiln")
    );
    assert_eq!(
        json2.get("keep_alive").and_then(serde_json::Value::as_bool),
        Some(false)
    );

    drop(sender);
    let _ = conn_task.await;

    // Concurrent independent HTTP/1.1 clients in parallel.
    let mut parallel = Vec::new();
    for idx in 0_usize..16 {
        parallel.push(tokio::spawn(async move {
            let io = TokioIo::new(TcpStream::connect(addr).await?);
            let (mut s, c) = http1::handshake(io).await?;
            let ct = tokio::spawn(c);
            s.ready().await?;
            let r = Request::builder()
                .method("GET")
                .uri(format!("/v1/ping/{idx}"))
                .header("host", "localhost")
                .header("connection", "close")
                .body(Empty::<Bytes>::new())?;
            let resp = s.send_request(r).await?;
            let status = resp.status().as_u16();
            let body = resp.into_body().collect().await?.to_bytes();
            drop(s);
            let _ = ct.await;
            Ok::<(u16, Bytes), Box<dyn Error + Send + Sync>>((status, body))
        }));
    }
    for (idx, jh) in parallel.into_iter().enumerate() {
        let (status, body) = jh.await??;
        assert_eq!(status, 200);
        let parsed: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(
            parsed.get("path").and_then(serde_json::Value::as_str),
            Some(format!("/v1/ping/{idx}").as_str())
        );
    }

    handle.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn http2_multiplexed_concurrent_streams() -> TestResult {
    let listener = bind_loopback().await?;
    let handle = serve_async(
        listener,
        AsyncHttpLimits::default(),
        |req: HttpRequest, _peer: SocketAddr| async move {
            HttpResponse::json(
                200,
                serde_json::json!({
                    "method": req.method,
                    "path": req.path,
                    "query": req.query,
                    "len": req.body.len(),
                }),
            )
        },
    )
    .await?;
    let addr = handle.local_addr();

    let stream = TokioIo::new(TcpStream::connect(addr).await?);
    let (sender, conn) = http2::Builder::new(TokioExecutor::new())
        .handshake(stream)
        .await?;
    let conn_task = tokio::spawn(conn);

    let mut join_handles = Vec::new();
    for idx in 0_usize..32 {
        let mut s = sender.clone();
        join_handles.push(tokio::spawn(async move {
            let payload = format!("stream-payload-{idx}");
            let req = Request::builder()
                .method("POST")
                .uri(format!("http://localhost/v1/item/{idx}?seq={idx}"))
                .body(Full::new(Bytes::from(payload.clone())))?;
            s.ready().await?;
            let resp = s.send_request(req).await?;
            let status = resp.status().as_u16();
            let body = resp.into_body().collect().await?.to_bytes();
            let parsed: serde_json::Value = serde_json::from_slice(&body)?;
            Ok::<(u16, serde_json::Value, usize), Box<dyn Error + Send + Sync>>((
                status,
                parsed,
                payload.len(),
            ))
        }));
    }

    for (idx, jh) in join_handles.into_iter().enumerate() {
        let (status, parsed, expected_len) = jh.await??;
        assert_eq!(status, 200);
        assert_eq!(
            parsed.get("path").and_then(serde_json::Value::as_str),
            Some(format!("/v1/item/{idx}").as_str())
        );
        assert_eq!(
            parsed.get("query").and_then(serde_json::Value::as_str),
            Some(format!("seq={idx}").as_str())
        );
        assert_eq!(
            parsed.get("len").and_then(serde_json::Value::as_u64),
            u64::try_from(expected_len).ok()
        );
    }

    drop(sender);
    let _ = conn_task.await;
    handle.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn slowloris_header_timeout_returns_408_without_blocking_healthy_clients() -> TestResult {
    let listener = bind_loopback().await?;
    let limits = AsyncHttpLimits {
        header_read_timeout: Duration::from_millis(120),
        ..AsyncHttpLimits::default()
    };
    let handle = serve_async(listener, limits, |_req, _peer| async {
        HttpResponse::json(200, serde_json::json!({ "ok": true }))
    })
    .await?;
    let addr = handle.local_addr();

    // Slowloris peer 1: sends partial HTTP/1.1 header and stalls.
    let mut slow_partial = TcpStream::connect(addr).await?;
    slow_partial
        .write_all(b"GET /slow HTTP/1.1\r\nHost: localhost\r\nX-Slow: still-coming")
        .await?;

    // Slowloris peer 2: connects and sends zero bytes.
    let mut slow_silent = TcpStream::connect(addr).await?;

    // Healthy client succeeds immediately while slowloris peers are stalled.
    let healthy_io = TokioIo::new(TcpStream::connect(addr).await?);
    let (mut sender, conn) = http1::handshake(healthy_io).await?;
    let conn_task = tokio::spawn(conn);
    let req = Request::builder()
        .method("GET")
        .uri("/v1/health")
        .header("host", "localhost")
        .header("connection", "close")
        .body(Empty::<Bytes>::new())?;
    let resp = sender.send_request(req).await?;
    assert_eq!(resp.status().as_u16(), 200);
    drop(sender);
    let _ = conn_task.await;

    // Both stalled connections fail closed with HTTP 408 Request Timeout.
    let partial_wire = read_raw_response(&mut slow_partial).await?;
    assert!(
        partial_wire.starts_with("HTTP/1.1 408 Request Timeout\r\n"),
        "expected 408 for partial slowloris, got: {partial_wire}"
    );
    assert!(
        partial_wire.contains("http_request_timeout"),
        "expected timeout error code, got: {partial_wire}"
    );

    let silent_wire = read_raw_response(&mut slow_silent).await?;
    assert!(
        silent_wire.starts_with("HTTP/1.1 408 Request Timeout\r\n"),
        "expected 408 for silent slowloris, got: {silent_wire}"
    );

    handle.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn oversized_headers_return_431() -> TestResult {
    let listener = bind_loopback().await?;
    let limits = AsyncHttpLimits {
        max_header_bytes: 256,
        ..AsyncHttpLimits::default()
    };
    let handle = serve_async(listener, limits, |_req, _peer| async {
        HttpResponse::json(200, serde_json::json!({ "ok": true }))
    })
    .await?;
    let addr = handle.local_addr();

    let mut stream = TcpStream::connect(addr).await?;
    let huge_header = "A".repeat(512);
    let wire_req =
        format!("GET /v1/health HTTP/1.1\r\nHost: localhost\r\nX-Big: {huge_header}\r\n\r\n");
    stream.write_all(wire_req.as_bytes()).await?;

    let wire_resp = read_raw_response(&mut stream).await?;
    assert!(
        wire_resp.starts_with("HTTP/1.1 431 Request Header Fields Too Large\r\n"),
        "expected 431 for oversized headers, got: {wire_resp}"
    );
    assert!(
        wire_resp.contains("http_headers_too_large"),
        "expected headers_too_large code, got: {wire_resp}"
    );

    handle.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn oversized_body_returns_413_for_http1_and_http2() -> TestResult {
    let listener = bind_loopback().await?;
    let limits = AsyncHttpLimits {
        max_body_bytes: 64,
        ..AsyncHttpLimits::default()
    };
    let handle = serve_async(listener, limits, |req, _peer| async move {
        HttpResponse::json(200, serde_json::json!({ "len": req.body.len() }))
    })
    .await?;
    let addr = handle.local_addr();

    // HTTP/1.1 valid small body succeeds.
    let h1_ok_io = TokioIo::new(TcpStream::connect(addr).await?);
    let (mut h1_ok, h1_ok_conn) = http1::handshake(h1_ok_io).await?;
    let h1_ok_task = tokio::spawn(h1_ok_conn);
    let small_req = Request::builder()
        .method("POST")
        .uri("/v1/upload")
        .header("host", "localhost")
        .header("connection", "close")
        .body(Full::new(Bytes::from(vec![b'x'; 32])))?;
    let small_resp = h1_ok.send_request(small_req).await?;
    assert_eq!(small_resp.status().as_u16(), 200);
    drop(h1_ok);
    let _ = h1_ok_task.await;

    // HTTP/1.1 oversized body returns 413.
    let h1_big_io = TokioIo::new(TcpStream::connect(addr).await?);
    let (mut h1_big, h1_big_conn) = http1::handshake(h1_big_io).await?;
    let h1_big_task = tokio::spawn(h1_big_conn);
    let big_req = Request::builder()
        .method("POST")
        .uri("/v1/upload")
        .header("host", "localhost")
        .header("connection", "close")
        .body(Full::new(Bytes::from(vec![b'y'; 128])))?;
    let big_resp = h1_big.send_request(big_req).await?;
    assert_eq!(big_resp.status().as_u16(), 413);
    let big_body = big_resp.into_body().collect().await?.to_bytes();
    let big_json: serde_json::Value = serde_json::from_slice(&big_body)?;
    assert_eq!(
        big_json.get("code").and_then(serde_json::Value::as_str),
        Some("http_payload_too_large")
    );
    drop(h1_big);
    let _ = h1_big_task.await;

    // HTTP/2 oversized body returns 413.
    let h2_io = TokioIo::new(TcpStream::connect(addr).await?);
    let (mut h2_sender, h2_conn) = http2::Builder::new(TokioExecutor::new())
        .handshake(h2_io)
        .await?;
    let h2_task = tokio::spawn(h2_conn);
    let h2_big_req = Request::builder()
        .method("POST")
        .uri("http://localhost/v1/upload")
        .body(Full::new(Bytes::from(vec![b'z'; 128])))?;
    let h2_big_resp = h2_sender.send_request(h2_big_req).await?;
    assert_eq!(h2_big_resp.status().as_u16(), 413);
    drop(h2_sender);
    let _ = h2_task.await;

    handle.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn connection_limit_rejects_excess_with_503() -> TestResult {
    let listener = bind_loopback().await?;
    let limits = AsyncHttpLimits {
        max_connections: 2,
        header_read_timeout: Duration::from_secs(5),
        ..AsyncHttpLimits::default()
    };
    let handle = serve_async(listener, limits, |_req, _peer| async {
        HttpResponse::json(200, serde_json::json!({ "ok": true }))
    })
    .await?;
    let addr = handle.local_addr();

    // Hold 2 admitted connections open.
    let held1 = TcpStream::connect(addr).await?;
    let held2 = TcpStream::connect(addr).await?;

    // Wait briefly until both connections are admitted by the accept loop.
    for _ in 0..40 {
        if handle.active_connections() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(handle.active_connections(), 2);

    // 3rd connection is refused immediately with 503 Service Unavailable.
    let mut rejected = TcpStream::connect(addr).await?;
    let reject_wire = read_raw_response(&mut rejected).await?;
    assert!(
        reject_wire.starts_with("HTTP/1.1 503 Service Unavailable\r\n"),
        "expected 503 when saturated, got: {reject_wire}"
    );
    assert!(
        reject_wire.contains("http_busy"),
        "expected http_busy code, got: {reject_wire}"
    );

    // Release held sockets; a fresh request succeeds.
    drop(held1);
    drop(held2);
    for _ in 0..40 {
        if handle.active_connections() == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let ok_io = TokioIo::new(TcpStream::connect(addr).await?);
    let (mut sender, conn) = http1::handshake(ok_io).await?;
    let conn_task = tokio::spawn(conn);
    let req = Request::builder()
        .method("GET")
        .uri("/v1/health")
        .header("host", "localhost")
        .header("connection", "close")
        .body(Empty::<Bytes>::new())?;
    let resp = sender.send_request(req).await?;
    assert_eq!(resp.status().as_u16(), 200);
    drop(sender);
    let _ = conn_task.await;

    handle.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn graceful_shutdown_drains_inflight_request_cleanly() -> TestResult {
    let listener = bind_loopback().await?;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let entered_for_handler = Arc::clone(&entered);
    let release_for_handler = Arc::clone(&release);

    let limits = AsyncHttpLimits {
        graceful_shutdown_timeout: Duration::from_secs(2),
        ..AsyncHttpLimits::default()
    };
    let handle = serve_async(listener, limits, move |_req, _peer| {
        let entered = Arc::clone(&entered_for_handler);
        let release = Arc::clone(&release_for_handler);
        async move {
            entered.notify_one();
            release.notified().await;
            HttpResponse::json(200, serde_json::json!({ "drained": true }))
        }
    })
    .await?;
    let addr = handle.local_addr();

    let client_task = tokio::spawn(async move {
        let io = TokioIo::new(TcpStream::connect(addr).await?);
        let (mut sender, conn) = http1::handshake(io).await?;
        let conn_task = tokio::spawn(conn);
        let req = Request::builder()
            .method("GET")
            .uri("/v1/drain")
            .header("host", "localhost")
            .body(Empty::<Bytes>::new())?;
        let resp = sender.send_request(req).await?;
        let status = resp.status().as_u16();
        let body = resp.into_body().collect().await?.to_bytes();
        drop(sender);
        let _ = conn_task.await;
        Ok::<(u16, Bytes), Box<dyn Error + Send + Sync>>((status, body))
    });

    // Wait until the handler is actively processing the in-flight request.
    entered.notified().await;

    // Trigger graceful shutdown while the request is still in flight.
    let shutdown_task = tokio::spawn(async move { handle.shutdown().await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !shutdown_task.is_finished(),
        "shutdown should wait for in-flight request to finish"
    );

    // Allow the handler to finish; both response and shutdown must succeed cleanly.
    release.notify_one();
    let (status, body) = client_task.await??;
    assert_eq!(status, 200);
    let parsed: serde_json::Value = serde_json::from_slice(&body)?;
    assert_eq!(
        parsed.get("drained").and_then(serde_json::Value::as_bool),
        Some(true)
    );

    shutdown_task.await??;
    Ok(())
}

#[tokio::test]
async fn sse_stream_delivers_incremental_frames() -> TestResult {
    let listener = bind_loopback().await?;
    let handle = serve_async(listener, AsyncHttpLimits::default(), |_req, _peer| async {
        let (tx, rx) = SseStreamHandle::channel(8);
        tokio::spawn(async move {
            let _ = tx.send_event(Some("watch"), r#"{"rv":1}"#).await;
            let _ = tx.send_event(Some("bookmark"), r#"{"rv":2}"#).await;
        });
        AsyncHttpResponse::SseStream(rx)
    })
    .await?;
    let addr = handle.local_addr();

    let io = TokioIo::new(TcpStream::connect(addr).await?);
    let (mut sender, conn) = http1::handshake(io).await?;
    let conn_task = tokio::spawn(conn);
    let req = Request::builder()
        .method("GET")
        .uri("/v1/watch")
        .header("host", "localhost")
        .header("connection", "close")
        .body(Empty::<Bytes>::new())?;
    let resp = sender.send_request(req).await?;
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        resp.headers()
            .get(http::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some("text/event-stream; charset=utf-8")
    );
    let body = resp.into_body().collect().await?.to_bytes();
    let text = String::from_utf8(body.to_vec())?;
    assert!(
        text.contains("event: watch\ndata: {\"rv\":1}\n\n"),
        "{text}"
    );
    assert!(
        text.contains("event: bookmark\ndata: {\"rv\":2}\n\n"),
        "{text}"
    );

    drop(sender);
    let _ = conn_task.await;
    handle.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn watch_hub_scales_past_10000_subscribers_and_enforces_saturation() -> TestResult {
    let hub: WatchHub<u64> = WatchHub::new();
    assert_eq!(hub.max_subscribers(), MAX_CONCURRENT_WATCH_STREAMS);
    assert!(hub.max_subscribers() >= 10_000);

    let mut subs = Vec::with_capacity(MAX_CONCURRENT_WATCH_STREAMS);
    // First subscriber uses replay-then-tail handoff.
    subs.push(hub.subscribe_with_replay([1_u64, 2_u64])?);
    for _ in 1..MAX_CONCURRENT_WATCH_STREAMS {
        subs.push(hub.subscribe()?);
    }
    assert_eq!(hub.active_subscribers(), MAX_CONCURRENT_WATCH_STREAMS);

    // One more subscriber beyond the limit is refused cleanly with 503.
    let overflow = hub.subscribe();
    assert_eq!(
        overflow.err(),
        Some(WatchSubscribeError::Saturated {
            active: MAX_CONCURRENT_WATCH_STREAMS,
            limit: MAX_CONCURRENT_WATCH_STREAMS,
        })
    );
    assert_eq!(
        WatchSubscribeError::Saturated {
            active: MAX_CONCURRENT_WATCH_STREAMS,
            limit: MAX_CONCURRENT_WATCH_STREAMS,
        }
        .http_status(),
        503
    );

    // Fan out one live event across all 10,240 subscribers.
    let notified = hub.publish(42_u64);
    assert_eq!(notified, MAX_CONCURRENT_WATCH_STREAMS);

    // Verify replay-then-tail ordering on subscriber 0.
    if let Some(first) = subs.first_mut() {
        assert_eq!(first.recv().await, Some(WatchItem::Event(1)));
        assert_eq!(first.recv().await, Some(WatchItem::Event(2)));
        assert_eq!(first.recv().await, Some(WatchItem::Event(42)));
    } else {
        return Err("missing first subscriber".into());
    }

    // Spot-check middle and tail subscribers received live event 42.
    if let Some(mid) = subs.get_mut(MAX_CONCURRENT_WATCH_STREAMS / 2) {
        assert_eq!(mid.recv().await, Some(WatchItem::Event(42)));
    } else {
        return Err("missing middle subscriber".into());
    }
    if let Some(last) = subs.last_mut() {
        assert_eq!(last.recv().await, Some(WatchItem::Event(42)));
    } else {
        return Err("missing last subscriber".into());
    }

    // Dropping all subscriptions restores active count to 0 via RAII guards.
    drop(subs);
    assert_eq!(hub.active_subscribers(), 0);

    // Fresh subscription succeeds after cleanup.
    let mut fresh = hub.subscribe()?;
    assert_eq!(hub.active_subscribers(), 1);
    assert_eq!(hub.publish(99), 1);
    assert_eq!(fresh.recv().await, Some(WatchItem::Event(99)));
    drop(fresh);
    assert_eq!(hub.active_subscribers(), 0);
    Ok(())
}

#[tokio::test]
async fn watch_hub_evicts_lagged_subscriber_while_healthy_continues() -> TestResult {
    let hub: WatchHub<u64> = WatchHub::with_config(WatchHubConfig {
        max_subscribers: 16,
        broadcast_capacity: 8,
    });

    let mut slow = hub.subscribe()?;
    let mut healthy = hub.subscribe()?;

    // Overflow the 8-slot ring while healthy keeps draining and slow stalls.
    for seq in 1_u64..=32 {
        assert_eq!(hub.publish(seq), 2);
        assert_eq!(healthy.recv().await, Some(WatchItem::Event(seq)));
    }

    // Slow subscriber receives explicit ResyncRequired and is evicted.
    let lag_item = slow.recv().await;
    match lag_item {
        Some(WatchItem::ResyncRequired { lagged_count }) => {
            assert!(
                lagged_count >= 24,
                "expected at least 24 lagged events, got {lagged_count}"
            );
        }
        other => {
            return Err(format!("expected ResyncRequired, got {other:?}").into());
        }
    }
    assert!(slow.is_evicted());
    assert_eq!(slow.recv().await, None);
    assert_eq!(slow.try_recv(), Err(WatchTryRecvError::Closed));

    // Healthy subscriber continues receiving subsequent events uninterrupted.
    let _ = hub.publish(33);
    assert_eq!(healthy.recv().await, Some(WatchItem::Event(33)));

    // Closing the hub rejects new subscribers cleanly.
    hub.close();
    assert_eq!(hub.subscribe().err(), Some(WatchSubscribeError::Closed));
    Ok(())
}

#[tokio::test]
async fn blocking_pool_serializes_writers_and_fails_closed_on_saturation() -> TestResult {
    let pool = BlockingPool::with_config(BlockingPoolConfig {
        reader_permits: 2,
        writer_permits: 8, // Must clamp to MAX_WRITERS == 1.
        acquire_timeout: Duration::from_secs(2),
    });
    assert_eq!(pool.reader_capacity(), 2);
    assert_eq!(pool.writer_capacity(), MAX_WRITERS);

    // Concurrent writes must serialize strictly (max 1 in flight).
    let in_flight = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut writers = Vec::new();
    for idx in 0_usize..6 {
        let p = pool.clone();
        let active = Arc::clone(&in_flight);
        let max_seen = Arc::clone(&peak);
        writers.push(tokio::spawn(async move {
            p.write(move || {
                let current = active.fetch_add(1, Ordering::AcqRel) + 1;
                max_seen.fetch_max(current, Ordering::AcqRel);
                std::thread::sleep(Duration::from_millis(15));
                active.fetch_sub(1, Ordering::AcqRel);
                idx
            })
            .await
        }));
    }

    let mut completed = Vec::new();
    for jh in writers {
        completed.push(jh.await??);
    }
    assert_eq!(completed.len(), 6);
    assert_eq!(
        peak.load(Ordering::Acquire),
        1,
        "writers must serialize strictly through MAX_WRITERS = 1"
    );

    // Reader saturation fails closed with 503 after acquire_timeout.
    let tight_pool = BlockingPool::with_config(BlockingPoolConfig {
        reader_permits: 2,
        writer_permits: 1,
        acquire_timeout: Duration::from_millis(80),
    });
    let permit_a = tight_pool.acquire_reader().await?;
    let permit_b = tight_pool.acquire_reader().await?;
    assert_eq!(permit_a.kind(), SlotKind::Reader);
    assert_eq!(permit_b.kind(), SlotKind::Reader);
    assert_eq!(tight_pool.available_readers(), 0);

    let saturated = tight_pool.read(|| 42_u64).await;
    match saturated {
        Err(ref err @ PoolError::Saturated { kind, .. }) => {
            assert_eq!(kind, SlotKind::Reader);
            assert_eq!(err.http_status(), 503);
            assert_eq!(err.into_http_response().status, 503);
        }
        other => {
            return Err(format!("expected PoolError::Saturated, got {other:?}").into());
        }
    }

    // Releasing one permit restores reader admission immediately.
    drop(permit_a);
    let value = tight_pool.read(|| 42_u64).await?;
    assert_eq!(value, 42);
    drop(permit_b);

    // Join error maps to 500; closed pool maps to 503.
    let join_err = PoolError::Join("simulated worker failure".to_owned());
    assert_eq!(join_err.http_status(), 500);
    assert_eq!(join_err.into_http_response().status, 500);

    tight_pool.close();
    let closed = tight_pool.write(|| 1_u64).await;
    assert_eq!(closed, Err(PoolError::Closed));
    assert_eq!(PoolError::Closed.http_status(), 503);
    Ok(())
}
