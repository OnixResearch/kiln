//! Trigger stripping, sender normalization, fail-closed routing, and top-level verb dispatch.

/// Normalize a Zulip sender email into Kiln's canonical `zulip:<user>` actor tag.
#[must_use]
pub fn zulip_actor(sender_email: &str) -> String {
    let local = sender_email
        .trim()
        .split_once('@')
        .map_or(sender_email.trim(), |(l, _)| l);
    let sanitized: String = local
        .chars()
        .map(|c| {
            let lower = c.to_ascii_lowercase();
            if lower.is_ascii_alphanumeric() || matches!(lower, '.' | '_' | '-') {
                lower
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    if sanitized.is_empty() {
        "zulip:unknown".to_owned()
    } else {
        format!("zulip:{sanitized}")
    }
}

/// Strip the configured `/kiln` prefix or `@kiln` / `@**kiln**` mention trigger.
///
/// Returns `Some(rest)` when the message is addressed to Kiln, or `None` otherwise.
#[must_use]
pub fn strip_command_trigger<'a>(
    content: &'a str,
    config: &crate::settings::ZulipAdapterConfig,
) -> Option<&'a str> {
    let trimmed = content.trim();
    if let Some(rest) = strip_prefix_word(trimmed, &config.command_prefix) {
        return Some(rest);
    }
    if let Some(rest) = strip_prefix_word(trimmed, &config.mention_trigger) {
        return Some(rest);
    }
    let trigger_name = config
        .mention_trigger
        .strip_prefix('@')
        .unwrap_or(&config.mention_trigger);
    for opener in ["@**", "@_**"] {
        if let Some(after_open) = trimmed.strip_prefix(opener)
            && let Some((mention, after_close)) = after_open.split_once("**")
        {
            let mention_head = mention.split('|').next().unwrap_or(mention).trim();
            if mention_head.eq_ignore_ascii_case(trigger_name)
                || mention_head
                    .to_ascii_lowercase()
                    .starts_with(&trigger_name.to_ascii_lowercase())
            {
                let rest = after_close.trim_start_matches([':', ',', ' ']);
                return Some(rest.trim());
            }
        }
    }
    None
}

fn strip_prefix_word<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    if input.len() < prefix.len() {
        return None;
    }
    let head = input.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let tail = input.get(prefix.len()..)?;
    if tail.is_empty() {
        return Some("");
    }
    let first = tail.chars().next()?;
    if first.is_whitespace() || first == ':' {
        Some(tail.trim_start_matches([':', ' ', '\t', '\n']))
    } else {
        None
    }
}

/// Evaluate a provider-neutral [`kiln_provider_api::messaging::InboundMessage`] through
/// self-loop suppression, trigger detection, command parsing, fail-closed authorization,
/// and Fleet API planning.
#[must_use]
pub fn route_inbound_message(
    message: &kiln_provider_api::messaging::InboundMessage,
    config: &crate::settings::ZulipAdapterConfig,
) -> super::model::CommandRouteDecision {
    route_sender_and_content(message.sender_id.as_str(), &message.body, config)
}

/// Evaluate an incoming [`crate::protocol::ZulipMessage`] through self-loop suppression, trigger
/// detection, command parsing, fail-closed authorization, and Fleet API planning.
#[must_use]
pub fn route_operator_message(
    message: &crate::protocol::ZulipMessage,
    config: &crate::settings::ZulipAdapterConfig,
) -> super::model::CommandRouteDecision {
    route_sender_and_content(&message.sender_email, &message.content, config)
}

