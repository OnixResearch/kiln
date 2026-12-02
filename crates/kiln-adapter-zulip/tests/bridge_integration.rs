//! End-to-end integration tests for `kiln-adapter-zulip` and the
//! `kiln-zulip-bridge` binary against real loopback mock Zulip and Kiln Fleet
//! HTTP servers.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use kiln_adapter_zulip::{
    CoordinationEvent, InMemoryMessagingPort, KilnFleetHttpClient, KilnFleetTransport,
    LimitsConfig, RetryPolicyConfig, StreamRoutingConfig, TopicFormattingConfig, WatchPollOutcome,
    ZULIP_CONFIG_SCHEMA, ZulipAdapterConfig, ZulipBridge, ZulipError, ZulipHttpClient,
    ZulipTransport, load_secret_file,
};
use kiln_provider_api::PortFailure;
use kiln_provider_api::messaging::{
    ChannelRef, InboundMessage, MESSAGING_PORT_CONTRACT_VERSION_V1, MessageCursor,
    MessagingCapabilities, MessagingPort, OutboundMessage, PollBatch, ThreadKey,
};
use kiln_types::{BoundedText, ExternalRef};
use serde_json::{Value, json};
use tempfile::TempDir;

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: String,
}

#[derive(Clone, Debug)]
struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl MockResponse {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: value.to_string(),
        }
    }

    fn raw(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "text/plain".to_owned())],
            body: body.into(),
        }
    }

    fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

type HandlerFn = Box<dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync>;

struct MockHttpServer {
    addr: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockHttpServer {
    fn start(handler: HandlerFn) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
        listener
            .set_nonblocking(true)
            .unwrap_or_else(|_| unreachable!());
        let addr = format!(
            "http://{}",
            listener.local_addr().unwrap_or_else(|_| unreachable!())
        );
        let requests = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));

        let req_log = Arc::clone(&requests);
        let stop = Arc::clone(&shutdown);
        let handle = thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        if let Some(req) = read_http_request(&mut stream) {
                            if let Ok(mut guard) = req_log.lock() {
                                guard.push(req.clone());
                            }
                            let resp = handler(&req);
                            let _ = write_http_response(&mut stream, &resp);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            requests,
            shutdown,
            handle: Some(handle),
        }
    }

    fn url(&self) -> &str {
        &self.addr
    }

    fn recorded(&self) -> Vec<RecordedRequest> {
        self.requests.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let mut header_end = None;
    let mut content_length: usize = 0;

    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
        if header_end.is_none()
            && let Some(pos) = find_subslice(&buf, b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let head_text = String::from_utf8_lossy(buf.get(..pos).unwrap_or(&[]));
            for line in head_text.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && buf.len() >= end.saturating_add(content_length)
        {
            break;
        }
    }

    let end = header_end?;
    let head = String::from_utf8_lossy(buf.get(..end).unwrap_or(&[]));
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let body_slice = buf
        .get(end..end.saturating_add(content_length).min(buf.len()))
        .unwrap_or(&[]);
    let body = String::from_utf8_lossy(body_slice).into_owned();
    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn write_http_response(stream: &mut TcpStream, resp: &MockResponse) -> std::io::Result<()> {
    let reason = match resp.status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        410 => "Gone",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut out = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        resp.body.len()
    );
    for (k, v) in &resp.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes())?;
    stream.write_all(resp.body.as_bytes())?;
    stream.flush()
}

fn write_temp_secret(dir: &TempDir, name: &str, contents: &str) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, contents).unwrap_or_else(|_| unreachable!());
    path
}

fn build_local_config(site_url: &str, key_file: PathBuf) -> ZulipAdapterConfig {
    ZulipAdapterConfig {
        schema: ZULIP_CONFIG_SCHEMA.to_owned(),
        enabled: true,
        site_url: site_url.to_owned(),
        allow_insecure_local_http: true,
        bot_email: "kiln-bot@onix.dev".to_owned(),
        api_key_file: key_file,
        streams: StreamRoutingConfig::default(),
        topics: TopicFormattingConfig::default(),
        allowed_senders: BTreeSet::from(["alice@onix.dev".to_owned()]),
        admin_senders: BTreeSet::from(["britton@onix.dev".to_owned()]),
        command_prefix: "/kiln".to_owned(),
        mention_trigger: "@kiln".to_owned(),
        limits: LimitsConfig {
            request_timeout_ms: 5_000,
            long_poll_timeout_ms: 5_000,
            watch_wait_ms: 500,
            ..LimitsConfig::default()
        },
        retry: RetryPolicyConfig {
            max_retries: 2,
            base_backoff_ms: 15,
            max_backoff_ms: 100,
            respect_retry_after: true,
        },
    }
}

