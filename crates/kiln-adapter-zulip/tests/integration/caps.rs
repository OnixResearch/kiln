//! MessagingPort trait capability enforcement and in-memory portability tests.

use kiln_provider_api::messaging::MessagingPort as _;

fn assert_zulip_http_port_and_foreign_ref_denial(
    cfg: &kiln_adapter_zulip::ZulipAdapterConfig,
    server: &super::harness::MockHttpServer,
) {
    let mut port = kiln_adapter_zulip::ZulipHttpClient::from_config(cfg.clone())
        .unwrap_or_else(|_| unreachable!());
    let ch = kiln_provider_api::messaging::ChannelRef::channel("kiln-announce")
        .unwrap_or_else(|_| unreachable!());
    let topic =
        kiln_provider_api::messaging::ThreadKey::new("fleet").unwrap_or_else(|_| unreachable!());
    let receipt = port
        .post(&kiln_provider_api::messaging::OutboundMessage::new(
            ch,
            Some(topic),
            "hello port",
        ))
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(receipt.id.provider_namespace.as_str(), "zulip");
    assert_eq!(receipt.id.native_id.as_str(), "8080");
    assert!(port.edit(&receipt.id, "updated body").is_ok());
    assert!(port.react(&receipt.id, "check").is_ok());

    let foreign_id =
        kiln_types::ExternalRef::new("slack", "message", "123").unwrap_or_else(|_| unreachable!());
    let before = server.recorded().len();
    assert!(matches!(
        port.edit(&foreign_id, "no"),
        Err(kiln_provider_api::PortFailure::Domain(ref d)) if d.code == "foreign_external_ref"
    ));
    assert!(matches!(
        port.react(&foreign_id, "check"),
        Err(kiln_provider_api::PortFailure::Domain(ref d)) if d.code == "foreign_external_ref"
    ));
    assert_eq!(server.recorded().len(), before);
}

fn build_restricted_in_memory_port() -> kiln_adapter_zulip::InMemoryMessagingPort {
    let limited_caps = kiln_provider_api::messaging::MessagingCapabilities {
        contract_version: kiln_provider_api::messaging::MESSAGING_PORT_CONTRACT_VERSION_V1,
        supports_topics: false,
        supports_edit: false,
        supports_reactions: false,
        supports_long_poll: false,
        supports_direct_messages: false,
        max_message_bytes: 2_000,
        max_topic_bytes: 60,
    };
    let mut mem = kiln_adapter_zulip::InMemoryMessagingPort::new("matrix", limited_caps);

    let ext =
        kiln_types::ExternalRef::new("matrix", "message", "1").unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        mem.edit(&ext, "nope"),
        Err(kiln_provider_api::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));
    assert!(matches!(
        mem.react(&ext, "check"),
        Err(kiln_provider_api::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));
    let long_poll_cur = kiln_provider_api::messaging::MessageCursor::new(None, "0", true)
        .unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        mem.poll(Some(&long_poll_cur), 10),
        Err(kiln_provider_api::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));
    assert!(mem.posted.is_empty());
    assert!(mem.edited.is_empty());
    assert!(mem.reactions.is_empty());

    let inbound_cmd = kiln_provider_api::messaging::InboundMessage {
        id: kiln_types::ExternalRef::new("matrix", "message", "10")
            .unwrap_or_else(|_| unreachable!()),
        sender_id: kiln_types::BoundedText::new("alice@onix.dev", 256, "sender")
            .unwrap_or_else(|_| unreachable!()),
        sender_display: Some("Alice".to_owned()),
        channel: kiln_provider_api::messaging::ChannelRef::channel("kiln-general")
            .unwrap_or_else(|_| unreachable!()),
        thread: None,
        body: "/kiln health".to_owned(),
        timestamp_secs: 1_700_000_000,
        event_sequence: Some(1),
    };
    let inbound_intake = kiln_provider_api::messaging::InboundMessage {
        id: kiln_types::ExternalRef::new("matrix", "message", "11")
            .unwrap_or_else(|_| unreachable!()),
        sender_id: kiln_types::BoundedText::new("alice@onix.dev", 256, "sender")
            .unwrap_or_else(|_| unreachable!()),
        sender_display: Some("Alice".to_owned()),
        channel: kiln_provider_api::messaging::ChannelRef::channel("kiln-intake")
            .unwrap_or_else(|_| unreachable!()),
        thread: None,
        body: "repo: OnixResearch/kiln\ntitle: Port test\nWork body".to_owned(),
        timestamp_secs: 1_700_000_001,
        event_sequence: Some(2),
    };
    mem.push_batch(kiln_provider_api::messaging::PollBatch {
        messages: vec![inbound_cmd, inbound_intake],
        next_cursor: Some(
            kiln_provider_api::messaging::MessageCursor::new(None, "2", false)
                .unwrap_or_else(|_| unreachable!()),
        ),
        reregistered: false,
    });
    mem
}

#[test]
fn messaging_port_trait_on_zulip_and_in_memory_enforces_capabilities_fail_closed() {
    let dir = tempfile::TempDir::new().unwrap_or_else(|_| unreachable!());
    let key_file = super::write_temp_secret(&dir, "zulip.key", "zulip-port-key");
    let server = super::harness::MockHttpServer::start(Box::new(|req| {
        if req.path == "/api/v1/messages" {
            return super::harness::MockResponse::json(
                200,
                &serde_json::json!({ "result": "success", "id": 8080 }),
            );
        }
        super::harness::MockResponse::json(
            200,
            &serde_json::json!({ "result": "success", "msg": "" }),
        )
    }));
    let cfg = super::build_local_config(server.url(), key_file);

    assert_zulip_http_port_and_foreign_ref_denial(&cfg, &server);

    let mem = build_restricted_in_memory_port();
    let mut bridge = kiln_adapter_zulip::ZulipBridge::new(cfg, mem, super::StubKilnFleet);
    let summary = bridge
        .step_zulip_events(true)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(summary.commands_executed, 1);
    assert_eq!(summary.intakes_admitted, 1);
    assert_eq!(bridge.messaging().posted.len(), 2);
    assert!(bridge.messaging().reactions.is_empty());
    assert!(bridge.messaging().posted.iter().all(|m| m.thread.is_none()));

    let mirror_receipt = bridge
        .mirror_coordination_event(&kiln_adapter_zulip::CoordinationEvent::Announce {
            phase: "START".to_owned(),
            summary: "testing generic port".to_owned(),
            actor: "zulip:britton".to_owned(),
            detail: None,
        })
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(mirror_receipt.id.provider_namespace.as_str(), "matrix");
}
