use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kiln_console_bff::{
    BffError, CairnServicePort, ConsoleBff, FleetWatchPort, ReviewServicePort, StaticTokenAuth,
    WatchEventFrame, serve_bff,
};
use kiln_http_shell::async_server::AsyncHttpLimits;
use kiln_http_shell::watch_hub::{WatchHub, WatchHubConfig};
use kiln_review_service::support::{ApiResponse, Role, json_response};
use kiln_ui_core::fleet_snapshot::{WatchBatch, WatchDelta};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const IO_DEADLINE: Duration = Duration::from_secs(5);

fn checked<T, E: std::fmt::Debug>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|err| unreachable!("test fixture failed: {err:?}"))
}

fn present<T>(value: Option<T>) -> T {
    value.unwrap_or_else(|| unreachable!("test fixture value missing"))
}

struct MockReview;

impl ReviewServicePort for MockReview {
    fn review_request(
        &self,
        method: &str,
        target: &str,
        _body: &[u8],
        role: Role,
        principal: &str,
        _now_ms: i64,
    ) -> ApiResponse {
        checked(json_response(
            200,
            json!({
                "domain": "review",
                "method": method,
                "target": target,
                "role": role,
                "principal": principal,
            }),
        ))
    }

    fn receipts_request(
        &self,
        method: &str,
        target: &str,
        _body: &[u8],
        role: Role,
    ) -> ApiResponse {
        checked(json_response(
            200,
            json!({
                "domain": "receipts",
                "method": method,
                "target": target,
                "role": role,
            }),
        ))
    }
}

struct MockCairn;

impl CairnServicePort for MockCairn {
    fn cairn_workspace_request(&self, method: &str, target: &str, role: Role) -> ApiResponse {
        checked(json_response(
            200,
            json!({
                "domain": "cairn_workspace",
                "method": method,
                "target": target,
                "role": role,
            }),
        ))
    }

    fn cairn_authoring_request(
        &self,
        method: &str,
        target: &str,
        _body: &[u8],
        role: Role,
    ) -> ApiResponse {
        checked(json_response(
            200,
            json!({
                "domain": "cairn_authoring",
                "method": method,
                "target": target,
                "role": role,
            }),
        ))
    }

    fn work_request(
        &self,
        method: &str,
        target: &str,
        _body: &[u8],
        role: Role,
        principal: &str,
    ) -> ApiResponse {
        checked(json_response(
            200,
            json!({
                "domain": "work",
                "method": method,
                "target": target,
                "role": role,
                "principal": principal,
            }),
        ))
    }
}

struct MockFleet {
    hub: WatchHub<WatchEventFrame>,
    min_retained_rv: u64,
    deltas: Mutex<Vec<WatchDelta>>,
}

impl MockFleet {
    fn new(max_subscribers: usize, broadcast_capacity: usize, min_retained_rv: u64) -> Self {
        Self {
            hub: WatchHub::with_config(WatchHubConfig {
                max_subscribers,
                broadcast_capacity,
            }),
            min_retained_rv,
            deltas: Mutex::new(vec![
                WatchDelta {
                    rv: 10,
                    kind: "Modified".into(),
                    resource: "machines".into(),
                    key: "aspen3".into(),
                },
                WatchDelta {
                    rv: 11,
                    kind: "Added".into(),
                    resource: "claims".into(),
                    key: "claim-11".into(),
                },
            ]),
        }
    }
}

impl FleetWatchPort for MockFleet {
    fn snapshot_json(&self) -> Result<Value, BffError> {
        Ok(json!({
            "schema": "kiln.cockpit-snapshot.v1",
            "head_rv": 11,
            "machines": [{"name": "aspen3", "ready": true}],
        }))
    }

    fn watch_since(&self, since_rv: u64) -> Result<WatchBatch, BffError> {
        if since_rv > 0 && since_rv < self.min_retained_rv {
            return Ok(WatchBatch {
                head_rv: 11,
                events: Vec::new(),
                resync_required: true,
            });
        }
        let deltas = self
            .deltas
            .lock()
            .map_err(|_| BffError::new(500, "fleet_lock_poisoned", "lock failed"))?;
        let events = deltas
            .iter()
            .filter(|delta| delta.rv > since_rv)
            .cloned()
            .collect();
        Ok(WatchBatch {
            head_rv: 11,
            events,
            resync_required: false,
        })
    }

    fn hub(&self) -> &WatchHub<WatchEventFrame> {
        &self.hub
    }
}