fn decode_form_pairs(body: &str) -> BTreeMap<String, String> {
    url::form_urlencoded::parse(body.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[test]
fn event_queue_recovers_from_bad_event_queue_id_and_deduplicates_replays() {
    let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = write_temp_secret(&dir, "zulip.key", "test-zulip-api-key-001\n");

    let register_calls = Arc::new(Mutex::new(0_u32));
    let event_polls = Arc::new(Mutex::new(0_u32));
    let reg_clone = Arc::clone(&register_calls);
    let poll_clone = Arc::clone(&event_polls);

    let zulip_server = MockHttpServer::start(Box::new(move |req| {
        if req.path == "/api/v1/register" {
            let mut count = reg_clone.lock().unwrap_or_else(|_| unreachable!());
            *count += 1;
            let qid = format!("queue-{}", *count);
            return MockResponse::json(
                200,
                &json!({ "result": "success", "msg": "", "queue_id": qid, "last_event_id": -1 }),
            );
        }
        if req.path.starts_with("/api/v1/events") {
            let mut polls = poll_clone.lock().unwrap_or_else(|_| unreachable!());
            *polls += 1;
            if *polls == 1 {
                return MockResponse::json(
                    200,
                    &json!({
                        "result": "success",
                        "events": [{
                            "id": 0,
                            "type": "message",
                            "message": {
                                "id": 5001,
                                "sender_id": 10,
                                "sender_email": "alice@onix.dev",
                                "sender_full_name": "Alice",
                                "type": "stream",
                                "display_recipient": "kiln-general",
                                "subject": "ops",
                                "content": "/kiln health",
                                "timestamp": 1_700_000_000
                            }
                        }]
                    }),
                );
            }
            if *polls == 2 {
                return MockResponse::json(
                    400,
                    &json!({
                        "result": "error",
                        "code": "BAD_EVENT_QUEUE_ID",
                        "queue_id": "queue-1",
                        "msg": "Bad event queue id: queue-1"
                    }),
                );
            }
            // Third poll after automatic re-registration replays message 5001 plus delivers 5002.
            return MockResponse::json(
                200,
                &json!({
                    "result": "success",
                    "events": [
                        {
                            "id": 0,
                            "type": "message",
                            "message": {
                                "id": 5001,
                                "sender_id": 10,
                                "sender_email": "alice@onix.dev",
                                "sender_full_name": "Alice",
                                "type": "stream",
                                "display_recipient": "kiln-general",
                                "subject": "ops",
                                "content": "/kiln health",
                                "timestamp": 1_700_000_000
                            }
                        },
                        {
                            "id": 1,
                            "type": "message",
                            "message": {
                                "id": 5002,
                                "sender_id": 10,
                                "sender_email": "alice@onix.dev",
                                "sender_full_name": "Alice",
                                "type": "stream",
                                "display_recipient": "kiln-general",
                                "subject": "ops",
                                "content": "/kiln machines",
                                "timestamp": 1_700_000_001
                            }
                        }
                    ]
                }),
            );
        }
        if req.path == "/api/v1/messages" {
            return MockResponse::json(200, &json!({ "result": "success", "id": 9001 }));
        }
        MockResponse::json(200, &json!({ "result": "success", "msg": "" }))
    }));

    let kiln_server = MockHttpServer::start(Box::new(|req| match req.path.as_str() {
        "/v1/health" => MockResponse::json(200, &json!({ "ok": true, "version": "v1" })),
        "/v1/machines" => MockResponse::json(
            200,
            &json!({ "machines": [{ "name": "aspen1", "state": "online", "paused": false }] }),
        ),
        _ => MockResponse::json(404, &json!({ "error": "not found" })),
    }));

    let cfg = build_local_config(zulip_server.url(), key_file);
    let zulip = ZulipHttpClient::from_config(cfg.clone()).unwrap_or_else(|_| unreachable!());
    let kiln = KilnFleetHttpClient::new(kiln_server.url(), None, 5_000, 500, 65_536)
        .unwrap_or_else(|_| unreachable!());
    let mut bridge = ZulipBridge::new(cfg, zulip, kiln);

    let step1 = bridge
        .step_zulip_events(true)
        .unwrap_or_else(|_| unreachable!());
    assert!(!step1.reregistered);
    assert_eq!(step1.commands_executed, 1);

    let step2 = bridge
        .step_zulip_events(true)
        .unwrap_or_else(|_| unreachable!());
    assert!(step2.reregistered);
    assert_eq!(step2.duplicates_skipped, 1);
    assert_eq!(step2.commands_executed, 1);
    assert_eq!(bridge.reregistration_count(), 1);
    assert_eq!(
        bridge.cursor().and_then(|c| c.queue_id.as_deref()),
        Some("queue-2")
    );

    // Kiln /v1/health was only called once despite message 5001 replay!
    let health_calls = kiln_server
        .recorded()
        .into_iter()
        .filter(|r| r.path == "/v1/health")
        .count();
    assert_eq!(health_calls, 1);
}

#[test]
fn operator_commands_auth_self_loop_suppression_and_intake_end_to_end() {
    let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = write_temp_secret(&dir, "zulip.key", "zulip-bot-secret");
    let kiln_token = write_temp_secret(&dir, "kiln.token", "kiln-admin-bearer");

    let batch = json!({
        "result": "success",
        "events": [
            // 1. Bot's own message — MUST be ignored silently (loop prevention).
            {
                "id": 10,
                "type": "message",
                "message": {
                    "id": 100,
                    "sender_id": 1,
                    "sender_email": "kiln-bot@onix.dev",
                    "sender_full_name": "Kiln Bot",
                    "type": "stream",
                    "display_recipient": "kiln-general",
                    "subject": "ops",
                    "content": "/kiln pause aspen1 loop",
                    "timestamp": 1_700_000_010
                }
            },
            // 2. Non-allowlisted sender — denied.
            {
                "id": 11,
                "type": "message",
                "message": {
                    "id": 101,
                    "sender_id": 2,
                    "sender_email": "stranger@evil.com",
                    "sender_full_name": "Stranger",
                    "type": "stream",
                    "display_recipient": "kiln-general",
                    "subject": "ops",
                    "content": "/kiln claims",
                    "timestamp": 1_700_000_011
                }
            },
            // 3. Reader attempting admin write — denied.
            {
                "id": 12,
                "type": "message",
                "message": {
                    "id": 102,
                    "sender_id": 3,
                    "sender_email": "alice@onix.dev",
                    "sender_full_name": "Alice",
                    "type": "stream",
                    "display_recipient": "kiln-general",
                    "subject": "ops",
                    "content": "/kiln pause aspen1 unauthorized",
                    "timestamp": 1_700_000_012
                }
            },
            // 4. Admin executing pause + release (with automatic fence resolution).
            {
                "id": 13,
                "type": "message",
                "message": {
                    "id": 103,
                    "sender_id": 4,
                    "sender_email": "britton@onix.dev",
                    "sender_full_name": "Britton",
                    "type": "stream",
                    "display_recipient": "kiln-general",
                    "subject": "ops",
                    "content": "@**kiln** pause aspen1 maintenance window",
                    "timestamp": 1_700_000_013
                }
            },
            {
                "id": 14,
                "type": "message",
                "message": {
                    "id": 104,
                    "sender_id": 4,
                    "sender_email": "britton@onix.dev",
                    "sender_full_name": "Britton",
                    "type": "stream",
                    "display_recipient": "kiln-general",
                    "subject": "ops",
                    "content": "/kiln release claim-77 done testing",
                    "timestamp": 1_700_000_014
                }
            },
            // 5. Malformed command returns concise help.
            {
                "id": 15,
                "type": "message",
                "message": {
                    "id": 105,
                    "sender_id": 4,
                    "sender_email": "britton@onix.dev",
                    "sender_full_name": "Britton",
                    "type": "stream",
                    "display_recipient": "kiln-general",
                    "subject": "ops",
                    "content": "/kiln not-a-real-command",
                    "timestamp": 1_700_000_015
                }
            },
            // 6. Intake thread message in kiln-intake stream -> POST /v1/work/admit.
            {
                "id": 16,
                "type": "message",
                "message": {
                    "id": 106,
                    "sender_id": 3,
                    "sender_email": "alice@onix.dev",
                    "sender_full_name": "Alice",
                    "type": "stream",
                    "display_recipient": "kiln-intake",
                    "subject": "[OnixResearch/kiln] Wire Zulip bridge",
                    "content": "priority: 90\nImplement systemd unit.",
                    "timestamp": 1_700_000_016
                }
            }
        ]
    });

    let zulip_server = MockHttpServer::start(Box::new(move |req| {
        if req.path == "/api/v1/register" {
            return MockResponse::json(
                200,
                &json!({ "result": "success", "queue_id": "q-ops", "last_event_id": -1 }),
            );
        }
        if req.path.starts_with("/api/v1/events") {
            return MockResponse::json(200, &batch);
        }
        if req.path == "/api/v1/messages" {
            return MockResponse::json(200, &json!({ "result": "success", "id": 7777 }));
        }
        MockResponse::json(200, &json!({ "result": "success" }))
    }));

    let kiln_server = MockHttpServer::start(Box::new(|req| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer kiln-admin-bearer")
        );
        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/machines/aspen1/pause") => {
                MockResponse::json(200, &json!({ "machine": "aspen1", "rv": 22 }))
            }
            ("GET", "/v1/claims") => MockResponse::json(
                200,
                &json!({ "claims": [{ "id": "claim-77", "fence": 88, "scope": "OnixResearch/kiln ." }] }),
            ),
            ("POST", "/v1/claims/claim-77/release") => {
                MockResponse::json(200, &json!({ "released": true, "fence": 88 }))
            }
            ("POST", "/v1/work/admit") => MockResponse::json(
                201,
                &json!({ "work_id": "work-abc123", "outcome": "admitted" }),
            ),
            _ => MockResponse::json(404, &json!({ "error": "unexpected path" })),
        }
    }));

    let cfg = build_local_config(zulip_server.url(), key_file);
    let zulip = ZulipHttpClient::from_config(cfg.clone()).unwrap_or_else(|_| unreachable!());
    let kiln = KilnFleetHttpClient::new(
        kiln_server.url(),
        Some(kiln_token.as_path()),
        5_000,
        500,
        65_536,
    )
    .unwrap_or_else(|_| unreachable!());
    let mut bridge = ZulipBridge::new(cfg, zulip, kiln);

    let summary = bridge
        .step_zulip_events(true)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(summary.self_messages_ignored, 1);
    assert_eq!(summary.commands_denied, 2);
    assert_eq!(summary.commands_executed, 2);
    assert_eq!(summary.intakes_admitted, 1);

    // Verify Kiln received pause, claims lookup, release (with fence 88), and work admit —
    // and NEVER received calls from bot-self, stranger, or reader's pause.
    let kiln_reqs = kiln_server.recorded();
    let kiln_paths: Vec<(&str, &str)> = kiln_reqs
        .iter()
        .map(|r| (r.method.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        kiln_paths,
        vec![
            ("POST", "/v1/machines/aspen1/pause"),
            ("GET", "/v1/claims"),
            ("POST", "/v1/claims/claim-77/release"),
            ("POST", "/v1/work/admit"),
        ]
    );
    let release_body: Value =
        serde_json::from_str(kiln_reqs.get(2).map(|r| r.body.as_str()).unwrap_or("{}"))
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(release_body.get("fence"), Some(&json!(88)));
    assert_eq!(release_body.get("note"), Some(&json!("done testing")));

    // Verify reactions were NEVER added to message 100 (bot's own message).
    let bot_msg_reactions = zulip_server
        .recorded()
        .into_iter()
        .filter(|r| r.path == "/api/v1/messages/100/reactions")
        .count();
    assert_eq!(bot_msg_reactions, 0);
}

