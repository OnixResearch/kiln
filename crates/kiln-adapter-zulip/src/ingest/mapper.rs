//! Pure BLAKE3 identity hashing and inbound message projection to WorkAdmitRequest.

struct ParsedDraft<'a> {
    explicit_repo: Option<String>,
    explicit_title: Option<String>,
    priority: kiln_fleet_core::wire_types::WorkPriority,
    budget_attempts: kiln_fleet_core::wire_types::AttemptBudget,
    permitted_paths: Vec<String>,
    is_interactive: bool,
    tenant: Option<kiln_fleet_core::wire_types::TenantId>,
    body_lines: Vec<&'a str>,
}

/// Compute the deterministic BLAKE3 [`kiln_types::ContentId`] for a messaging intake item.
///
/// # Errors
/// Returns [`super::IntakeError::IdentityFailed`] if framing fails.
pub fn compute_intake_content_id(
    site_url: &str,
    stream: &str,
    message_native_id: &str,
    repository: &kiln_fleet_core::wire_types::RepoSlug,
    title: &str,
) -> Result<kiln_types::ContentId, super::state::IntakeError> {
    let framed = kiln_types::encode_framed_parts(
        super::state::ZULIP_INTAKE_IDENTITY_DOMAIN,
        &[
            site_url.trim_end_matches('/').as_bytes(),
            stream.as_bytes(),
            message_native_id.as_bytes(),
            repository.as_str().as_bytes(),
            title.as_bytes(),
        ],
    )
    .map_err(|diag| super::state::IntakeError::IdentityFailed(diag.message))?;
    let digest = blake3::hash(&framed).to_hex().to_string();
    kiln_types::ContentId::from_blake3_hex(digest)
        .map_err(|diag| super::state::IntakeError::IdentityFailed(diag.message))
}

/// Project one provider-neutral [`kiln_provider_api::messaging::InboundMessage`] from
/// `config.streams.intake_stream` into a [`super::ZulipIntakeProjection`].
///
/// Returns `Ok(None)` when the message is from the bot itself or not in the
/// configured intake channel/stream.
///
/// # Errors
/// Returns [`super::IntakeError`] for unauthorized senders, missing/invalid repo,
/// malformed intake metadata headers, or embedded secrets.
pub fn project_inbound_intake(
    message: &kiln_provider_api::messaging::InboundMessage,
    config: &crate::settings::ZulipAdapterConfig,
) -> Result<Option<super::state::ZulipIntakeProjection>, super::state::IntakeError> {
    let sender = message.sender_id.as_str();
    let role = config.sender_role(sender);
    if role == crate::settings::SenderRole::SelfBot {
        return Ok(None);
    }
    let Some(stream) = message.channel.channel_name() else {
        return Ok(None);
    };
    if !stream.eq_ignore_ascii_case(&config.streams.intake_stream) {
        return Ok(None);
    }
    if role == crate::settings::SenderRole::Unauthorized {
        return Err(super::state::IntakeError::Unauthorized {
            sender: sender.to_owned(),
        });
    }
    if crate::relay::contains_secret_marker(&message.body) {
        return Err(super::state::IntakeError::SecretRejected);
    }

    let topic = message
        .thread
        .as_ref()
        .map_or("intake", |t| t.as_str())
        .trim();
    let draft = parse_intake_body(&message.body)?;
    build_projection(message, config, stream, topic, draft).map(Some)
}

/// Project one [`crate::protocol::ZulipMessage`] from `config.streams.intake_stream` into a
/// [`super::ZulipIntakeProjection`].
///
/// # Errors
/// Returns [`super::IntakeError`] on projection or authorization failure.
pub fn project_intake_message(
    message: &crate::protocol::ZulipMessage,
    config: &crate::settings::ZulipAdapterConfig,
) -> Result<Option<super::state::ZulipIntakeProjection>, super::state::IntakeError> {
    let inbound = message
        .to_inbound_message(None)
        .map_err(|err| super::state::IntakeError::IdentityFailed(err.to_string()))?;
    project_inbound_intake(&inbound, config)
}

fn parse_intake_body(body: &str) -> Result<ParsedDraft<'_>, super::state::IntakeError> {
    let line_count = body.lines().count();
    let mut draft = ParsedDraft {
        explicit_repo: None,
        explicit_title: None,
        priority: kiln_fleet_core::wire_types::WorkPriority::default_operator(),
        budget_attempts: kiln_fleet_core::wire_types::AttemptBudget::default_operator(),
        permitted_paths: Vec::with_capacity(super::state::MAX_PERMITTED_PATHS),
        is_interactive: true,
        tenant: None,
        body_lines: Vec::with_capacity(line_count),
    };
    for line in body.lines() {
        let is_header = apply_header_line(line.trim(), &mut draft)?;
        if !is_header {
            draft.body_lines.push(line);
        }
    }
    Ok(draft)
}