fn route_sender_and_content(
    sender_email: &str,
    content: &str,
    config: &crate::settings::ZulipAdapterConfig,
) -> super::model::CommandRouteDecision {
    let role = config.sender_role(sender_email);
    if role == crate::settings::SenderRole::SelfBot {
        return super::model::CommandRouteDecision::IgnoreSelf;
    }
    let Some(command_body) = strip_command_trigger(content, config) else {
        return super::model::CommandRouteDecision::NotCommand;
    };

    let max_bytes = u32::from(config.limits.max_message_bytes);
    let actor = zulip_actor(sender_email);
    if role == crate::settings::SenderRole::Unauthorized {
        return super::model::CommandRouteDecision::Denied {
            actor,
            reply: crate::relay::bound_and_scrub_content(
                "Unauthorized: your account is not in Kiln's `allowed_senders` allowlist.",
                max_bytes,
            ),
            reaction: super::model::CommandReaction::Failed,
        };
    }

    let command = match parse_operator_command(command_body) {
        Ok(cmd) => cmd,
        Err(reason) => {
            let reply = format!(
                "Invalid command: {reason}\n\n{}",
                super::requests::concise_help_markdown()
            );
            return super::model::CommandRouteDecision::Malformed {
                actor,
                reply: crate::relay::bound_and_scrub_content(&reply, max_bytes),
                reaction: super::model::CommandReaction::Failed,
            };
        }
    };

    if command.privilege() == super::model::CommandPrivilege::AdminWrite
        && role != crate::settings::SenderRole::Admin
    {
        return super::model::CommandRouteDecision::Denied {
            actor,
            reply: crate::relay::bound_and_scrub_content(
                "Admin authorization required: this command mutates Kiln Fleet state and is restricted to `admin_senders`.",
                max_bytes,
            ),
            reaction: super::model::CommandReaction::Failed,
        };
    }

    let action = super::requests::plan_fleet_action(&command, &actor);
    super::model::CommandRouteDecision::Authorized {
        actor,
        command,
        action: Box::new(action),
    }
}

/// Parse the argument text following `/kiln` or `@kiln`.
///
/// # Errors
/// Returns a concise diagnostic when the verb or arguments are malformed.
pub fn parse_operator_command(raw: &str) -> Result<super::model::OperatorCommand, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(super::model::OperatorCommand::Help);
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let Some((verb_raw, rest)) = tokens.split_first() else {
        return Ok(super::model::OperatorCommand::Help);
    };
    let verb = verb_raw.to_ascii_lowercase();

    match verb.as_str() {
        "help" | "-h" | "--help" => Ok(super::model::OperatorCommand::Help),
        "health" => super::clauses::ensure_no_extra_args("health", rest)
            .map(|()| super::model::OperatorCommand::Health),
        "status" => super::clauses::ensure_no_extra_args("status", rest)
            .map(|()| super::model::OperatorCommand::Status),
        "machines" => super::clauses::ensure_no_extra_args("machines", rest)
            .map(|()| super::model::OperatorCommand::Machines),
        "claims" => super::clauses::ensure_no_extra_args("claims", rest)
            .map(|()| super::model::OperatorCommand::Claims),
        "swarms" => super::clauses::ensure_no_extra_args("swarms", rest)
            .map(|()| super::model::OperatorCommand::Swarms),
        "projects" => super::clauses::ensure_no_extra_args("projects", rest)
            .map(|()| super::model::OperatorCommand::Projects),
        "work" => match rest {
            [] => Ok(super::model::OperatorCommand::Work { repo: None }),
            [repo_raw] => Ok(super::model::OperatorCommand::Work {
                repo: Some(kiln_fleet_core::wire_types::RepoSlug::parse(repo_raw)?),
            }),
            _ => Err("usage: `work [owner/repo]`".to_owned()),
        },
        "merge-train" => match rest {
            [] | ["status"] => Ok(super::model::OperatorCommand::MergeTrainStatus),
            _ => super::clauses::parse_merge_subcommand(rest),
        },
        "merge" => super::clauses::parse_merge_subcommand(rest),
        "pause" => {
            let Some((host_raw, reason_tokens)) = rest.split_first() else {
                return Err("usage: `pause <host> [reason]`".to_owned());
            };
            let host = kiln_fleet_core::wire_types::MachineLabel::parse(host_raw)?;
            let reason = super::clauses::join_optional_bounded(reason_tokens, "reason")?;
            Ok(super::model::OperatorCommand::PauseHost { host, reason })
        }
        "resume" => match rest {
            [host_raw] => Ok(super::model::OperatorCommand::ResumeHost {
                host: kiln_fleet_core::wire_types::MachineLabel::parse(host_raw)?,
            }),
            _ => Err("usage: `resume <host>`".to_owned()),
        },
        "claim" => super::clauses::parse_claim_command(rest),
        "release" => super::clauses::parse_release_command(rest),
        "admit" => {
            let Some((repo_raw, title_tokens)) = rest.split_first() else {
                return Err("usage: `admit <owner/repo> <title>`".to_owned());
            };
            let repository = kiln_fleet_core::wire_types::RepoSlug::parse(repo_raw)?;
            let title = super::clauses::join_required_bounded(title_tokens, "title")?;
            Ok(super::model::OperatorCommand::AdmitWork { repository, title })
        }
        "launch-cairn" => super::clauses::parse_launch_cairn_command(rest),
        other => Err(format!("unknown subcommand `{other}`")),
    }
}