#[test]
fn fleet_watch_mirror_scrubs_secrets_isolates_failures_and_handles_resync() {
    let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = write_temp_secret(&dir, "zulip.key", "zulip-key");

    let send_count = Arc::new(Mutex::new(0_u32));
    let send_clone = Arc::clone(&send_count);
    let zulip_server = MockHttpServer::start(Box::new(move |req| {
        if req.path == "/api/v1/messages" {
            let mut count = send_clone.lock().unwrap_or_else(|_| unreachable!());
            *count += 1;
            // Fail the first send with a non-retryable 400 to prove failure isolation.
            if *count == 1 {
                return MockResponse::json(
                    400,
                    &json!({ "result": "error", "code": "STREAM_DOES_NOT_EXIST", "msg": "missing" }),
                );
            }
            return MockResponse::json(200, &json!({ "result": "success", "id": 3000 + *count }));
        }
        MockResponse::json(200, &json!({ "result": "success" }))
    }));

    let watch_calls = Arc::new(Mutex::new(0_u32));
    let watch_clone = Arc::clone(&watch_calls);
    let kiln_server = MockHttpServer::start(Box::new(move |req| {
        if req.path.starts_with("/v1/watch") {
            let mut n = watch_clone.lock().unwrap_or_else(|_| unreachable!());
            *n += 1;
            if *n == 1 {
                return MockResponse::json(
                    200,
                    &json!({
                        "head_rv": 12,
                        "since_rv": 0,
                        "events": [
                            {
                                "rv": 11,
                                "kind": "added",
                                "resource": "claim",
                                "key": "claim-11",
                                "observed_ms": 1_000,
                                "payload_json": "{\"target\":\"OnixResearch/kiln\",\"path\":\"crates/a\",\"holder\":\"omp\",\"fence\":11,\"purpose\":\"work\"}"
                            },
                            {
                                "rv": 12,
                                "kind": "added",
                                "resource": "swarm",
                                "key": "swarm-9",
                                "observed_ms": 2_000,
                                "payload_json": "{\"summary\":\"launched with Bearer leaked_jwt_secret\"}"
                            }
                        ]
                    }),
                );
            }
            return MockResponse::json(
                410,
                &json!({
                    "code": "resync_required",
                    "current_head_rv": 50
                }),
            );
        }
        MockResponse::json(404, &json!({ "error": "not found" }))
    }));

    let cfg = build_local_config(zulip_server.url(), key_file);
    let zulip = ZulipHttpClient::from_config(cfg.clone()).unwrap_or_else(|_| unreachable!());
    let kiln = KilnFleetHttpClient::new(kiln_server.url(), None, 5_000, 500, 65_536)
        .unwrap_or_else(|_| unreachable!());
    let mut bridge = ZulipBridge::new(cfg, zulip, kiln);

    let step1 = bridge
        .step_fleet_watch(500)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(step1.mirror_failures, 1);
    assert_eq!(step1.events_mirrored, 1);
    assert_eq!(step1.head_rv, 12);

    // Ensure the second mirrored message scrubbed `leaked_jwt_secret`.
    let sent_msgs: Vec<BTreeMap<String, String>> = zulip_server
        .recorded()
        .into_iter()
        .filter(|r| r.path == "/api/v1/messages")
        .map(|r| decode_form_pairs(&r.body))
        .collect();
    let swarm_body = sent_msgs
        .get(1)
        .and_then(|m| m.get("content"))
        .map(String::as_str)
        .unwrap_or("");
    assert!(!swarm_body.contains("leaked_jwt_secret"));
    assert!(swarm_body.contains("[REDACTED]"));

    // Next poll gets HTTP 410 resync_required -> advances cursor cleanly to 50.
    let step2 = bridge
        .step_fleet_watch(500)
        .unwrap_or_else(|_| unreachable!());
    assert!(step2.resynced);
    assert_eq!(bridge.watch_cursor_rv(), 50);
}

