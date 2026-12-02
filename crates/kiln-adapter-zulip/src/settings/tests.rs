//! Unit tests for pure adapter configuration validation.

fn sample_profile() -> super::ZulipAdapterConfig {
    super::ZulipAdapterConfig {
        schema: super::ZULIP_CONFIG_SCHEMA.to_owned(),
        enabled: true,
        site_url: "https://chat.onix.dev".to_owned(),
        allow_insecure_local_http: false,
        bot_email: "kiln-bot@onix.dev".to_owned(),
        api_key_file: std::path::PathBuf::from("/run/secrets/zulip-api-key"),
        streams: super::StreamRoutingConfig::default(),
        topics: super::TopicFormattingConfig::default(),
        allowed_senders: std::collections::BTreeSet::from(["alice@onix.dev".to_owned()]),
        admin_senders: std::collections::BTreeSet::from(["britton@onix.dev".to_owned()]),
        command_prefix: super::DEFAULT_COMMAND_PREFIX.to_owned(),
        mention_trigger: super::DEFAULT_MENTION_TRIGGER.to_owned(),
        limits: super::LimitsConfig::default(),
        retry: super::RetryPolicyConfig::default(),
    }
}

#[test]
fn valid_https_profile_is_admitted() {
    let cfg = sample_profile();
    assert!(cfg.validate().is_ok());
    assert_eq!(cfg.normalized_site_url(), "https://chat.onix.dev");
}

#[test]
fn plain_http_rejected_by_default_and_for_remote_hosts() {
    let mut cfg = sample_profile();
    cfg.site_url = "http://127.0.0.1:9991".to_owned();
    assert!(cfg.validate().is_err());

    cfg.allow_insecure_local_http = true;
    assert!(cfg.validate().is_ok());

    cfg.site_url = "http://localhost:9991".to_owned();
    assert!(cfg.validate().is_ok());

    cfg.site_url = "http://chat.onix.dev".to_owned();
    assert!(cfg.validate().is_err());
}

#[test]
fn embedded_credentials_and_relative_key_paths_rejected() {
    let mut with_creds = sample_profile();
    with_creds.site_url = "https://user:pass@chat.onix.dev".to_owned();
    assert!(with_creds.validate().is_err());

    let mut rel_key = sample_profile();
    rel_key.api_key_file = std::path::PathBuf::from("secrets/key");
    assert!(rel_key.validate().is_err());
}

#[test]
fn api_key_redacts_in_debug_and_display_and_rejects_bad_input() {
    let key =
        super::ApiKey::parse("super-secret-zulip-key-123\n").unwrap_or_else(|_| unreachable!());
    assert_eq!(format!("{key:?}"), "ApiKey(<redacted>)");
    assert_eq!(format!("{key}"), "<redacted>");
    assert_eq!(key.expose(), "super-secret-zulip-key-123");

    assert!(super::ApiKey::parse("").is_err());
    assert!(super::ApiKey::parse("   \n  ").is_err());
    assert!(super::ApiKey::parse("has space").is_err());
    assert!(super::ApiKey::parse("line1\nline2").is_err());
}

#[test]
fn sender_role_is_fail_closed_and_ignores_self() {
    let cfg = sample_profile();
    assert_eq!(
        cfg.sender_role("KILN-BOT@onix.dev"),
        super::SenderRole::SelfBot
    );
    assert_eq!(
        cfg.sender_role("Britton@Onix.dev"),
        super::SenderRole::Admin
    );
    assert_eq!(
        cfg.sender_role("alice@onix.dev"),
        super::SenderRole::AllowedReader
    );
    assert_eq!(
        cfg.sender_role("mallory@evil.com"),
        super::SenderRole::Unauthorized
    );
    assert_eq!(cfg.sender_role(""), super::SenderRole::Unauthorized);
}

#[test]
fn retry_and_limit_bounds_rejected_when_out_of_range() {
    let mut cfg = sample_profile();
    cfg.retry.base_backoff_ms = 5_000;
    cfg.retry.max_backoff_ms = 1_000;
    assert!(cfg.validate().is_err());

    let mut cfg2 = sample_profile();
    cfg2.topics.max_topic_bytes = 128;
    assert!(cfg2.validate().is_err());

    let mut cfg3 = sample_profile();
    cfg3.limits.max_message_bytes = 50_000;
    assert!(cfg3.validate().is_err());
}
