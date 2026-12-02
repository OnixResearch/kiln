//! Announce, swarm, and merge-train formatting helpers for coordination routing.

pub(super) fn format_announce_event(
    event: &super::records::CoordinationEvent,
    config: &crate::settings::ZulipAdapterConfig,
    max_topic: u32,
) -> (String, String, String) {
    let super::records::CoordinationEvent::Announce {
        phase,
        summary,
        actor,
        detail,
    } = event
    else {
        return (
            config.streams.announce_stream.clone(),
            "general".to_owned(),
            String::new(),
        );
    };
    let mut lines = vec![
        format!("**ANNOUNCE** `{phase}`"),
        format!("actor: `{actor}`"),
        format!("summary: {}", super::sanitize::scrub_secrets(summary)),
    ];
    if let Some(detail) = detail {
        lines.push(format!(
            "detail: {}",
            super::sanitize::scrub_secrets(detail)
        ));
    }
    (
        config.streams.announce_stream.clone(),
        super::sanitize::format_topic(&config.topics.announce_topic, max_topic),
        lines.join("\n"),
    )
}

pub(super) fn format_swarm_event(
    stream: &str,
    max_topic: u32,
    header: (&str, &str, &str),
    members: &[String],
) -> (String, String, String) {
    let (swarm_id, phase, summary) = header;
    let mut lines = vec![
        format!("**SWARM** `{swarm_id}`"),
        format!("phase: `{phase}`"),
        format!("summary: {}", super::sanitize::scrub_secrets(summary)),
    ];
    if !members.is_empty() {
        lines.push(format!("members: {}", members.join(", ")));
    }
    (
        stream.to_owned(),
        super::sanitize::format_topic(swarm_id, max_topic),
        lines.join("\n"),
    )
}

pub(super) fn format_merge_train_event(
    event: &super::records::CoordinationEvent,
    stream: &str,
    max_topic: u32,
) -> (String, String, String) {
    let super::records::CoordinationEvent::MergeTrain {
        repository,
        target_branch,
        event_kind,
        pr_numbers,
        actor,
        details,
    } = event
    else {
        return (stream.to_owned(), "general".to_owned(), String::new());
    };
    let prs = if pr_numbers.is_empty() {
        "none".to_owned()
    } else {
        pr_numbers
            .iter()
            .map(|pr| format!("#{pr}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut lines = vec![
        format!("**MERGE_TRAIN** `{repository} -> {target_branch}`"),
        format!("event: `{event_kind}`"),
        format!("prs: {prs}"),
    ];
    if let Some(actor) = actor {
        lines.push(format!("actor: `{actor}`"));
    }
    if let Some(details) = details {
        lines.push(format!(
            "details: {}",
            super::sanitize::scrub_secrets(details)
        ));
    }
    (
        stream.to_owned(),
        super::sanitize::format_topic(&format!("{repository} -> {target_branch}"), max_topic),
        lines.join("\n"),
    )
}