#[test]
fn http_client_handles_rate_limit_429_auth_401_transient_503_malformed_and_oversized() {
    let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = write_temp_secret(&dir, "zulip.key", "secret-token");

    // 1. 429 retry-after -> 503 transient -> 200 success!
    let responses = Arc::new(Mutex::new(VecDeque::from(vec![
        MockResponse::json(
            429,
            &json!({ "result": "error", "code": "RATE_LIMIT_HIT", "msg": "slow down", "retry-after": 0.02 }),
        )
        .with_header("Retry-After", "0.02"),
        MockResponse::raw(503, "temporarily unavailable"),
        MockResponse::json(200, &json!({ "result": "success", "id": 4242 })),
    ])));
    let queue_clone = Arc::clone(&responses);
    let retry_server = MockHttpServer::start(Box::new(move |_| {
        queue_clone
            .lock()
            .unwrap_or_else(|_| unreachable!())
            .pop_front()
            .unwrap_or_else(|| MockResponse::raw(500, "empty"))
    }));

    let cfg = build_local_config(retry_server.url(), key_file.clone());
    let client = ZulipHttpClient::from_config(cfg).unwrap_or_else(|_| unreachable!());
    let receipt = client
        .send_stream_message("kiln-announce", "fleet", "hello")
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(receipt.id, 4242);
    assert_eq!(retry_server.recorded().len(), 3);

    // 2. 401 auth failure -> fails immediately with zero retries.
    let auth_server = MockHttpServer::start(Box::new(|_| {
        MockResponse::json(401, &json!({ "result": "error", "msg": "Invalid API key" }))
    }));
    let auth_client =
        ZulipHttpClient::from_config(build_local_config(auth_server.url(), key_file.clone()))
            .unwrap_or_else(|_| unreachable!());
    let auth_err = auth_client
        .send_stream_message("kiln-announce", "fleet", "hello")
        .err()
        .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        auth_err,
        ZulipError::AuthDenied { status: 401, .. }
    ));
    assert_eq!(auth_server.recorded().len(), 1);

    // 3. Malformed JSON response -> MalformedResponse.
    let bad_json_server =
        MockHttpServer::start(Box::new(|_| MockResponse::raw(200, "{not valid json")));
    let bad_json_client =
        ZulipHttpClient::from_config(build_local_config(bad_json_server.url(), key_file.clone()))
            .unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        bad_json_client.send_stream_message("kiln-announce", "fleet", "hello"),
        Err(ZulipError::MalformedResponse { .. })
    ));

    // 4. Oversized HTTP response body -> ResponseTooLarge.
    let huge_body = "x".repeat(5_000);
    let huge_server =
        MockHttpServer::start(Box::new(move |_| MockResponse::raw(200, huge_body.clone())));
    let mut small_cap_cfg = build_local_config(huge_server.url(), key_file.clone());
    small_cap_cfg.limits.max_response_bytes = 4_096;
    let small_cap_client =
        ZulipHttpClient::from_config(small_cap_cfg).unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        small_cap_client.send_stream_message("kiln-announce", "fleet", "hello"),
        Err(ZulipError::ResponseTooLarge { max: 4_096 })
    ));

    // 5. Preflight oversized topic / message rejected without hitting server.
    assert!(matches!(
        auth_client.send_stream_message("kiln-announce", &"t".repeat(61), "ok"),
        Err(ZulipError::PayloadTooLarge { field: "topic", .. })
    ));
    assert!(matches!(
        auth_client.send_stream_message("kiln-announce", "ok", &"m".repeat(10_001)),
        Err(ZulipError::PayloadTooLarge {
            field: "content",
            ..
        })
    ));

    // 6. Missing / empty secret file rejected fail-closed.
    assert!(matches!(
        load_secret_file(Path::new("/nonexistent/kiln/secret.key")),
        Err(ZulipError::SecretLoad { .. })
    ));
    let empty_key = write_temp_secret(&dir, "empty.key", "   \n");
    assert!(matches!(
        load_secret_file(&empty_key),
        Err(ZulipError::SecretLoad { .. })
    ));
}

