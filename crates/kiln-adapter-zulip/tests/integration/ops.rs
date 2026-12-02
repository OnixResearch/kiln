//! End-to-end operator command RBAC, self-loop suppression, and work intake integration tests.

struct SampleEventSpec<'a> {
    event_id: i64,
    msg_id: u64,
    sender_id: u64,
    email: &'a str,
    name: &'a str,
    stream: &'a str,
    topic: &'a str,
    content: &'a str,
    ts: u64,
}

fn build_message_event(spec: &SampleEventSpec<'_>) -> serde_json::Value {
    serde_json::json!({
        "id": spec.event_id,
        "type": "message",
        "message": {
            "id": spec.msg_id,
            "sender_id": spec.sender_id,
            "sender_email": spec.email,
            "sender_full_name": spec.name,
            "type": "stream",
            "display_recipient": spec.stream,
            "subject": spec.topic,
            "content": spec.content,
            "timestamp": spec.ts
        }
    })
}

fn sample_operator_batch() -> serde_json::Value {
    let mut events = Vec::with_capacity(7);
    events.extend(
        sample_denied_and_self_specs()
            .iter()
            .map(build_message_event),
    );
    events.extend(
        sample_admin_and_intake_specs()
            .iter()
            .map(build_message_event),
    );
    serde_json::json!({ "result": "success", "events": events })
}

fn sample_denied_and_self_specs() -> [SampleEventSpec<'static>; 3] {
    [
        SampleEventSpec {
            event_id: 10,
            msg_id: 100,
            sender_id: 1,
            email: "kiln-bot@onix.dev",
            name: "Kiln Bot",
            stream: "kiln-general",
            topic: "ops",
            content: "/kiln pause aspen1 loop",
            ts: 1_700_000_010,
        },
        SampleEventSpec {
            event_id: 11,
            msg_id: 101,
            sender_id: 2,
            email: "stranger@evil.com",
            name: "Stranger",
            stream: "kiln-general",
            topic: "ops",
            content: "/kiln claims",
            ts: 1_700_000_011,
        },
        SampleEventSpec {
            event_id: 12,
            msg_id: 102,
            sender_id: 3,
            email: "alice@onix.dev",
            name: "Alice",
            stream: "kiln-general",
            topic: "ops",
            content: "/kiln pause aspen1 unauthorized",
            ts: 1_700_000_012,
        },
    ]
}

fn sample_admin_and_intake_specs() -> [SampleEventSpec<'static>; 4] {
    [
        SampleEventSpec {
            event_id: 13,
            msg_id: 103,
            sender_id: 4,
            email: "britton@onix.dev",
            name: "Britton",
            stream: "kiln-general",
            topic: "ops",
            content: "@**kiln** pause aspen1 maintenance window",
            ts: 1_700_000_013,
        },
        SampleEventSpec {
            event_id: 14,
            msg_id: 104,
            sender_id: 4,
            email: "britton@onix.dev",
            name: "Britton",
            stream: "kiln-general",
            topic: "ops",
            content: "/kiln release claim-77 done testing",
            ts: 1_700_000_014,
        },
        SampleEventSpec {
            event_id: 15,
            msg_id: 105,
            sender_id: 4,
            email: "britton@onix.dev",
            name: "Britton",
            stream: "kiln-general",
            topic: "ops",
            content: "/kiln not-a-real-command",
            ts: 1_700_000_015,
        },
        SampleEventSpec {
            event_id: 16,
            msg_id: 106,
            sender_id: 3,
            email: "alice@onix.dev",
            name: "Alice",
            stream: "kiln-intake",
            topic: "[OnixResearch/kiln] Wire Zulip bridge",
            content: "priority: 90\nImplement systemd unit.",
            ts: 1_700_000_016,
        },
    ]
}

fn start_operator_mock_servers() -> (
    super::harness::MockHttpServer,
    super::harness::MockHttpServer,
) {
    let batch = sample_operator_batch();
    let zulip_server = super::harness::MockHttpServer::start(Box::new(move |req| {
        if req.path == "/api/v1/register" {
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "queue_id": "q-ops", "last_event_id": -1 }),
            );
        }
        if req.path.starts_with("/api/v1/events") {
            return super::harness::MockResponse::json(200, &batch);
        }
        if req.path == "/api/v1/messages" {
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "id": 7777 }),
            );
        }
        super::harness::MockResponse::json(200, &serde_json::json!({ "result": "success" }))
    }));

    let kiln_server = super::harness::MockHttpServer::start(Box::new(|req| {
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer kiln-admin-bearer")
        );
        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/v1/machines/aspen1/pause") => super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "machine": "aspen1", "rv": 22 }),
            ),
            ("GET", "/v1/claims") => super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "claims": [{ "id": "claim-77", "fence": 88, "scope": "OnixResearch/kiln ." }] }),
            ),
            ("POST", "/v1/claims/claim-77/release") => super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "released": true, "fence": 88 }),
            ),
            ("POST", "/v1/work/admit") => super::harness::MockResponse::json(
                201,
                &serde_json::json!({ "work_id": "work-abc123", "outcome": "admitted" }),
            ),
            _ => super::harness::MockResponse::json(
                404,
                &serde_json::json!({ "error": "unexpected path" }),
            ),
        }
    }));

    (zulip_server, kiln_server)
}

#[test]
fn operator_commands_auth_self_loop_suppression_and_intake_end_to_end() {
    let dir = tempfile::TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = super::write_temp_secret(&dir, "zulip.key", "zulip-bot-secret");
    let kiln_token = super::write_temp_secret(&dir, "kiln.token", "kiln-admin-bearer");
    let (zulip_server, kiln_server) = start_operator_mock_servers();

    let cfg = super::build_local_config(zulip_server.url(), key_file);
    let zulip = kiln_adapter_zulip::ZulipHttpClient::from_config(cfg.clone())
        .unwrap_or_else(|_| unreachable!());
    let kiln = kiln_adapter_zulip::KilnFleetHttpClient::new(
        kiln_server.url(),
        Some(kiln_token.as_path()),
        5_000,
        500,
        65_536,
    )
    .unwrap_or_else(|_| unreachable!());
    let mut bridge = kiln_adapter_zulip::ZulipBridge::new(cfg, zulip, kiln);

    let summary = bridge
        .step_zulip_events(true)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(summary.self_messages_ignored, 1);
    assert_eq!(summary.commands_denied, 2);
    assert_eq!(summary.commands_executed, 2);
    assert_eq!(summary.intakes_admitted, 1);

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
    let release_body: serde_json::Value =
        serde_json::from_str(kiln_reqs.get(2).map(|r| r.body.as_str()).unwrap_or("{}"))
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(release_body.get("fence"), Some(&serde_json::json!(88)));
    assert_eq!(
        release_body.get("note"),
        Some(&serde_json::json!("done testing"))
    );

    let bot_msg_reactions = zulip_server
        .recorded()
        .into_iter()
        .filter(|r| r.path == "/api/v1/messages/100/reactions")
        .count();
    assert_eq!(bot_msg_reactions, 0);
}
