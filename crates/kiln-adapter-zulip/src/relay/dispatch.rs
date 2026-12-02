//! Pure coordination event routing to Zulip streams.

/// Route and render one structured [`super::CoordinationEvent`] into a scrubbed,
/// bounded [`super::ZulipOutboundMessage`].
#[must_use]
pub fn route_coordination_event(
    event: &super::records::CoordinationEvent,
    config: &crate::settings::ZulipAdapterConfig,
) -> super::records::ZulipOutboundMessage {
    let max_topic = u32::from(config.topics.max_topic_bytes);
    let max_body = u32::from(config.limits.max_message_bytes);
    let (stream, topic, body) = format_event_route(event, config, max_topic);
    super::records::ZulipOutboundMessage {
        stream,
        topic,
        content: super::sanitize::bound_and_scrub_content(&body, max_body),
    }
}

fn format_event_route(
    event: &super::records::CoordinationEvent,
    config: &crate::settings::ZulipAdapterConfig,
    max_topic: u32,
) -> (String, String, String) {
    match event {
        super::records::CoordinationEvent::Claim { .. }
        | super::records::CoordinationEvent::Renew { .. } => {
            format_claim_or_renew(event, &config.streams.claims_stream, max_topic)
        }
        super::records::CoordinationEvent::Release { .. }
        | super::records::CoordinationEvent::Handoff { .. } => {
            format_release_or_handoff(event, &config.streams.claims_stream, max_topic)
        }
        super::records::CoordinationEvent::Decision {
            decision_id,
            attempt_id,
            summary,
            question,
        } => (
            config.streams.general_stream.clone(),
            super::sanitize::format_topic(&format!("decision {decision_id}"), max_topic),
            [
                format!("**DECISION** `{decision_id}`"),
                format!("attempt_id: `{attempt_id}`"),
                format!("summary: {}", super::sanitize::scrub_secrets(summary)),
                format!("question: {}", super::sanitize::scrub_secrets(question)),
            ]
            .join("\n"),
        ),
        super::records::CoordinationEvent::Announce { .. } => {
            super::broadcast::format_announce_event(event, config, max_topic)
        }
        super::records::CoordinationEvent::Swarm {
            swarm_id,
            phase,
            summary,
            members,
        } => super::broadcast::format_swarm_event(
            &config.streams.swarms_stream,
            max_topic,
            (swarm_id, phase, summary),
            members,
        ),
        super::records::CoordinationEvent::MergeTrain { .. } => {
            super::broadcast::format_merge_train_event(
                event,
                &config.streams.merge_train_stream,
                max_topic,
            )
        }
    }
}

fn format_claim_or_renew(
    event: &super::records::CoordinationEvent,
    stream: &str,
    max_topic: u32,
) -> (String, String, String) {
    match event {
        super::records::CoordinationEvent::Claim {
            claim_id,
            fence,
            target,
            path,
            holder,
            host,
            purpose,
            eta_rfc3339,
        } => {
            let mut lines = vec![
                format!("**CLAIM** `{target} {path}`"),
                format!("claim_id: `{claim_id}`"),
                format!("fence: `{fence}`"),
                format!("holder: `{holder}`"),
            ];
            if let Some(host) = host {
                lines.push(format!("host: `{host}`"));
            }
            lines.push(format!("eta: `{eta_rfc3339}`"));
            lines.push(format!(
                "purpose: {}",
                super::sanitize::scrub_secrets(purpose)
            ));
            (
                stream.to_owned(),
                super::sanitize::format_topic(&format!("{target} {path}"), max_topic),
                lines.join("\n"),
            )
        }
        super::records::CoordinationEvent::Renew {
            claim_id,
            fence,
            target,
            path,
            holder,
            eta_rfc3339,
        } => (
            stream.to_owned(),
            super::sanitize::format_topic(&format!("{target} {path}"), max_topic),
            [
                format!("**RENEW** `{target} {path}`"),
                format!("claim_id: `{claim_id}`"),
                format!("fence: `{fence}`"),
                format!("holder: `{holder}`"),
                format!("eta: `{eta_rfc3339}`"),
            ]
            .join("\n"),
        ),
        super::records::CoordinationEvent::Release { .. }
        | super::records::CoordinationEvent::Handoff { .. }
        | super::records::CoordinationEvent::Decision { .. }
        | super::records::CoordinationEvent::Announce { .. }
        | super::records::CoordinationEvent::Swarm { .. }
        | super::records::CoordinationEvent::MergeTrain { .. } => {
            (stream.to_owned(), "general".to_owned(), String::new())
        }
    }
}

fn format_release_or_handoff(
    event: &super::records::CoordinationEvent,
    stream: &str,
    max_topic: u32,
) -> (String, String, String) {
    match event {
        super::records::CoordinationEvent::Release {
            claim_id,
            fence,
            target,
            path,
            holder,
            note,
        } => {
            let mut lines = vec![
                format!("**RELEASE** `{target} {path}`"),
                format!("claim_id: `{claim_id}`"),
                format!("fence: `{fence}`"),
                format!("holder: `{holder}`"),
            ];
            if let Some(note) = note {
                lines.push(format!("note: {}", super::sanitize::scrub_secrets(note)));
            }
            (
                stream.to_owned(),
                super::sanitize::format_topic(&format!("{target} {path}"), max_topic),
                lines.join("\n"),
            )
        }
        super::records::CoordinationEvent::Handoff {
            attempt_id,
            fence,
            target,
            commit,
            holder,
            summary,
        } => {
            let mut lines = vec![
                format!("**HANDOFF** `{target}`"),
                format!("attempt_id: `{attempt_id}`"),
                format!("fence: `{fence}`"),
                format!("commit: `{commit}`"),
                format!("holder: `{holder}`"),
            ];
            if let Some(summary) = summary {
                lines.push(format!(
                    "summary: {}",
                    super::sanitize::scrub_secrets(summary)
                ));
            }
            (
                stream.to_owned(),
                super::sanitize::format_topic(target, max_topic),
                lines.join("\n"),
            )
        }
        super::records::CoordinationEvent::Claim { .. }
        | super::records::CoordinationEvent::Renew { .. }
        | super::records::CoordinationEvent::Decision { .. }
        | super::records::CoordinationEvent::Announce { .. }
        | super::records::CoordinationEvent::Swarm { .. }
        | super::records::CoordinationEvent::MergeTrain { .. } => {
            (stream.to_owned(), "general".to_owned(), String::new())
        }
    }
}