#[test]
fn cli_check_config_send_and_mirror_claim_work_end_to_end() {
    let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = write_temp_secret(&dir, "zulip.key", "super-secret-cli-key-999");

    let zulip_server = MockHttpServer::start(Box::new(|req| {
        if req.path == "/api/v1/messages" {
            return MockResponse::json(200, &json!({ "result": "success", "id": 12345 }));
        }
        MockResponse::json(200, &json!({ "result": "success" }))
    }));

    let cfg = build_local_config(zulip_server.url(), key_file);
    let cfg_path = dir.path().join("zulip.json");
    std::fs::write(
        &cfg_path,
        serde_json::to_vec_pretty(&cfg).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());

    let bin = env!("CARGO_BIN_EXE_kiln-zulip-bridge");

    // 1. check-config succeeds and NEVER leaks the API key to stdout/stderr.
    let check_out = Command::new(bin)
        .args(["check-config", "--config"])
        .arg(&cfg_path)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        check_out.status.success(),
        "check-config failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&check_out.stdout);
    assert!(stdout.contains("\"api_key_loaded\":true"));
    assert!(!stdout.contains("super-secret-cli-key-999"));

    // 2. send posts to Zulip and scrubs secrets.
    let send_out = Command::new(bin)
        .args(["send", "--config"])
        .arg(&cfg_path)
        .args([
            "--stream",
            "kiln-announce",
            "--topic",
            "fleet",
            "--content",
            "deploying without ghp_leaked_token_12345",
        ])
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        send_out.status.success(),
        "send failed: {}",
        String::from_utf8_lossy(&send_out.stderr)
    );
    assert!(String::from_utf8_lossy(&send_out.stdout).contains("12345"));

    // 3. mirror-claim reads JSON event, routes to kiln-claims, and scrubs secrets.
    let event = CoordinationEvent::Claim {
        claim_id: "claim-cli-1".to_owned(),
        fence: 7,
        target: "OnixResearch/kiln".to_owned(),
        path: "crates/kiln-adapter-zulip".to_owned(),
        holder: "zulip:britton".to_owned(),
        host: Some("britton-desktop".to_owned()),
        purpose: "ship bridge with Bearer secret_xyz".to_owned(),
        eta_rfc3339: "2026-12-02T17:00:00Z".to_owned(),
    };
    let event_path = dir.path().join("claim.json");
    std::fs::write(
        &event_path,
        serde_json::to_vec_pretty(&event).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());

    let mirror_out = Command::new(bin)
        .args(["mirror-claim", "--config"])
        .arg(&cfg_path)
        .arg("--event")
        .arg(&event_path)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(
        mirror_out.status.success(),
        "mirror-claim failed: {}",
        String::from_utf8_lossy(&mirror_out.stderr)
    );

    let recorded = zulip_server.recorded();
    assert_eq!(recorded.len(), 2);
    let first_form = decode_form_pairs(recorded.first().map(|r| r.body.as_str()).unwrap_or(""));
    assert!(
        !first_form
            .get("content")
            .map(String::as_str)
            .unwrap_or("")
            .contains("ghp_leaked_token_12345")
    );
    let second_form = decode_form_pairs(recorded.get(1).map(|r| r.body.as_str()).unwrap_or(""));
    assert_eq!(
        second_form.get("to").map(String::as_str),
        Some("kiln-claims")
    );
    assert_eq!(
        second_form.get("topic").map(String::as_str),
        Some("OnixResearch/kiln crates/kiln-adapter-zulip")
    );
    assert!(
        !second_form
            .get("content")
            .map(String::as_str)
            .unwrap_or("")
            .contains("secret_xyz")
    );

    // 4. Negative check-config with missing key file exits non-zero.
    let mut broken = cfg;
    broken.api_key_file = dir.path().join("does-not-exist.key");
    let broken_path = dir.path().join("broken.json");
    std::fs::write(
        &broken_path,
        serde_json::to_vec_pretty(&broken).unwrap_or_else(|_| unreachable!()),
    )
    .unwrap_or_else(|_| unreachable!());
    let fail_out = Command::new(bin)
        .args(["check-config", "--config"])
        .arg(&broken_path)
        .output()
        .unwrap_or_else(|_| unreachable!());
    assert!(!fail_out.status.success());
}

