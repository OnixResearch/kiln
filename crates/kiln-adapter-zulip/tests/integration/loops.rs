//! Event-queue re-registration, replay deduplication, and `/v1/watch` mirror integration tests.

fn message_event_json(event_id: i64, msg_id: u64, content: &str, ts: u64) -> serde_json::Value {
    serde_json::json!({
        "id": event_id,
        "type": "message",
        "message": {
            "id": msg_id,
            "sender_id": 10,
            "sender_email": "alice@onix.dev",
            "sender_full_name": "Alice",
            "type": "stream",
            "display_recipient": "kiln-general",
            "subject": "ops",
            "content": content,
            "timestamp": ts
        }
    })
}

fn start_reregistering_zulip_server() -> super::harness::MockHttpServer {
    let register_calls = std::sync::Arc::new(std::sync::Mutex::new(0_u32));
    let event_polls = std::sync::Arc::new(std::sync::Mutex::new(0_u32));
    super::harness::MockHttpServer::start(Box::new(move |req| {
        if req.path == "/api/v1/register" {
            let mut count = register_calls.lock().unwrap_or_else(|_| unreachable!());
            *count += 1;
            let qid = format!("queue-{}", *count);
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "msg": "", "queue_id": qid, "last_event_id": -1 }),
            );
        }
        if req.path.starts_with("/api/v1/events") {
            let mut polls = event_polls.lock().unwrap_or_else(|_| unreachable!());
            *polls += 1;
            if *polls == 1 {
                return super::harness::MockResponse::json(
                    200,
                    &serde_json::json!({
                        "result": "success",
                        "events": [message_event_json(0, 5001, "/kiln health", 1_700_000_000)]
                    }),
                );
            }
            if *polls == 2 {
                return super::harness::MockResponse::json(
                    400,
                    &serde_json::json!({
                        "result": "error",
                        "code": "BAD_EVENT_QUEUE_ID",
                        "queue_id": "queue-1",
                        "msg": "Bad event queue id: queue-1"
                    }),
                );
            }
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({
                    "result": "success",
                    "events": [
                        message_event_json(0, 5001, "/kiln health", 1_700_000_000),
                        message_event_json(1, 5002, "/kiln machines", 1_700_000_001)
                    ]
                }),
            );
        }
        if req.path == "/api/v1/messages" {
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "id": 9001 }),
            );
        }
        super::harness::MockResponse::json(
            200,
            &serde_json::json!({ "result": "success", "msg": "" }),
        )
    }))
}

#[test]
fn event_queue_recovers_from_bad_event_queue_id_and_deduplicates_replays() {
    let dir = tempfile::TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = super::write_temp_secret(&dir, "zulip.key", "test-zulip-api-key-001\n");
    let zulip_server = start_reregistering_zulip_server();
    let kiln_server = super::harness::MockHttpServer::start(Box::new(|req| {
        match req.path.as_str() {
            "/v1/health" => super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "ok": true, "version": "v1" }),
            ),
            "/v1/machines" => super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "machines": [{ "name": "aspen1", "state": "online", "paused": false }] }),
            ),
            _ => super::harness::MockResponse::json(
                404,
                &serde_json::json!({ "error": "not found" }),
            ),
        }
    }));

    let cfg = super::build_local_config(zulip_server.url(), key_file);
    let zulip = kiln_adapter_zulip::ZulipHttpClient::from_config(cfg.clone())
        .unwrap_or_else(|_| unreachable!());
    let kiln =
        kiln_adapter_zulip::KilnFleetHttpClient::new(kiln_server.url(), None, 5_000, 500, 65_536)
            .unwrap_or_else(|_| unreachable!());
    let mut bridge = kiln_adapter_zulip::ZulipBridge::new(cfg, zulip, kiln);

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

    let health_calls = kiln_server
        .recorded()
        .into_iter()
        .filter(|r| r.path == "/v1/health")
        .count();
    assert_eq!(health_calls, 1);
}

fn start_watch_mock_servers() -> (
    super::harness::MockHttpServer,
    super::harness::MockHttpServer,
) {
    let send_count = std::sync::Arc::new(std::sync::Mutex::new(0_u32));
    let zulip_server = super::harness::MockHttpServer::start(Box::new(move |req| {
        if req.path == "/api/v1/messages" {
            let mut count = send_count.lock().unwrap_or_else(|_| unreachable!());
            *count += 1;
            if *count == 1 {
                return super::harness::MockResponse::json(
                    400,
                    &serde_json::json!({ "result": "error", "code": "STREAM_DOES_NOT_EXIST", "msg": "missing" }),
                );
            }
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "id": 3000 + *count }),
            );
        }
        super::harness::MockResponse::json(200, &serde_json::json!({ "result": "success" }))
    }));

    let watch_calls = std::sync::Arc::new(std::sync::Mutex::new(0_u32));
    let kiln_server = super::harness::MockHttpServer::start(Box::new(move |req| {
        if req.path.starts_with("/v1/watch") {
            let mut n = watch_calls.lock().unwrap_or_else(|_| unreachable!());
            *n += 1;
            if *n == 1 {
                return super::harness::MockResponse::json(
                    200,
                    &serde_json::json!({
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
            return super::harness::MockResponse::json(
                410,
                &serde_json::json!({ "code": "resync_required", "current_head_rv": 50 }),
            );
        }
        super::harness::MockResponse::json(404, &serde_json::json!({ "error": "not found" }))
    }));

    (zulip_server, kiln_server)
}

#[test]
fn fleet_watch_mirror_scrubs_secrets_isolates_failures_and_handles_resync() {
    let dir = tempfile::TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = super::write_temp_secret(&dir, "zulip.key", "zulip-key");
    let (zulip_server, kiln_server) = start_watch_mock_servers();

    let cfg = super::build_local_config(zulip_server.url(), key_file);
    let zulip = kiln_adapter_zulip::ZulipHttpClient::from_config(cfg.clone())
        .unwrap_or_else(|_| unreachable!());
    let kiln =
        kiln_adapter_zulip::KilnFleetHttpClient::new(kiln_server.url(), None, 5_000, 500, 65_536)
            .unwrap_or_else(|_| unreachable!());
    let mut bridge = kiln_adapter_zulip::ZulipBridge::new(cfg, zulip, kiln);

    let step1 = bridge
        .step_fleet_watch(500)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(step1.mirror_failures, 1);
    assert_eq!(step1.events_mirrored, 1);
    assert_eq!(step1.head_rv, 12);

    let sent_msgs: Vec<std::collections::BTreeMap<String, String>> = zulip_server
        .recorded()
        .into_iter()
        .filter(|r| r.path == "/api/v1/messages")
        .map(|r| super::decode_form_pairs(&r.body))
        .collect();
    let swarm_body = sent_msgs
        .get(1)
        .and_then(|m| m.get("content"))
        .map(String::as_str)
        .unwrap_or("");
    assert!(!swarm_body.contains("leaked_jwt_secret"));
    assert!(swarm_body.contains("[REDACTED]"));

    let step2 = bridge
        .step_fleet_watch(500)
        .unwrap_or_else(|_| unreachable!());
    assert!(step2.resynced);
    assert_eq!(bridge.watch_cursor_rv(), 50);
}
