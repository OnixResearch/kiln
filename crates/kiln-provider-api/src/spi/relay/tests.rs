fn limited_caps() -> crate::spi::chat::MessagingCapabilities {
    crate::spi::chat::MessagingCapabilities {
        contract_version: crate::spi::chat::MESSAGING_PORT_CONTRACT_VERSION_V1,
        supports_topics: false,
        supports_edit: false,
        supports_reactions: false,
        supports_long_poll: false,
        supports_direct_messages: false,
        max_message_bytes: 512,
        max_topic_bytes: 60,
    }
}

#[test]
fn unsupported_capabilities_fail_closed_before_effects() {
    let caps = limited_caps();
    let ch =
        crate::spi::chat::ChannelRef::channel("kiln-claims").unwrap_or_else(|_| unreachable!());
    let dm = crate::spi::chat::ChannelRef::direct(vec!["alice@onix.dev".to_owned()])
        .unwrap_or_else(|_| unreachable!());
    let topic =
        crate::spi::chat::ThreadKey::new("OnixResearch/kiln .").unwrap_or_else(|_| unreachable!());
    let ext = kiln_core::types::ExternalRef::new("provider", "message", "1")
        .unwrap_or_else(|_| unreachable!());

    let with_topic = super::OutboundMessage::new(ch.clone(), Some(topic), "hello");
    assert!(matches!(
        caps.check_post(&with_topic),
        Err(crate::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));

    let with_dm = super::OutboundMessage::new(dm, None, "hello");
    assert!(matches!(
        caps.check_post(&with_dm),
        Err(crate::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));

    assert!(matches!(
        caps.check_edit(&ext, "updated"),
        Err(crate::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));

    assert!(matches!(
        caps.check_react(&ext, "check"),
        Err(crate::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));

    let long_poll_cur =
        super::MessageCursor::new(None, "0", true).unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        caps.check_poll(Some(&long_poll_cur), 10),
        Err(crate::PortFailure::Domain(ref d)) if d.code == "unsupported_capability"
    ));

    let oversized = super::OutboundMessage::new(ch, None, "x".repeat(513));
    assert!(matches!(
        caps.check_post(&oversized),
        Err(crate::PortFailure::Domain(ref d)) if d.code == "message_bound_exceeded"
    ));
}

#[test]
fn full_capabilities_admit_valid_messages_and_reject_invalid_inputs() {
    let caps = crate::spi::chat::MessagingCapabilities {
        contract_version: crate::spi::chat::MESSAGING_PORT_CONTRACT_VERSION_V1,
        supports_topics: true,
        supports_edit: true,
        supports_reactions: true,
        supports_long_poll: true,
        supports_direct_messages: true,
        max_message_bytes: 10_000,
        max_topic_bytes: 60,
    };
    let ch =
        crate::spi::chat::ChannelRef::channel("kiln-claims").unwrap_or_else(|_| unreachable!());
    let topic =
        crate::spi::chat::ThreadKey::new("OnixResearch/kiln .").unwrap_or_else(|_| unreachable!());
    let ext = kiln_core::types::ExternalRef::new("provider", "message", "42")
        .unwrap_or_else(|_| unreachable!());

    assert!(
        caps.check_post(&super::OutboundMessage::new(ch.clone(), Some(topic), "hi"))
            .is_ok()
    );
    assert!(caps.check_edit(&ext, "edited").is_ok());
    assert!(caps.check_react(&ext, "check").is_ok());
    assert!(caps.check_poll(None, 25).is_ok());

    let long_topic =
        crate::spi::chat::ThreadKey::new("t".repeat(61)).unwrap_or_else(|_| unreachable!());
    assert!(matches!(
        caps.check_post(&super::OutboundMessage::new(ch, Some(long_topic), "hi")),
        Err(crate::PortFailure::Domain(ref d)) if d.code == "topic_bound_exceeded"
    ));
    assert!(caps.check_poll(None, 0).is_err());
    assert!(caps.check_react(&ext, "bad emoji!").is_err());
}