fn apply_header_line(
    trimmed: &str,
    draft: &mut ParsedDraft<'_>,
) -> Result<bool, super::state::IntakeError> {
    let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
        return Ok(false);
    };
    let val = raw_val.trim();
    match raw_key.to_ascii_lowercase().as_str() {
        "repo" => draft.explicit_repo = Some(val.to_owned()),
        "title" => draft.explicit_title = Some(val.to_owned()),
        "priority" => {
            draft.priority =
                kiln_fleet_core::wire_types::WorkPriority::parse(val).map_err(|detail| {
                    super::state::IntakeError::InvalidMetadata {
                        field: "priority",
                        detail,
                    }
                })?;
        }
        "budget" => {
            draft.budget_attempts = kiln_fleet_core::wire_types::AttemptBudget::parse(val)
                .map_err(|detail| super::state::IntakeError::InvalidMetadata {
                    field: "budget",
                    detail,
                })?;
        }
        "interactive" => draft.is_interactive = parse_bool_header(val)?,
        "tenant" => {
            draft.tenant = Some(kiln_fleet_core::wire_types::TenantId::parse(val).map_err(
                |detail| super::state::IntakeError::InvalidMetadata {
                    field: "tenant",
                    detail,
                },
            )?);
        }
        "paths" => {
            let parsed = parse_permitted_paths(val, draft.permitted_paths.len())?;
            draft.permitted_paths.extend(parsed);
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn parse_bool_header(val: &str) -> Result<bool, super::state::IntakeError> {
    match val.to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" => Ok(true),
        "false" | "no" | "0" => Ok(false),
        _ => Err(super::state::IntakeError::InvalidMetadata {
            field: "interactive",
            detail: "expected true or false".to_owned(),
        }),
    }
}

fn parse_permitted_paths(
    val: &str,
    existing_len: usize,
) -> Result<Vec<String>, super::state::IntakeError> {
    let mut added = Vec::with_capacity(super::state::MAX_PERMITTED_PATHS);
    for raw_path in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if existing_len.saturating_add(added.len()) >= super::state::MAX_PERMITTED_PATHS {
            return Err(super::state::IntakeError::InvalidMetadata {
                field: "paths",
                detail: format!(
                    "at most {} permitted paths allowed",
                    super::state::MAX_PERMITTED_PATHS
                ),
            });
        }
        added.push(raw_path.to_owned());
    }
    Ok(added)
}

fn build_projection(
    message: &kiln_provider_api::messaging::InboundMessage,
    config: &crate::settings::ZulipAdapterConfig,
    stream: &str,
    topic: &str,
    draft: ParsedDraft<'_>,
) -> Result<super::state::ZulipIntakeProjection, super::state::IntakeError> {
    let (topic_repo, topic_title) = parse_topic_repo_and_title(topic);
    let repo_raw = draft
        .explicit_repo
        .or(topic_repo)
        .or_else(|| config.topics.default_intake_repo.clone())
        .ok_or(super::state::IntakeError::MissingRepository)?;
    let repository = kiln_fleet_core::wire_types::RepoSlug::parse(&repo_raw)
        .map_err(super::state::IntakeError::InvalidRepository)?;

    let native_id = message.id.native_id.as_str();
    let raw_title = draft
        .explicit_title
        .filter(|t| !t.trim().is_empty())
        .or_else(|| (!topic_title.is_empty()).then_some(topic_title))
        .unwrap_or_else(|| format!("Chat intake #{native_id}"));
    let title = super::state::truncate_clean(
        &crate::relay::scrub_secrets(&raw_title),
        super::state::MAX_INTAKE_TITLE_BYTES,
    );

    let body_text = draft.body_lines.join("\n").trim().to_owned();
    let actor = crate::commands::zulip_actor(message.sender_id.as_str());
    let external_ref = message.id.clone();
    external_ref
        .validate()
        .map_err(|diag| super::state::IntakeError::IdentityFailed(diag.message))?;
    let content_id = compute_intake_content_id(
        &config.normalized_site_url(),
        stream,
        native_id,
        &repository,
        &title,
    )?;

    let namespace = external_ref.provider_namespace.as_str();
    let raw_outcome = if body_text.is_empty() {
        format!(
            "Chat intake from {actor} ({stream}/{topic}, {namespace} message #{native_id}, content_id={})",
            content_id.as_str()
        )
    } else {
        format!(
            "{}\n\n[source: {namespace} message #{native_id} by {actor}, content_id={}]",
            crate::relay::scrub_secrets(&body_text),
            content_id.as_str()
        )
    };
    let requested_outcome =
        super::state::truncate_clean(&raw_outcome, super::state::MAX_INTAKE_OUTCOME_BYTES);

    let request = kiln_fleet_core::wire_types::WorkAdmitRequest {
        repository,
        title,
        requested_outcome,
        priority: draft.priority,
        permitted_paths: draft.permitted_paths,
        interactive: draft.is_interactive,
        budget_attempts: draft.budget_attempts,
        tenant: draft.tenant,
    };

    Ok(super::state::ZulipIntakeProjection {
        external_ref,
        content_id,
        actor,
        stream: stream.to_owned(),
        topic: topic.to_owned(),
        request,
    })
}

fn parse_topic_repo_and_title(topic: &str) -> (Option<String>, String) {
    let trimmed = topic.trim();
    if let Some(after_open) = trimmed.strip_prefix('[')
        && let Some((candidate, rest)) = after_open.split_once(']')
        && kiln_fleet_core::wire_types::RepoSlug::parse(candidate.trim()).is_ok()
    {
        return (Some(candidate.trim().to_owned()), rest.trim().to_owned());
    }
    if let Some((candidate, rest)) = trimmed.split_once(':')
        && kiln_fleet_core::wire_types::RepoSlug::parse(candidate.trim()).is_ok()
    {
        return (Some(candidate.trim().to_owned()), rest.trim().to_owned());
    }
    (None, trimmed.to_owned())
}
