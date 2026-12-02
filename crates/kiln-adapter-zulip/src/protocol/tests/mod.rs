//! Unit tests for pure Zulip REST encoding, classification, and event-queue cursors.

#[test]
fn basic_auth_encodes_and_redacts() {
    let key = crate::settings::ApiKey::parse("secret-key-xyz").unwrap_or_else(|_| unreachable!());
    let header = super::AuthHeader::from_basic("kiln-bot@onix.dev", &key);
    assert_eq!(
        header.expose(),
        "Basic a2lsbi1ib3RAb25peC5kZXY6c2VjcmV0LWtleS14eXo="
    );
    assert_eq!(format!("{header:?}"), "AuthHeader(<redacted>)");
    assert_eq!(format!("{header}"), "<redacted>");
}

#[test]
fn classifies_auth_and_rate_limit_errors() {
    let policy = crate::settings::RetryPolicyConfig::default();

    let auth =
        super::classify_http_response(401, None, br#"{"result":"error","msg":"Invalid API key"}"#)
            .err()
            .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        auth,
        super::ZulipError::AuthDenied { status: 401, .. }
    ));
    assert_eq!(
        super::classify_retry(&auth, 0, &policy),
        super::RetryDecision::GiveUp
    );

    let rl_json = super::classify_http_response(
        429,
        None,
        br#"{"result":"error","code":"RATE_LIMIT_HIT","msg":"API usage exceeded","retry-after":2.5}"#,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        rl_json,
        super::ZulipError::RateLimited {
            retry_after_ms: 2_500,
            ..
        }
    ));
    assert_eq!(
        super::classify_retry(&rl_json, 0, &policy),
        super::RetryDecision::RetryAfter { delay_ms: 2_500 }
    );

    let rl_header = super::classify_http_response(429, Some("4"), b"too many requests")
        .err()
        .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        rl_header,
        super::ZulipError::RateLimited {
            retry_after_ms: 4_000,
            ..
        }
    ));
}

#[test]
fn classifies_bad_queue_and_transient_errors() {
    let policy = crate::settings::RetryPolicyConfig::default();

    let bad_queue = super::classify_http_response(
        400,
        None,
        br#"{"result":"error","code":"BAD_EVENT_QUEUE_ID","queue_id":"q1","msg":"Bad event queue id: q1"}"#,
    )
    .err()
    .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        bad_queue,
        super::ZulipError::BadEventQueueId {
            queue_id: Some(ref id),
            ..
        } if id == "q1"
    ));
    assert_eq!(
        super::classify_retry(&bad_queue, 0, &policy),
        super::RetryDecision::ReregisterQueue
    );

    let server = super::classify_http_response(503, None, b"service unavailable")
        .err()
        .unwrap_or_else(|| unreachable!());
    assert!(matches!(
        server,
        super::ZulipError::TransientServer { status: 503, .. }
    ));
    assert_eq!(
        super::classify_retry(&server, 0, &policy),
        super::RetryDecision::RetryAfter { delay_ms: 500 }
    );
    assert_eq!(
        super::classify_retry(&server, 1, &policy),
        super::RetryDecision::RetryAfter { delay_ms: 1_000 }
    );
    assert_eq!(
        super::classify_retry(&server, 3, &policy),
        super::RetryDecision::GiveUp
    );
}

#[test]
fn encodes_all_zulip_rest_endpoints_and_rejects_oversized_payloads() {
    let limits = crate::settings::LimitsConfig::default();
    let topics = crate::settings::TopicFormattingConfig::default();

    let send =
        super::encode_send_stream_message("kiln-claims", "Onix/kiln .", "hello", &limits, &topics)
            .unwrap_or_else(|_| unreachable!());
    assert_eq!(send.method, super::HttpVerb::Post);
    assert_eq!(send.path_and_query, "/api/v1/messages");
    assert!(send.encoded_form_body().contains("type=stream"));

    let oversized_topic = "a".repeat(61);
    assert!(matches!(
        super::encode_send_stream_message("kiln-claims", &oversized_topic, "hi", &limits, &topics),
        Err(super::ZulipError::PayloadTooLarge { field: "topic", .. })
    ));

    let oversized_body = "x".repeat(usize::from(limits.max_message_bytes) + 1);
    assert!(matches!(
        super::encode_send_stream_message("kiln-claims", "ok", &oversized_body, &limits, &topics),
        Err(super::ZulipError::PayloadTooLarge {
            field: "content",
            ..
        })
    ));

    let edit = super::encode_edit_message(42, Some("updated"), None, &limits, &topics)
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(edit.method, super::HttpVerb::Patch);
    assert_eq!(edit.path_and_query, "/api/v1/messages/42");

    let react_add = super::encode_add_reaction(42, "check").unwrap_or_else(|_| unreachable!());
    assert_eq!(react_add.method, super::HttpVerb::Post);
    assert_eq!(react_add.path_and_query, "/api/v1/messages/42/reactions");

    let react_del = super::encode_remove_reaction(42, "eyes").unwrap_or_else(|_| unreachable!());
    assert_eq!(react_del.method, super::HttpVerb::Delete);

    let reg = super::encode_register_queue(
        &["message", "reaction"],
        &[super::NarrowTerm::new("stream", "kiln-intake")],
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(reg.path_and_query, "/api/v1/register");
    assert!(reg.encoded_form_body().contains("apply_markdown=false"));

    let poll = super::encode_get_events("queue-1", 7, false).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        poll.path_and_query,
        "/api/v1/events?queue_id=queue-1&last_event_id=7&dont_block=false"
    );
}

#[test]
fn event_queue_cursor_deduplicates_replays_across_reregistration() {
    let mut cursor = super::EventQueueCursor::new(32);
    cursor.on_registered(&super::RegisterQueueResponse {
        queue_id: "q1".to_owned(),
        last_event_id: -1,
        max_message_id: None,
    });

    let msg_event = |eid: i64, mid: u64| super::ZulipEvent::Message {
        id: eid,
        message: super::ZulipMessage {
            id: mid,
            sender_id: 10,
            sender_email: "britton@onix.dev".to_owned(),
            sender_full_name: "Britton".to_owned(),
            recipient: super::MessageRecipient::Stream {
                stream: "kiln-general".to_owned(),
                topic: "ops".to_owned(),
            },
            content: "/kiln status".to_owned(),
            timestamp: 1_700_000_000,
        },
    };

    let first = cursor.ingest_events(vec![msg_event(0, 100), msg_event(1, 101)]);
    assert_eq!(first.len(), 2);
    assert_eq!(cursor.last_event_id(), 1);

    let replay = cursor.ingest_events(vec![msg_event(0, 100), msg_event(1, 101)]);
    assert!(replay.is_empty());

    cursor.on_bad_queue_id();
    assert_eq!(cursor.reregistration_count(), 1);
    cursor.on_registered(&super::RegisterQueueResponse {
        queue_id: "q2".to_owned(),
        last_event_id: -1,
        max_message_id: None,
    });
    let after_rereg = cursor.ingest_events(vec![msg_event(0, 101), msg_event(1, 102)]);
    assert_eq!(after_rereg.len(), 1);
    assert!(matches!(
        after_rereg.first(),
        Some(super::ZulipEvent::Message { message, .. }) if message.id == 102
    ));
}
