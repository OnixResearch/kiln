//! Unit tests for pure operator command parsing, authorization, and planning.

fn sample_config() -> crate::settings::ZulipAdapterConfig {
    crate::settings::ZulipAdapterConfig {
        schema: crate::settings::ZULIP_CONFIG_SCHEMA.to_owned(),
        enabled: true,
        site_url: "https://chat.onix.dev".to_owned(),
        allow_insecure_local_http: false,
        bot_email: "kiln-bot@onix.dev".to_owned(),
        api_key_file: std::path::PathBuf::from("/run/secrets/zulip"),
        streams: crate::settings::StreamRoutingConfig::default(),
        topics: crate::settings::TopicFormattingConfig::default(),
        allowed_senders: std::collections::BTreeSet::from(["alice@onix.dev".to_owned()]),
        admin_senders: std::collections::BTreeSet::from(["britton@onix.dev".to_owned()]),
        command_prefix: crate::settings::DEFAULT_COMMAND_PREFIX.to_owned(),
        mention_trigger: crate::settings::DEFAULT_MENTION_TRIGGER.to_owned(),
        limits: crate::settings::LimitsConfig::default(),
        retry: crate::settings::RetryPolicyConfig::default(),
    }
}

fn make_msg(sender: &str, content: &str) -> crate::protocol::ZulipMessage {
    crate::protocol::ZulipMessage {
        id: 42,
        sender_id: 7,
        sender_email: sender.to_owned(),
        sender_full_name: "Test".to_owned(),
        recipient: crate::protocol::MessageRecipient::Stream {
            stream: "kiln-general".to_owned(),
            topic: "ops".to_owned(),
        },
        content: content.to_owned(),
        timestamp: 1_700_000_000,
    }
}

#[test]
fn bot_self_messages_are_always_ignored() {
    let cfg = sample_config();
    let msg = make_msg("kiln-bot@onix.dev", "/kiln status");
    assert_eq!(
        super::route_operator_message(&msg, &cfg),
        super::CommandRouteDecision::IgnoreSelf
    );
}

#[test]
fn authorization_enforces_reader_vs_admin_and_rejects_unknown_senders() {
    let cfg = sample_config();

    let denied = super::route_operator_message(&make_msg("mallory@evil.com", "/kiln status"), &cfg);
    assert!(matches!(denied, super::CommandRouteDecision::Denied { .. }));

    let ok_read =
        super::route_operator_message(&make_msg("alice@onix.dev", "@**kiln** claims"), &cfg);
    assert!(matches!(
        ok_read,
        super::CommandRouteDecision::Authorized {
            command: super::OperatorCommand::Claims,
            ..
        }
    ));

    let denied_write = super::route_operator_message(
        &make_msg("alice@onix.dev", "/kiln pause aspen3 maintenance"),
        &cfg,
    );
    assert!(matches!(
        denied_write,
        super::CommandRouteDecision::Denied { .. }
    ));

    let ok_write = super::route_operator_message(
        &make_msg("Britton@Onix.dev", "/kiln pause aspen3 kernel upgrade"),
        &cfg,
    );
    match ok_write {
        super::CommandRouteDecision::Authorized { actor, action, .. } => match *action {
            super::PlannedFleetAction::HttpCall {
                method,
                path_and_query,
                body,
                ..
            } => {
                assert_eq!(actor, "zulip:britton");
                assert_eq!(method, "POST");
                assert_eq!(path_and_query, "/v1/machines/aspen3/pause");
                assert_eq!(
                    body,
                    Some(serde_json::json!({ "reason": "kernel upgrade" }))
                );
            }
            other => assert_eq!(format!("{other:?}"), "HttpCall"),
        },
        other => assert_eq!(format!("{other:?}"), "Authorized"),
    }
}

#[test]
fn parses_merge_and_launch_cairn_variants() {
    let cfg = sample_config();
    let enq = super::route_operator_message(
        &make_msg(
            "britton@onix.dev",
            "/kiln merge enqueue 101 OnixResearch/kiln 1111111111111111111111111111111111111111 --branch main --reviewed",
        ),
        &cfg,
    );
    match enq {
        super::CommandRouteDecision::Authorized { action, .. } => match *action {
            super::PlannedFleetAction::HttpCall { path_and_query, .. } => {
                assert_eq!(path_and_query, "/v1/merge-train/enqueue");
            }
            other => assert_eq!(format!("{other:?}"), "HttpCall"),
        },
        other => assert_eq!(format!("{other:?}"), "Authorized"),
    }

    let cairn = super::route_operator_message(
        &make_msg(
            "britton@onix.dev",
            "@kiln launch-cairn OnixResearch/kiln --live --agent omp --root add-zulip",
        ),
        &cfg,
    );
    match cairn {
        super::CommandRouteDecision::Authorized { action, .. } => match *action {
            super::PlannedFleetAction::HttpCall {
                path_and_query,
                body: Some(body),
                ..
            } => {
                assert_eq!(path_and_query, "/v1/slurm/cairn-dag/launch");
                assert_eq!(body.get("dry_run"), Some(&serde_json::json!(false)));
                assert_eq!(body.get("agent_kind"), Some(&serde_json::json!("omp")));
                assert_eq!(
                    body.get("root_change_id"),
                    Some(&serde_json::json!("add-zulip"))
                );
            }
            other => assert_eq!(format!("{other:?}"), "HttpCall"),
        },
        other => assert_eq!(format!("{other:?}"), "Authorized"),
    }
}

#[test]
fn malformed_command_returns_concise_help() {
    let cfg = sample_config();
    let bad =
        super::route_operator_message(&make_msg("britton@onix.dev", "/kiln bogus-verb"), &cfg);
    match bad {
        super::CommandRouteDecision::Malformed {
            reply, reaction, ..
        } => {
            assert_eq!(reaction, super::CommandReaction::Failed);
            assert!(reply.contains("Kiln Zulip Commands"));
        }
        other => assert_eq!(format!("{other:?}"), "Malformed"),
    }
}