fn build_bff(
    fleet: Arc<MockFleet>,
) -> (Arc<ConsoleBff>, Arc<MockFleet>, String, String, String) {
    let operator_token = "op-token-0123456789abcdef0123456789abcdef".to_owned();
    let viewer_token = "vw-token-0123456789abcdef0123456789abcdef".to_owned();
    let worker_token = "wk-token-0123456789abcdef0123456789abcdef".to_owned();
    let auth = Arc::new(StaticTokenAuth::new(
        operator_token.clone(),
        Some(viewer_token.clone()),
        Some(worker_token.clone()),
    ));
    let bff = Arc::new(ConsoleBff::new(
        auth,
        Arc::new(MockReview),
        Arc::new(MockCairn),
        Arc::clone(&fleet) as Arc<dyn FleetWatchPort>,
    ));
    (bff, fleet, operator_token, viewer_token, worker_token)
}

async fn send_http(addr: SocketAddr, request: &str) -> (u16, String, String) {
    let mut stream = checked(
        tokio::time::timeout(IO_DEADLINE, TcpStream::connect(addr))
            .await
            .map_err(|_| "connect timeout")
            .and_then(|res| res.map_err(|_| "connect err")),
    );
    checked(
        tokio::time::timeout(IO_DEADLINE, stream.write_all(request.as_bytes()))
            .await
            .map_err(|_| "write timeout")
            .and_then(|res| res.map_err(|_| "write err")),
    );
    let mut raw = Vec::new();
    checked(
        tokio::time::timeout(IO_DEADLINE, stream.read_to_end(&mut raw))
            .await
            .map_err(|_| "read timeout")
            .and_then(|res| res.map_err(|_| "read err")),
    );
    let split = present(raw.windows(4).position(|window| window == b"\r\n\r\n"));
    let head = String::from_utf8_lossy(present(raw.get(..split))).into_owned();
    let body = String::from_utf8_lossy(present(raw.get(split + 4..))).into_owned();
    let status = present(
        head.lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|code| code.parse::<u16>().ok()),
    );
    (status, head, body)
}

