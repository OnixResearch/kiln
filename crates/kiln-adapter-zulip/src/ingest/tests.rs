//! Unit tests for pure Zulip-to-Work intake projection and deduplication.

fn sample_config() -> crate::settings::ZulipAdapterConfig {
    crate::sample_test_config(true)
}

fn sample_message(
    id: u64,
    sender: &str,
    topic: &str,
    content: &str,
) -> crate::protocol::ZulipMessage {
    crate::protocol::ZulipMessage {
        id,
        sender_id: 12,
        sender_email: sender.to_owned(),
        sender_full_name: "Alice".to_owned(),
        recipient: crate::protocol::MessageRecipient::Stream {
            stream: "kiln-intake".to_owned(),
            topic: topic.to_owned(),
        },
        content: content.to_owned(),
        timestamp: 1_700_000_000,
    }
}

#[test]
fn projects_thread_with_deterministic_blake3_identity_and_dedup() {
    let cfg = sample_config();
    let msg = sample_message(
        555,
        "alice@onix.dev",
        "[OnixResearch/kiln] Add Zulip bridge",
        "priority: 80\npaths: crates/kiln-adapter-zulip, flake.nix\nImplement event queue reconnect.",
    );
    let first = super::project_intake_message(&msg, &cfg)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());
    let second = super::project_intake_message(&msg, &cfg)
        .unwrap_or_else(|_| unreachable!())
        .unwrap_or_else(|| unreachable!());

    assert_eq!(first.content_id, second.content_id);
    assert_eq!(first.external_ref.provider_namespace.as_str(), "zulip");
    assert_eq!(first.external_ref.native_kind.as_str(), "message");
    assert_eq!(first.external_ref.native_id.as_str(), "555");
    assert_eq!(first.request.repository.as_str(), "onixresearch/kiln");
    assert_eq!(first.request.title, "Add Zulip bridge");
    assert_eq!(first.request.priority.get(), 80);
    assert_eq!(
        first.request.permitted_paths,
        vec!["crates/kiln-adapter-zulip", "flake.nix"]
    );

    let mut dedup = super::IntakeDeduplicator::new(16);
    assert!(dedup.admit(&first));
    assert!(!dedup.admit(&second));
}

#[test]
fn rejects_unauthorized_and_secret_bearing_messages() {
    let cfg = sample_config();
    let unauth = sample_message(1, "stranger@evil.com", "[OnixResearch/kiln] Hi", "work");
    assert!(matches!(
        super::project_intake_message(&unauth, &cfg),
        Err(super::IntakeError::Unauthorized { .. })
    ));

    let leaky = sample_message(
        2,
        "alice@onix.dev",
        "[OnixResearch/kiln] Leak",
        "use ghp_secret1234567890",
    );
    assert_eq!(
        super::project_intake_message(&leaky, &cfg),
        Err(super::IntakeError::SecretRejected)
    );
}