#[derive(Clone, Debug)]
struct StubKilnFleet;

impl KilnFleetTransport for StubKilnFleet {
    fn call_json(
        &self,
        method: &str,
        path_and_query: &str,
        _body: Option<&Value>,
    ) -> Result<(u16, Value), String> {
        match (method, path_and_query) {
            ("GET", "/v1/health") => Ok((200, json!({ "ok": true, "version": "v1" }))),
            ("POST", "/v1/work/admit") => Ok((
                201,
                json!({ "work_id": "work-inmem-1", "outcome": "admitted" }),
            )),
            _ => Ok((404, json!({ "error": "not found" }))),
        }
    }

    fn watch_since(&self, since_rv: u64, _wait_ms: u64) -> Result<WatchPollOutcome, String> {
        Ok(WatchPollOutcome::Events {
            head_rv: since_rv,
            events: Vec::new(),
        })
    }
}

#[test]
fn messaging_port_trait_on_zulip_and_in_memory_enforces_capabilities_fail_closed() {
    let dir = TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = write_temp_secret(&dir, "zulip.key", "zulip-port-key");

    // 1. ZulipHttpClient via MessagingPort: post, edit, react, and foreign ref denial.
    let server = MockHttpServer::start(Box::new(|req| {
        if req.path == "/api/v1/messages" {
            return MockResponse::json(200, &json!({ "result": "success", "id": 8080 }));
        }
        MockResponse::json(200, &json!({ "result": "success", "msg": "" }))
    }));
    let cfg = build_local_config(server.url(), key_file.clone());
    let mut port = ZulipHttpClient::from_config(cfg.clone()).unwrap_or_else(|_| unreachable!());

    let ch = ChannelRef::channel("kiln-announce").unwrap_or_else(|_| unreachable!());
    let topic = ThreadKey::new("fleet").unwrap_or_else(|_| unreachable!());
    let receipt = port
        .post(&OutboundMessage::new(ch.clone(), Some(topic), "hello port"))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(receipt.id.provider_namespace.as_str(), "zulip");
    assert_eq!(receipt.id.native_id.as_str(), "8080");

    assert!(port.edit(&receipt.id, "updated body").is_ok());
    assert!(port.react(&receipt.id, "check").is_ok());

    // Foreign provider ExternalRef fails closed BEFORE hitting the HTTP server!
    let foreign_id = ExternalRef::new("slack", "message", "123").unwrap_or_else(|_| unreachable!());
    let before = server.recorded().len();
    assert!(matches!(
        port.edit(&foreign_id, "no"),
        Err(PortFailure::Domain(ref d)) if d.code == "foreign_external_ref"
    ));
    assert!(matches!(
        port.react(&foreign_id, "check"),
        Err(PortFailure::Domain(ref d)) if d.code == "foreign_external_ref"
    ));
    assert_eq!(server.recorded().len(), before);

    // 2. Pure InMemoryMessagingPort with restricted capabilities (e.g. NNTP/chat without reactions/edit/topics).
    let limited_caps = MessagingCapabilities {
        contract_version: MESSAGING_PORT_CONTRACT_VERSION_V1,
        supports_topics: false,
        supports_edit: false,
        supports_reactions: false,
        supports_long_poll: false,
        supports_direct_messages: false,
        max_message_bytes: 2_000,
        max_topic_bytes: 60,
    };
    let mut mem = InMemoryMessagingPort::new("matrix", limited_caps);

    // Unsupported operations fail closed with zero side effects.
    let ext = ExternalRef::new("matrix", "message", "1").unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        mem.edit(&ext, "nope"),
        Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));
    assert!(matches!(
        mem.react(&ext, "check"),
        Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));
    let long_poll_cur = MessageCursor::new(None, "0", true).unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        mem.poll(Some(&long_poll_cur), 10),
        Err(PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));
    assert!(mem.posted.is_empty() && mem.edited.is_empty() && mem.reactions.is_empty());

    // ZulipBridge works identically over this non-Zulip MessagingPort (drops topics/reactions gracefully).
    let inbound_cmd = InboundMessage {
        id: ExternalRef::new("matrix", "message", "10").unwrap_or_else(|_| unreachable!()),
        sender_id: BoundedText::new("alice@onix.dev", 256, "sender")
            .unwrap_or_else(|_| unreachable!()),
        sender_display: Some("Alice".to_owned()),
        channel: ChannelRef::channel("kiln-general").unwrap_or_else(|_| unreachable!()),
        thread: None,
        body: "/kiln health".to_owned(),
        timestamp_secs: 1_700_000_000,
        event_sequence: Some(1),
    };
    let inbound_intake = InboundMessage {
        id: ExternalRef::new("matrix", "message", "11").unwrap_or_else(|_| unreachable!()),
        sender_id: BoundedText::new("alice@onix.dev", 256, "sender")
            .unwrap_or_else(|_| unreachable!()),
        sender_display: Some("Alice".to_owned()),
        channel: ChannelRef::channel("kiln-intake").unwrap_or_else(|_| unreachable!()),
        thread: None,
        body: "repo: OnixResearch/kiln\ntitle: Port test\nWork body".to_owned(),
        timestamp_secs: 1_700_000_001,
        event_sequence: Some(2),
    };
    mem.push_batch(PollBatch {
        messages: vec![inbound_cmd, inbound_intake],
        next_cursor: Some(MessageCursor::new(None, "2", false).unwrap_or_else(|_| unreachable!())),
        reregistered: false,
    });

    let mut bridge = ZulipBridge::new(cfg, mem, StubKilnFleet);
    let summary = bridge
        .step_zulip_events(true)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(summary.commands_executed, 1);
    assert_eq!(summary.intakes_admitted, 1);
    assert_eq!(bridge.messaging().posted.len(), 2);
    assert!(bridge.messaging().reactions.is_empty());
    assert!(bridge.messaging().posted.iter().all(|m| m.thread.is_none()));

    // Mirroring a CoordinationEvent also succeeds cleanly on a topicless MessagingPort.
    let mirror_receipt = bridge
        .mirror_coordination_event(&CoordinationEvent::Announce {
            phase: "START".to_owned(),
            summary: "testing generic port".to_owned(),
            actor: "zulip:britton".to_owned(),
            detail: None,
        })
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(mirror_receipt.id.provider_namespace.as_str(), "matrix");
}