async fn read_until_contains(stream: &mut TcpStream, needle: &str) -> String {
    let mut buf = Vec::new();
    let deadline = tokio::time::Instant::now() + IO_DEADLINE;
    let mut chunk = [0_u8; 1024];
    loop {
        let text = String::from_utf8_lossy(&buf);
        if text.contains(needle) {
            return text.into_owned();
        }
        let now = tokio::time::Instant::now();
        let remaining = deadline.saturating_duration_since(now);
        assert!(
            !remaining.is_zero(),
            "timed out waiting for `{needle}` in SSE stream; got: {text}"
        );
        let read = checked(
            tokio::time::timeout(remaining, stream.read(&mut chunk))
                .await
                .map_err(|_| "sse read timeout")
                .and_then(|res| res.map_err(|_| "sse read error")),
        );
        assert!(read > 0, "SSE stream closed before yielding `{needle}`; got: {text}");
        buf.extend_from_slice(present(chunk.get(..read)));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bff_routes_domain_ports_and_rejects_unauthorized_and_worker_roles() {
    let fleet = Arc::new(MockFleet::new(64, 64, 5));
    let (bff, _fleet, op_tok, vw_tok, wk_tok) = build_bff(fleet);
    let addr: SocketAddr = checked("127.0.0.1:0".parse());
    let server = checked(serve_bff(addr, bff, AsyncHttpLimits::default()).await);
    let bound = server.local_addr();

    // Positive: public /healthz
    let (status, _, body) = send_http(
        bound,
        "GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 200);
    assert!(body.contains("\"ok\":true"));

    // Negative: unauthenticated snapshot & watch return 401
    let (status, _, body) = send_http(
        bound,
        "GET /v1/snapshot HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401);
    assert!(body.contains("unauthorized"));

    let (status, _, _) = send_http(
        bound,
        "GET /v1/watch?since=0 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer wrong\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(status, 401);

    // Negative: worker role rejected on /v1/watch and /api/events with 403
    let (status, _, body) = send_http(
        bound,
        &format!("GET /api/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {wk_tok}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 403);
    assert!(body.contains("events_forbidden"));

    let (status, _, body) = send_http(
        bound,
        &format!("GET /v1/watch?since=10 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {wk_tok}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 403);
    assert!(body.contains("watch_forbidden"));

    // Negative: malformed watch query & stale RV (410 Gone)
    let (status, _, body) = send_http(
        bound,
        &format!("GET /v1/watch?since=notanint HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {vw_tok}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 400);
    assert!(body.contains("watch_since_invalid"));

    let (status, _, body) = send_http(
        bound,
        &format!("GET /v1/watch?since=2 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {vw_tok}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 410);
    assert!(body.contains("watch_resync_required"));

    // Positive: JSON watch delta batch & domain port routing
    let (status, _, body) = send_http(
        bound,
        &format!("GET /v1/watch?since=10 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {vw_tok}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 200);
    let parsed: Value = checked(serde_json::from_str(&body));
    assert_eq!(parsed.get("head_rv").and_then(Value::as_u64), Some(11));
    assert_eq!(
        parsed.get("events").and_then(Value::as_array).map(Vec::len),
        Some(1)
    );

    for (path, expected_domain) in [
        ("/api/code-review/changes", "review"),
        ("/api/reviews", "receipts"),
        ("/api/implementation/cairn", "cairn_workspace"),
        ("/api/implementation/cairn/authoring", "cairn_authoring"),
        ("/api/work", "work"),
    ] {
        let (status, _, body) = send_http(
            bound,
            &format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {op_tok}\r\nConnection: close\r\n\r\n"),
        )
        .await;
        assert_eq!(status, 200, "path={path} body={body}");
        assert!(body.contains(expected_domain), "path={path} body={body}");
    }

    checked(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bff_fans_out_sse_deltas_on_api_events_and_v1_watch_sse() {
    let fleet = Arc::new(MockFleet::new(64, 64, 5));
    let (bff, fleet_handle, op_tok, vw_tok, _) = build_bff(fleet);
    let addr: SocketAddr = checked("127.0.0.1:0".parse());
    let server = checked(serve_bff(addr, bff, AsyncHttpLimits::default()).await);
    let bound = server.local_addr();

    // Subscriber 1 on /api/events
    let mut ev_stream = checked(TcpStream::connect(bound).await);
    checked(
        ev_stream
            .write_all(
                format!("GET /api/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {op_tok}\r\n\r\n")
                    .as_bytes(),
            )
            .await,
    );
    let ev_head = read_until_contains(&mut ev_stream, "event: ready").await;
    assert!(ev_head.contains("text/event-stream"));

    // Subscriber 2 on /v1/watch?since=10&stream=sse (receives replay rv=11 immediately)
    let mut watch_stream = checked(TcpStream::connect(bound).await);
    checked(
        watch_stream
            .write_all(
                format!("GET /v1/watch?since=10&stream=sse HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {vw_tok}\r\n\r\n")
                    .as_bytes(),
            )
            .await,
    );
    let watch_replay = read_until_contains(&mut watch_stream, "claim-11").await;
    assert!(watch_replay.contains("event: delta"));

    // Publish a live delta and verify both subscribers receive it
    let delivered = fleet_handle.hub().publish(WatchEventFrame::from_delta(WatchDelta {
        rv: 12,
        kind: "Modified".into(),
        resource: "work".into(),
        key: "item-12".into(),
    }));
    assert_eq!(delivered, 2);

    let ev_live = read_until_contains(&mut ev_stream, "item-12").await;
    let watch_live = read_until_contains(&mut watch_stream, "item-12").await;
    assert!(ev_live.contains("\"rv\":12"));
    assert!(watch_live.contains("\"rv\":12"));

    drop(ev_stream);
    drop(watch_stream);
    checked(server.shutdown().await);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bff_enforces_slowloris_header_bounds_and_watch_hub_saturation() {
    let fleet = Arc::new(MockFleet::new(1, 16, 5));
    let (bff, _, op_tok, _, _) = build_bff(fleet);
    let limits = AsyncHttpLimits {
        header_read_timeout: Duration::from_millis(120),
        max_header_bytes: 1_024,
        max_body_bytes: 512,
        ..AsyncHttpLimits::default()
    };
    let addr: SocketAddr = checked("127.0.0.1:0".parse());
    let server = checked(serve_bff(addr, bff, limits).await);
    let bound = server.local_addr();

    // Negative: slowloris stalled partial headers -> 408 Request Timeout
    let mut slow = checked(TcpStream::connect(bound).await);
    checked(slow.write_all(b"GET /healthz HTTP/1.1\r\nHost: local").await);
    let mut slow_resp = Vec::new();
    checked(
        tokio::time::timeout(Duration::from_secs(2), slow.read_to_end(&mut slow_resp))
            .await
            .map_err(|_| "slowloris timeout")
            .and_then(|res| res.map_err(|_| "slowloris read err")),
    );
    let slow_text = String::from_utf8_lossy(&slow_resp);
    assert!(slow_text.contains("408"), "expected 408, got: {slow_text}");

    // Negative: oversized headers -> 431
    let big_header = "X-Pad: ".to_owned() + &"a".repeat(2_048);
    let (status, _, _) = send_http(
        bound,
        &format!("GET /healthz HTTP/1.1\r\nHost: localhost\r\n{big_header}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 431);

    // Negative: WatchHub saturation (max_subscribers = 1) -> second subscriber gets 503
    let mut first = checked(TcpStream::connect(bound).await);
    checked(
        first
            .write_all(
                format!("GET /api/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {op_tok}\r\n\r\n")
                    .as_bytes(),
            )
            .await,
    );
    let _ = read_until_contains(&mut first, "event: ready").await;

    let (status, _, body) = send_http(
        bound,
        &format!("GET /api/events HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {op_tok}\r\nConnection: close\r\n\r\n"),
    )
    .await;
    assert_eq!(status, 503);
    assert!(body.contains("watch_hub_saturated"));

    drop(first);
    checked(server.shutdown().await);
}
