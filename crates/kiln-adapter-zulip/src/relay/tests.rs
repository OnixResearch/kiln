//! Unit tests for pure mirror routing, secret scrubbing, and `/v1/watch` projection.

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
        allowed_senders: std::collections::BTreeSet::new(),
        admin_senders: std::collections::BTreeSet::new(),
        command_prefix: crate::settings::DEFAULT_COMMAND_PREFIX.to_owned(),
        mention_trigger: crate::settings::DEFAULT_MENTION_TRIGGER.to_owned(),
        limits: crate::settings::LimitsConfig::default(),
        retry: crate::settings::RetryPolicyConfig::default(),
    }
}

#[test]
fn scrubs_all_secret_patterns_while_preserving_git_shas() {
    let sha = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
    let raw = format!(
        "commit {sha} using Bearer my-secret-jwt and ghp_1234567890abcdef and api_key=hunter2 and SECRETSPEC_ZULIP and AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"
    );
    let scrubbed = super::scrub_secrets(&raw);
    assert!(scrubbed.contains(sha));
    assert!(!scrubbed.contains("my-secret-jwt"));
    assert!(!scrubbed.contains("ghp_1234567890abcdef"));
    assert!(!scrubbed.contains("hunter2"));
    assert!(!scrubbed.contains("SECRETSPEC_ZULIP"));
    assert!(!scrubbed.contains("AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"));
    assert!(scrubbed.contains(super::REDACTED_TOKEN));
}

#[test]
fn coordination_events_route_and_round_trip_cleanly() {
    let cfg = sample_config();
    let claim = super::CoordinationEvent::Claim {
        claim_id: "claim-99".to_owned(),
        fence: 42,
        target: "OnixResearch/kiln".to_owned(),
        path: "crates/kiln-adapter-zulip".to_owned(),
        holder: "zulip:britton".to_owned(),
        host: Some("britton-desktop".to_owned()),
        purpose: "implement adapter with ghp_leakedsecret".to_owned(),
        eta_rfc3339: "2026-12-02T16:00:00Z".to_owned(),
    };
    let outbound = super::route_coordination_event(&claim, &cfg);
    assert_eq!(outbound.stream, "kiln-claims");
    assert_eq!(
        outbound.topic,
        "OnixResearch/kiln crates/kiln-adapter-zulip"
    );
    assert!(!outbound.content.contains("ghp_leakedsecret"));
    assert!(outbound.content.contains(super::REDACTED_TOKEN));

    let parsed =
        super::parse_coordination_message(&outbound.stream, &outbound.topic, &outbound.content)
            .unwrap_or_else(|| unreachable!());
    assert_eq!(parsed.verb, super::CoordinationVerb::Claim);
    assert_eq!(
        parsed.subject,
        "OnixResearch/kiln crates/kiln-adapter-zulip"
    );
    assert_eq!(parsed.fields.get("fence").map(String::as_str), Some("42"));

    let mt = super::CoordinationEvent::MergeTrain {
        repository: "OnixResearch/kiln".to_owned(),
        target_branch: "main".to_owned(),
        event_kind: "enqueued".to_owned(),
        pr_numbers: vec![101, 102],
        actor: Some("zulip:britton".to_owned()),
        details: Some("queued".to_owned()),
    };
    let mt_msg = super::route_coordination_event(&mt, &cfg);
    assert_eq!(mt_msg.stream, "kiln-merge-train");
    assert_eq!(mt_msg.topic, "OnixResearch/kiln -> main");
    let mt_parsed =
        super::parse_coordination_message(&mt_msg.stream, &mt_msg.topic, &mt_msg.content)
            .unwrap_or_else(|| unreachable!());
    assert_eq!(mt_parsed.verb, super::CoordinationVerb::MergeTrain);
}

#[test]
fn topic_truncation_is_utf8_safe_and_bounded() {
    let long = "OnixResearch/very-long-repository-name crates/deeply/nested/path/component/éééé";
    let topic = super::format_topic(long, 60);
    assert!(topic.len() <= 60);
    assert!(topic.ends_with("..."));
}

#[test]
fn watch_event_projects_claims_swarms_and_skips_bookmarks() {
    let cfg = sample_config();
    let bookmark = kiln_fleet_core::watch::WatchEvent {
        rv: 5,
        kind: kiln_fleet_core::watch::WatchEventKind::Bookmark,
        resource: kiln_fleet_core::watch::WatchResourceKind::Bookmark,
        key: "bookmark".to_owned(),
        observed_ms: 1_000,
        payload_json: None,
    };
    assert!(super::project_watch_event(&bookmark, &cfg).is_none());

    let claim = kiln_fleet_core::watch::WatchEvent {
        rv: 6,
        kind: kiln_fleet_core::watch::WatchEventKind::Added,
        resource: kiln_fleet_core::watch::WatchResourceKind::Claim,
        key: "claim-7".to_owned(),
        observed_ms: 2_000,
        payload_json: Some(
            r#"{"target":"OnixResearch/kiln","path":"crates/kiln-fleet","holder":"omp","fence":7,"purpose":"fix token Bearer secret123"}"#
                .to_owned(),
        ),
    };
    let projected = super::project_watch_event(&claim, &cfg).unwrap_or_else(|| unreachable!());
    assert_eq!(projected.stream, "kiln-claims");
    assert!(!projected.content.contains("secret123"));
}
