//! Pure interactive Zulip operator command parser, fail-closed authorizer,
//! Kiln Fleet API request planner, and bounded Markdown reply formatter.
//!
//! Recognizes `/kiln ...` and `@kiln ...` (including Zulip's native `@**kiln**`
//! / `@_**kiln**` mention syntax), enforces read vs. admin-write allowlists,
//! suppresses the bot's own messages to prevent loops, and maps commands to
//! exact Kiln Fleet `/v1/*` requests tagged with `actor = "zulip:<sender>"`.

use kiln_fleet_core::wire_types::{
    AttemptBudget, MachineLabel, MergeTrainDequeueRequest, MergeTrainFlushRequest,
    MergeTrainPauseRequest, MergeTrainResumeRequest, RepoSlug, SlurmCairnDagLaunchRequest,
    WorkAdmitRequest, WorkPriority,
};
use kiln_provider_api::messaging::InboundMessage;
use serde_json::{Value, json};

use crate::config::{SenderRole, ZulipAdapterConfig};
use crate::mirror::bound_and_scrub_content;
use crate::protocol::ZulipMessage;

/// Maximum byte length of a free-text command argument (purpose, reason, title, note).
pub const MAX_COMMAND_ARG_BYTES: usize = 512;
/// Maximum rows rendered in a Markdown summary table reply.
pub const MAX_TABLE_ROWS: usize = 25;

/// Emoji reaction feedback posted on operator command messages.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandReaction {
    Acknowledged,
    Succeeded,
    Failed,
}

impl CommandReaction {
    #[must_use]
    pub const fn emoji_name(self) -> &'static str {
        match self {
            Self::Acknowledged => "eyes",
            Self::Succeeded => "check",
            Self::Failed => "x",
        }
    }
}

/// Required authorization tier for an [`OperatorCommand`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CommandPrivilege {
    Read,
    AdminWrite,
}

/// Typed interactive operator command parsed from a Zulip message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OperatorCommand {
    Help,
    Health,
    Status,
    Machines,
    Claims,
    Work {
        repo: Option<RepoSlug>,
    },
    MergeTrainStatus,
    Swarms,
    Projects,
    PauseHost {
        host: MachineLabel,
        reason: Option<String>,
    },
    ResumeHost {
        host: MachineLabel,
    },
    Claim {
        scope: String,
        purpose: String,
        lease_minutes: Option<u64>,
    },
    Release {
        claim_id: String,
        fence: Option<u64>,
        note: Option<String>,
    },
    AdmitWork {
        repository: RepoSlug,
        title: String,
    },
    MergeEnqueue {
        pr_number: u64,
        repository: RepoSlug,
        head_sha: String,
        author: Option<String>,
        target_branch: Option<String>,
        reviewed: bool,
    },
    MergeDequeue {
        pr_number: u64,
        reason: Option<String>,
    },
    MergePause {
        reason: Option<String>,
    },
    MergeResume,
    MergeFlush,
    LaunchCairn {
        repository: RepoSlug,
        live: bool,
        agent: Option<String>,
        root: Option<String>,
    },
}

impl OperatorCommand {
    /// Whether this command only observes state or mutates/steers Kiln Fleet.
    #[must_use]
    pub const fn privilege(&self) -> CommandPrivilege {
        match self {
            Self::Help
            | Self::Health
            | Self::Status
            | Self::Machines
            | Self::Claims
            | Self::Work { .. }
            | Self::MergeTrainStatus
            | Self::Swarms
            | Self::Projects => CommandPrivilege::Read,
            Self::PauseHost { .. }
            | Self::ResumeHost { .. }
            | Self::Claim { .. }
            | Self::Release { .. }
            | Self::AdmitWork { .. }
            | Self::MergeEnqueue { .. }
            | Self::MergeDequeue { .. }
            | Self::MergePause { .. }
            | Self::MergeResume
            | Self::MergeFlush
            | Self::LaunchCairn { .. } => CommandPrivilege::AdminWrite,
        }
    }
}

/// Pure Kiln Fleet HTTP call planned from an authorized [`OperatorCommand`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlannedFleetAction {
    /// Reply directly without calling Kiln (e.g. `help`).
    DirectReply(String),
    /// Issue a single HTTP call to Kiln Fleet.
    HttpCall {
        method: &'static str,
        path_and_query: String,
        body: Option<Value>,
        command_kind: &'static str,
    },
    /// Release a claim; when `fence` is `None`, the shell first fetches
    /// `GET /v1/claims` to resolve the active claim's exact fence.
    ResolveAndReleaseClaim {
        claim_id: String,
        fence: Option<u64>,
        note: Option<String>,
    },
}

/// Complete pure evaluation result for an incoming Zulip message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CommandRouteDecision {
    /// Message came from the bridge's own bot account — ignore silently.
    IgnoreSelf,
    /// Message does not start with the configured command prefix or mention trigger.
    NotACommand,
    /// Sender is not authorized for this command (fail-closed).
    Denied {
        actor: String,
        reply: String,
        reaction: CommandReaction,
    },
    /// Trigger matched, but command arguments were malformed; returns concise help.
    Malformed {
        actor: String,
        reply: String,
        reaction: CommandReaction,
    },
    /// Authorized command ready for execution against Kiln Fleet.
    Authorized {
        actor: String,
        command: OperatorCommand,
        action: PlannedFleetAction,
    },
}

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
pub fn strip_command_trigger<'a>(content: &'a str, config: &ZulipAdapterConfig) -> Option<&'a str> {
    let trimmed = content.trim();
    if let Some(rest) = strip_prefix_word(trimmed, &config.command_prefix) {
        return Some(rest);
    }
    if let Some(rest) = strip_prefix_word(trimmed, &config.mention_trigger) {
        return Some(rest);
    }
    // Support Zulip native mentions: `@**kiln** ...` or `@_**kiln** ...`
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

/// Evaluate a provider-neutral [`InboundMessage`] through self-loop suppression,
/// trigger detection, command parsing, fail-closed authorization, and Fleet API planning.
#[must_use]
pub fn route_inbound_message(
    message: &InboundMessage,
    config: &ZulipAdapterConfig,
) -> CommandRouteDecision {
    route_sender_and_content(message.sender_id.as_str(), &message.body, config)
}

/// Evaluate an incoming [`ZulipMessage`] through self-loop suppression, trigger
/// detection, command parsing, fail-closed authorization, and Fleet API planning.
#[must_use]
pub fn route_operator_message(
    message: &ZulipMessage,
    config: &ZulipAdapterConfig,
) -> CommandRouteDecision {
    route_sender_and_content(&message.sender_email, &message.content, config)
}

fn route_sender_and_content(
    sender_email: &str,
    content: &str,
    config: &ZulipAdapterConfig,
) -> CommandRouteDecision {
    let role = config.sender_role(sender_email);
    if role == SenderRole::SelfBot {
        return CommandRouteDecision::IgnoreSelf;
    }
    let Some(command_body) = strip_command_trigger(content, config) else {
        return CommandRouteDecision::NotACommand;
    };

    let actor = zulip_actor(sender_email);
    if role == SenderRole::Unauthorized {
        return CommandRouteDecision::Denied {
            actor,
            reply: bound_and_scrub_content(
                "Unauthorized: your account is not in Kiln's `allowed_senders` allowlist.",
                config.limits.max_message_bytes,
            ),
            reaction: CommandReaction::Failed,
        };
    }

    let command = match parse_operator_command(command_body) {
        Ok(cmd) => cmd,
        Err(reason) => {
            let reply = format!("Invalid command: {reason}\n\n{}", concise_help_markdown());
            return CommandRouteDecision::Malformed {
                actor,
                reply: bound_and_scrub_content(&reply, config.limits.max_message_bytes),
                reaction: CommandReaction::Failed,
            };
        }
    };

    if command.privilege() == CommandPrivilege::AdminWrite && role != SenderRole::Admin {
        return CommandRouteDecision::Denied {
            actor,
            reply: bound_and_scrub_content(
                "Admin authorization required: this command mutates Kiln Fleet state and is restricted to `admin_senders`.",
                config.limits.max_message_bytes,
            ),
            reaction: CommandReaction::Failed,
        };
    }

    let action = plan_fleet_action(&command, &actor);
    CommandRouteDecision::Authorized {
        actor,
        command,
        action,
    }
}

/// Parse the argument text following `/kiln` or `@kiln`.
///
/// # Errors
/// Returns a concise diagnostic when the verb or arguments are malformed.
pub fn parse_operator_command(raw: &str) -> Result<OperatorCommand, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(OperatorCommand::Help);
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let Some((verb_raw, rest)) = tokens.split_first() else {
        return Ok(OperatorCommand::Help);
    };
    let verb = verb_raw.to_ascii_lowercase();

    match verb.as_str() {
        "help" | "-h" | "--help" => Ok(OperatorCommand::Help),
        "health" => ensure_no_extra_args("health", rest).map(|()| OperatorCommand::Health),
        "status" => ensure_no_extra_args("status", rest).map(|()| OperatorCommand::Status),
        "machines" => ensure_no_extra_args("machines", rest).map(|()| OperatorCommand::Machines),
        "claims" => ensure_no_extra_args("claims", rest).map(|()| OperatorCommand::Claims),
        "swarms" => ensure_no_extra_args("swarms", rest).map(|()| OperatorCommand::Swarms),
        "projects" => ensure_no_extra_args("projects", rest).map(|()| OperatorCommand::Projects),
        "work" => match rest {
            [] => Ok(OperatorCommand::Work { repo: None }),
            [repo_raw] => Ok(OperatorCommand::Work {
                repo: Some(RepoSlug::parse(repo_raw)?),
            }),
            _ => Err("usage: `work [owner/repo]`".to_owned()),
        },
        "merge-train" => match rest {
            [] | ["status"] => Ok(OperatorCommand::MergeTrainStatus),
            _ => parse_merge_subcommand(rest),
        },
        "merge" => parse_merge_subcommand(rest),
        "pause" => {
            let Some((host_raw, reason_tokens)) = rest.split_first() else {
                return Err("usage: `pause <host> [reason]`".to_owned());
            };
            let host = MachineLabel::parse(host_raw)?;
            let reason = join_optional_bounded(reason_tokens, "reason")?;
            Ok(OperatorCommand::PauseHost { host, reason })
        }
        "resume" => match rest {
            [host_raw] => Ok(OperatorCommand::ResumeHost {
                host: MachineLabel::parse(host_raw)?,
            }),
            _ => Err("usage: `resume <host>`".to_owned()),
        },
        "claim" => parse_claim_command(rest),
        "release" => parse_release_command(rest),
        "admit" => {
            let Some((repo_raw, title_tokens)) = rest.split_first() else {
                return Err("usage: `admit <owner/repo> <title>`".to_owned());
            };
            let repository = RepoSlug::parse(repo_raw)?;
            let title = join_required_bounded(title_tokens, "title")?;
            Ok(OperatorCommand::AdmitWork { repository, title })
        }
        "launch-cairn" => parse_launch_cairn_command(rest),
        other => Err(format!("unknown subcommand `{other}`")),
    }
}

fn parse_claim_command(rest: &[&str]) -> Result<OperatorCommand, String> {
    if rest.len() < 2 {
        return Err(
            "usage: `claim <target> <path> <purpose>` or `claim <scope> <purpose>`".to_owned(),
        );
    }
    let mut lease_minutes = None;
    let mut positional = Vec::new();
    let mut iter = rest.iter().copied();
    while let Some(tok) = iter.next() {
        if tok == "--lease" || tok == "--lease-minutes" {
            let val = iter
                .next()
                .ok_or_else(|| format!("{tok} requires a positive integer"))?;
            let mins = val
                .parse::<u64>()
                .map_err(|_| format!("{tok} must be an integer"))?;
            if mins == 0 {
                return Err("lease_minutes must be positive".to_owned());
            }
            lease_minutes = Some(mins);
        } else {
            positional.push(tok);
        }
    }
    if positional.len() < 2 {
        return Err("claim requires a scope and purpose".to_owned());
    }
    // Support both `claim owner/repo path purpose...` and `claim host purpose...`
    let (scope, purpose_slice) =
        if positional.len() >= 3 && positional.first().is_some_and(|first| first.contains('/')) {
            let target = positional.first().copied().unwrap_or("");
            let path = positional.get(1).copied().unwrap_or(".");
            (
                format!("{target} {path}"),
                positional.get(2..).unwrap_or(&[]),
            )
        } else {
            let first = positional.first().copied().unwrap_or("");
            (first.to_owned(), positional.get(1..).unwrap_or(&[]))
        };
    let purpose = join_required_bounded(purpose_slice, "purpose")?;
    Ok(OperatorCommand::Claim {
        scope,
        purpose,
        lease_minutes,
    })
}

fn parse_release_command(rest: &[&str]) -> Result<OperatorCommand, String> {
    let Some((claim_id_raw, tail)) = rest.split_first() else {
        return Err("usage: `release <claim_id> [--fence <n>] [note]`".to_owned());
    };
    if claim_id_raw.is_empty()
        || claim_id_raw.len() > 128
        || !claim_id_raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err("claim_id must be bounded ASCII `[A-Za-z0-9_-]`".to_owned());
    }
    let mut fence = None;
    let mut note_tokens = Vec::new();
    let mut iter = tail.iter().copied();
    while let Some(tok) = iter.next() {
        if tok == "--fence" {
            let val = iter
                .next()
                .ok_or_else(|| "--fence requires an integer".to_owned())?;
            fence = Some(
                val.parse::<u64>()
                    .map_err(|_| "--fence must be an unsigned integer".to_owned())?,
            );
        } else if let Some(val) = tok.strip_prefix("fence=") {
            fence = Some(
                val.parse::<u64>()
                    .map_err(|_| "fence= must be an unsigned integer".to_owned())?,
            );
        } else {
            note_tokens.push(tok);
        }
    }
    let note = join_optional_bounded(&note_tokens, "note")?;
    Ok(OperatorCommand::Release {
        claim_id: (*claim_id_raw).to_owned(),
        fence,
        note,
    })
}

fn parse_merge_subcommand(rest: &[&str]) -> Result<OperatorCommand, String> {
    let Some((sub_raw, args)) = rest.split_first() else {
        return Ok(OperatorCommand::MergeTrainStatus);
    };
    match sub_raw.to_ascii_lowercase().as_str() {
        "status" => {
            ensure_no_extra_args("merge status", args).map(|()| OperatorCommand::MergeTrainStatus)
        }
        "enqueue" => {
            if args.len() < 3 {
                return Err(
                    "usage: `merge enqueue <pr_number> <owner/repo> <head_sha> [--author <user>] [--branch <branch>] [--reviewed]`"
                        .to_owned(),
                );
            }
            let pr_number = args
                .first()
                .copied()
                .unwrap_or("")
                .parse::<u64>()
                .map_err(|_| "pr_number must be an unsigned integer".to_owned())?;
            if pr_number == 0 {
                return Err("pr_number must be positive".to_owned());
            }
            let repository = RepoSlug::parse(args.get(1).copied().unwrap_or(""))?;
            let head_sha = args.get(2).copied().unwrap_or("").to_owned();
            if !(7..=64).contains(&head_sha.len())
                || !head_sha.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err("head_sha must be 7..=64 hex characters".to_owned());
            }
            let mut author = None;
            let mut target_branch = None;
            let mut reviewed = false;
            let mut iter = args.get(3..).unwrap_or(&[]).iter().copied();
            while let Some(flag) = iter.next() {
                match flag {
                    "--author" => {
                        let val = iter
                            .next()
                            .ok_or_else(|| "--author requires a value".to_owned())?;
                        author = Some(val.to_owned());
                    }
                    "--branch" | "--target" => {
                        let val = iter
                            .next()
                            .ok_or_else(|| format!("{flag} requires a value"))?;
                        target_branch = Some(val.to_owned());
                    }
                    "--reviewed" => reviewed = true,
                    other => return Err(format!("unknown merge enqueue flag `{other}`")),
                }
            }
            Ok(OperatorCommand::MergeEnqueue {
                pr_number,
                repository,
                head_sha,
                author,
                target_branch,
                reviewed,
            })
        }
        "dequeue" => {
            let Some((pr_raw, reason_tokens)) = args.split_first() else {
                return Err("usage: `merge dequeue <pr_number> [reason]`".to_owned());
            };
            let pr_number = pr_raw
                .parse::<u64>()
                .map_err(|_| "pr_number must be an unsigned integer".to_owned())?;
            let reason = join_optional_bounded(reason_tokens, "reason")?;
            Ok(OperatorCommand::MergeDequeue { pr_number, reason })
        }
        "pause" => {
            let reason = join_optional_bounded(args, "reason")?;
            Ok(OperatorCommand::MergePause { reason })
        }
        "resume" => {
            ensure_no_extra_args("merge resume", args).map(|()| OperatorCommand::MergeResume)
        }
        "flush" => ensure_no_extra_args("merge flush", args).map(|()| OperatorCommand::MergeFlush),
        other => Err(format!("unknown merge subcommand `{other}`")),
    }
}

fn parse_launch_cairn_command(rest: &[&str]) -> Result<OperatorCommand, String> {
    let Some((repo_raw, flags)) = rest.split_first() else {
        return Err(
            "usage: `launch-cairn <owner/repo> [--live] [--agent <kind>] [--root <change_id>]`"
                .to_owned(),
        );
    };
    let repository = RepoSlug::parse(repo_raw)?;
    let mut live = false;
    let mut agent = None;
    let mut root = None;
    let mut iter = flags.iter().copied();
    while let Some(flag) = iter.next() {
        match flag {
            "--live" => live = true,
            "--dry-run" => live = false,
            "--agent" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--agent requires a value".to_owned())?;
                if !matches!(val, "omp" | "claude" | "codex" | "agy") {
                    return Err(format!(
                        "unsupported agent `{val}` (expected omp|claude|codex|agy)"
                    ));
                }
                agent = Some(val.to_owned());
            }
            "--root" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "--root requires a change id".to_owned())?;
                if val.is_empty() || val.len() > 128 {
                    return Err("root change_id must be 1..=128 bytes".to_owned());
                }
                root = Some(val.to_owned());
            }
            other => return Err(format!("unknown launch-cairn flag `{other}`")),
        }
    }
    Ok(OperatorCommand::LaunchCairn {
        repository,
        live,
        agent,
        root,
    })
}

fn ensure_no_extra_args(cmd: &str, rest: &[&str]) -> Result<(), String> {
    if rest.is_empty() {
        Ok(())
    } else {
        Err(format!("`{cmd}` does not accept extra arguments"))
    }
}

fn join_optional_bounded(tokens: &[&str], field: &str) -> Result<Option<String>, String> {
    if tokens.is_empty() {
        return Ok(None);
    }
    let joined = tokens.join(" ");
    if joined.len() > MAX_COMMAND_ARG_BYTES {
        return Err(format!("{field} exceeds {MAX_COMMAND_ARG_BYTES} bytes"));
    }
    Ok(Some(joined))
}

fn join_required_bounded(tokens: &[&str], field: &str) -> Result<String, String> {
    join_optional_bounded(tokens, field)?.ok_or_else(|| format!("{field} is required"))
}

/// Plan the exact Kiln Fleet HTTP call for an authorized [`OperatorCommand`].
#[must_use]
pub fn plan_fleet_action(command: &OperatorCommand, actor: &str) -> PlannedFleetAction {
    match command {
        OperatorCommand::Help => PlannedFleetAction::DirectReply(concise_help_markdown()),
        OperatorCommand::Health => PlannedFleetAction::HttpCall {
            method: "GET",
            path_and_query: "/v1/health".to_owned(),
            body: None,
            command_kind: "health",
        },
        OperatorCommand::Status => PlannedFleetAction::HttpCall {
            method: "GET",
            path_and_query: "/v1/snapshot".to_owned(),
            body: None,
            command_kind: "status",
        },
        OperatorCommand::Machines => PlannedFleetAction::HttpCall {
            method: "GET",
            path_and_query: "/v1/machines".to_owned(),
            body: None,
            command_kind: "machines",
        },
        OperatorCommand::Claims => PlannedFleetAction::HttpCall {
            method: "GET",
            path_and_query: "/v1/claims".to_owned(),
            body: None,
            command_kind: "claims",
        },
        OperatorCommand::Work { repo } => {
            let path_and_query = match repo {
                Some(slug) => format!("/v1/work?repo={}", slug.as_str()),
                None => "/v1/work".to_owned(),
            };
            PlannedFleetAction::HttpCall {
                method: "GET",
                path_and_query,
                body: None,
                command_kind: "work",
            }
        }
        OperatorCommand::MergeTrainStatus => PlannedFleetAction::HttpCall {
            method: "GET",
            path_and_query: "/v1/merge-train/status".to_owned(),
            body: None,
            command_kind: "merge-train",
        },
        OperatorCommand::Swarms => PlannedFleetAction::HttpCall {
            method: "GET",
            path_and_query: "/v1/swarms".to_owned(),
            body: None,
            command_kind: "swarms",
        },
        OperatorCommand::Projects => PlannedFleetAction::HttpCall {
            method: "GET",
            path_and_query: "/v1/projects".to_owned(),
            body: None,
            command_kind: "projects",
        },
        OperatorCommand::PauseHost { host, reason } => {
            let effective_reason = reason
                .clone()
                .unwrap_or_else(|| format!("paused by {actor}"));
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: format!("/v1/machines/{}/pause", host.as_str()),
                body: Some(json!({ "reason": effective_reason })),
                command_kind: "pause",
            }
        }
        OperatorCommand::ResumeHost { host } => PlannedFleetAction::HttpCall {
            method: "POST",
            path_and_query: format!("/v1/machines/{}/resume", host.as_str()),
            body: Some(json!({})),
            command_kind: "resume",
        },
        OperatorCommand::Claim {
            scope,
            purpose,
            lease_minutes,
        } => {
            let mut body = json!({
                "scope": scope,
                "tool": "zulip-bridge",
                "session": actor,
                "purpose": purpose,
            });
            if let Some(mins) = lease_minutes
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("lease_minutes".to_owned(), json!(mins));
            }
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/claims".to_owned(),
                body: Some(body),
                command_kind: "claim",
            }
        }
        OperatorCommand::Release {
            claim_id,
            fence,
            note,
        } => PlannedFleetAction::ResolveAndReleaseClaim {
            claim_id: claim_id.clone(),
            fence: *fence,
            note: note.clone(),
        },
        OperatorCommand::AdmitWork { repository, title } => {
            let req = WorkAdmitRequest {
                repository: repository.clone(),
                title: title.clone(),
                requested_outcome: format!("Requested via Zulip by {actor}: {title}"),
                priority: WorkPriority::default_operator(),
                permitted_paths: Vec::new(),
                interactive: true,
                budget_attempts: AttemptBudget::default_operator(),
                tenant: None,
            };
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/work/admit".to_owned(),
                body: serde_json::to_value(req).ok(),
                command_kind: "admit",
            }
        }
        OperatorCommand::MergeEnqueue {
            pr_number,
            repository,
            head_sha,
            author,
            target_branch,
            reviewed,
        } => {
            let mut body = json!({
                "pr_number": pr_number,
                "repository": repository.as_str(),
                "head_sha": head_sha,
                "author": author.as_deref().unwrap_or(actor),
                "actor": actor,
                "reviewed": reviewed,
            });
            if let Some(branch) = target_branch
                && let Some(obj) = body.as_object_mut()
            {
                obj.insert("target_branch".to_owned(), json!(branch));
            }
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/merge-train/enqueue".to_owned(),
                body: Some(body),
                command_kind: "merge-enqueue",
            }
        }
        OperatorCommand::MergeDequeue { pr_number, reason } => {
            let req = MergeTrainDequeueRequest {
                pr_number: *pr_number,
                actor: Some(actor.to_owned()),
                reason: reason.clone(),
            };
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/merge-train/dequeue".to_owned(),
                body: serde_json::to_value(req).ok(),
                command_kind: "merge-dequeue",
            }
        }
        OperatorCommand::MergePause { reason } => {
            let req = MergeTrainPauseRequest {
                actor: Some(actor.to_owned()),
                reason: reason.clone(),
            };
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/merge-train/pause".to_owned(),
                body: serde_json::to_value(req).ok(),
                command_kind: "merge-pause",
            }
        }
        OperatorCommand::MergeResume => {
            let req = MergeTrainResumeRequest {
                actor: Some(actor.to_owned()),
            };
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/merge-train/resume".to_owned(),
                body: serde_json::to_value(req).ok(),
                command_kind: "merge-resume",
            }
        }
        OperatorCommand::MergeFlush => {
            let req = MergeTrainFlushRequest {
                actor: Some(actor.to_owned()),
            };
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/merge-train/flush".to_owned(),
                body: serde_json::to_value(req).ok(),
                command_kind: "merge-flush",
            }
        }
        OperatorCommand::LaunchCairn {
            repository,
            live,
            agent,
            root,
        } => {
            let req = SlurmCairnDagLaunchRequest {
                repository: repository.as_str().to_owned(),
                root_change_id: root.clone(),
                agent_kind: agent.clone(),
                partition: None,
                cpus: None,
                memory_mb: None,
                time_limit_minutes: None,
                dry_run: !live,
            };
            PlannedFleetAction::HttpCall {
                method: "POST",
                path_and_query: "/v1/slurm/cairn-dag/launch".to_owned(),
                body: serde_json::to_value(req).ok(),
                command_kind: "launch-cairn",
            }
        }
    }
}

/// Concise Markdown help card for malformed or `/kiln help` messages.
#[must_use]
pub fn concise_help_markdown() -> String {
    [
        "**Kiln Zulip Commands** (`/kiln` or `@kiln`)",
        "- Read: `health`, `status`, `machines`, `claims`, `work [owner/repo]`, `merge-train`, `swarms`, `projects`",
        "- Admin: `pause <host> [reason]`, `resume <host>`, `claim <scope> <purpose>`, `release <claim_id> [--fence N] [note]`, `admit <owner/repo> <title>`, `merge enqueue|dequeue|pause|resume|flush`, `launch-cairn <owner/repo> [--live] [--agent omp|claude|codex|agy] [--root <id>]`",
    ]
    .join("\n")
}

/// Render a Kiln Fleet JSON response into concise, scrubbed, bounded Markdown.
#[must_use]
pub fn format_command_reply(
    command_kind: &str,
    status_code: u16,
    body: &Value,
    max_message_bytes: usize,
) -> String {
    if !(200..=299).contains(&status_code) {
        let err_msg = body
            .get("error")
            .or_else(|| body.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        let code = body
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("kiln_error");
        let raw =
            format!("**Kiln `{command_kind}` failed** (HTTP {status_code}, `{code}`): {err_msg}");
        return bound_and_scrub_content(&raw, max_message_bytes);
    }

    let rendered = match command_kind {
        "health" => {
            let ok = body.get("ok").and_then(Value::as_bool).unwrap_or(true);
            let version = body.get("version").and_then(Value::as_str).unwrap_or("v1");
            format!("**Kiln Health**: `ok={ok}` (`{version}`)")
        }
        "machines" => format_machines_table(body),
        "claims" => format_claims_table(body),
        "work" => format_work_table(body),
        "merge-train" => format_merge_train_summary(body),
        "swarms" => format_swarms_table(body),
        "projects" => format_projects_table(body),
        "status" => format_snapshot_summary(body),
        _ => {
            let pretty = serde_json::to_string_pretty(body).unwrap_or_else(|_| "{}".to_owned());
            format!(
                "**Kiln `{command_kind}` succeeded** (HTTP {status_code})\n```json\n{pretty}\n```"
            )
        }
    };

    bound_and_scrub_content(&rendered, max_message_bytes)
}

fn format_machines_table(body: &Value) -> String {
    let items = body
        .get("machines")
        .and_then(Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Machines**: no machine list returned".to_owned();
    };
    if rows.is_empty() {
        return "**Machines**: none enrolled".to_owned();
    }
    let mut out = vec![
        "**Fleet Machines**".to_owned(),
        "| Machine | State | Paused |".to_owned(),
        "| --- | --- | --- |".to_owned(),
    ];
    for row in rows.iter().take(MAX_TABLE_ROWS) {
        let name = str_field(row, "name")
            .or_else(|| str_field(row, "machine"))
            .unwrap_or("?");
        let state = str_field(row, "state")
            .or_else(|| str_field(row, "status"))
            .unwrap_or("unknown");
        let paused = row
            .get("paused")
            .and_then(Value::as_bool)
            .map_or("no", |p| if p { "yes" } else { "no" });
        out.push(format!("| `{name}` | {state} | {paused} |"));
    }
    out.join("\n")
}

fn format_claims_table(body: &Value) -> String {
    let items = body
        .get("claims")
        .and_then(Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Claims**: none".to_owned();
    };
    if rows.is_empty() {
        return "**Claims**: no active claims".to_owned();
    }
    let mut out = vec![
        format!("**Active Claims** ({})", rows.len()),
        "| Fence | Scope | Holder |".to_owned(),
        "| --- | --- | --- |".to_owned(),
    ];
    for row in rows.iter().take(MAX_TABLE_ROWS) {
        let fence = row
            .get("fence")
            .and_then(Value::as_u64)
            .map_or_else(|| "-".to_owned(), |f| f.to_string());
        let scope = str_field(row, "scope").unwrap_or("?");
        let holder = str_field(row, "session")
            .or_else(|| str_field(row, "holder"))
            .unwrap_or("?");
        out.push(format!("| `{fence}` | `{scope}` | `{holder}` |"));
    }
    out.join("\n")
}

fn format_work_table(body: &Value) -> String {
    let items = body
        .get("work")
        .or_else(|| body.get("items"))
        .and_then(Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Work**: empty".to_owned();
    };
    if rows.is_empty() {
        return "**Work**: queue is empty".to_owned();
    }
    let mut out = vec![
        format!("**Work Queue** ({})", rows.len()),
        "| Repo | State | Title |".to_owned(),
        "| --- | --- | --- |".to_owned(),
    ];
    for row in rows.iter().take(MAX_TABLE_ROWS) {
        let repo = str_field(row, "repository").unwrap_or("?");
        let state = str_field(row, "state")
            .or_else(|| str_field(row, "status"))
            .unwrap_or("queued");
        let title = str_field(row, "title").unwrap_or("untitled");
        out.push(format!("| `{repo}` | {state} | {title} |"));
    }
    out.join("\n")
}

fn format_merge_train_summary(body: &Value) -> String {
    let paused = body.get("paused").and_then(Value::as_bool).unwrap_or(false);
    let target = str_field(body, "target_branch").unwrap_or("dev");
    let queue_len = body
        .get("queue")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    format!("**Merge Train** (`{target}`): paused=`{paused}`, queued=`{queue_len}`")
}

fn format_swarms_table(body: &Value) -> String {
    let items = body
        .get("swarms")
        .and_then(Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Swarms**: none".to_owned();
    };
    if rows.is_empty() {
        return "**Swarms**: no active swarms".to_owned();
    }
    let mut out = vec![
        format!("**Swarms** ({})", rows.len()),
        "| Swarm | State |".to_owned(),
        "| --- | --- |".to_owned(),
    ];
    for row in rows.iter().take(MAX_TABLE_ROWS) {
        let id = str_field(row, "swarm_id")
            .or_else(|| str_field(row, "id"))
            .unwrap_or("?");
        let state = str_field(row, "state").unwrap_or("active");
        out.push(format!("| `{id}` | {state} |"));
    }
    out.join("\n")
}

fn format_projects_table(body: &Value) -> String {
    let items = body
        .get("projects")
        .and_then(Value::as_array)
        .or_else(|| body.as_array());
    let Some(rows) = items else {
        return "**Projects**: none".to_owned();
    };
    if rows.is_empty() {
        return "**Projects**: none enrolled".to_owned();
    }
    let mut out = vec![
        format!("**Enrolled Projects** ({})", rows.len()),
        "| Repository | Mode |".to_owned(),
        "| --- | --- |".to_owned(),
    ];
    for row in rows.iter().take(MAX_TABLE_ROWS) {
        let repo = str_field(row, "repository").unwrap_or("?");
        let mode = str_field(row, "mode").unwrap_or("observed");
        out.push(format!("| `{repo}` | {mode} |"));
    }
    out.join("\n")
}

fn format_snapshot_summary(body: &Value) -> String {
    let machines = body
        .get("machines")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let claims = body
        .get("claims")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let work = body
        .get("work")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let swarms = body
        .get("swarms")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    format!(
        "**Kiln Fleet Snapshot**: machines=`{machines}`, claims=`{claims}`, work=`{work}`, swarms=`{swarms}`"
    )
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    use super::*;
    use crate::config::{
        DEFAULT_COMMAND_PREFIX, DEFAULT_MENTION_TRIGGER, LimitsConfig, RetryPolicyConfig,
        StreamRoutingConfig, TopicFormattingConfig, ZULIP_CONFIG_SCHEMA,
    };
    use crate::protocol::MessageRecipient;

    fn test_config() -> ZulipAdapterConfig {
        ZulipAdapterConfig {
            schema: ZULIP_CONFIG_SCHEMA.to_owned(),
            enabled: true,
            site_url: "https://chat.onix.dev".to_owned(),
            allow_insecure_local_http: false,
            bot_email: "kiln-bot@onix.dev".to_owned(),
            api_key_file: PathBuf::from("/run/secrets/zulip"),
            streams: StreamRoutingConfig::default(),
            topics: TopicFormattingConfig::default(),
            allowed_senders: BTreeSet::from(["alice@onix.dev".to_owned()]),
            admin_senders: BTreeSet::from(["britton@onix.dev".to_owned()]),
            command_prefix: DEFAULT_COMMAND_PREFIX.to_owned(),
            mention_trigger: DEFAULT_MENTION_TRIGGER.to_owned(),
            limits: LimitsConfig::default(),
            retry: RetryPolicyConfig::default(),
        }
    }

    fn make_msg(sender: &str, content: &str) -> ZulipMessage {
        ZulipMessage {
            id: 42,
            sender_id: 7,
            sender_email: sender.to_owned(),
            sender_full_name: "Test".to_owned(),
            recipient: MessageRecipient::Stream {
                stream: "kiln-general".to_owned(),
                topic: "ops".to_owned(),
            },
            content: content.to_owned(),
            timestamp: 1_700_000_000,
        }
    }

    #[test]
    fn bot_self_messages_are_always_ignored() {
        let cfg = test_config();
        let msg = make_msg("kiln-bot@onix.dev", "/kiln status");
        assert_eq!(
            route_operator_message(&msg, &cfg),
            CommandRouteDecision::IgnoreSelf
        );
    }

    #[test]
    fn authorization_enforces_reader_vs_admin_and_rejects_unknown_senders() {
        let cfg = test_config();

        // Unknown sender denied even for read command.
        let denied = route_operator_message(&make_msg("mallory@evil.com", "/kiln status"), &cfg);
        assert!(matches!(denied, CommandRouteDecision::Denied { .. }));

        // Reader allowed for read commands.
        let ok_read = route_operator_message(&make_msg("alice@onix.dev", "@**kiln** claims"), &cfg);
        assert!(matches!(
            ok_read,
            CommandRouteDecision::Authorized {
                command: OperatorCommand::Claims,
                ..
            }
        ));

        // Reader denied for admin write command.
        let denied_write = route_operator_message(
            &make_msg("alice@onix.dev", "/kiln pause aspen3 maintenance"),
            &cfg,
        );
        assert!(matches!(denied_write, CommandRouteDecision::Denied { .. }));

        // Admin allowed for write command with canonical zulip:<user> actor.
        let ok_write = route_operator_message(
            &make_msg("Britton@Onix.dev", "/kiln pause aspen3 kernel upgrade"),
            &cfg,
        );
        match ok_write {
            CommandRouteDecision::Authorized {
                actor,
                action:
                    PlannedFleetAction::HttpCall {
                        method,
                        path_and_query,
                        body,
                        ..
                    },
                ..
            } => {
                assert_eq!(actor, "zulip:britton");
                assert_eq!(method, "POST");
                assert_eq!(path_and_query, "/v1/machines/aspen3/pause");
                assert_eq!(body, Some(json!({ "reason": "kernel upgrade" })));
            }
            other => assert_eq!(format!("{other:?}"), "Authorized"),
        }
    }

    #[test]
    fn parses_all_merge_and_launch_cairn_commands() {
        let cfg = test_config();
        let enq = route_operator_message(
            &make_msg(
                "britton@onix.dev",
                "/kiln merge enqueue 101 OnixResearch/kiln 1111111111111111111111111111111111111111 --branch main --reviewed",
            ),
            &cfg,
        );
        assert!(matches!(
            enq,
            CommandRouteDecision::Authorized {
                action: PlannedFleetAction::HttpCall {
                    ref path_and_query,
                    ..
                },
                ..
            } if path_and_query == "/v1/merge-train/enqueue"
        ));

        let cairn = route_operator_message(
            &make_msg(
                "britton@onix.dev",
                "@kiln launch-cairn OnixResearch/kiln --live --agent omp --root add-zulip",
            ),
            &cfg,
        );
        match cairn {
            CommandRouteDecision::Authorized {
                action:
                    PlannedFleetAction::HttpCall {
                        path_and_query,
                        body: Some(body),
                        ..
                    },
                ..
            } => {
                assert_eq!(path_and_query, "/v1/slurm/cairn-dag/launch");
                assert_eq!(body.get("dry_run"), Some(&json!(false)));
                assert_eq!(body.get("agent_kind"), Some(&json!("omp")));
                assert_eq!(body.get("root_change_id"), Some(&json!("add-zulip")));
            }
            other => assert_eq!(format!("{other:?}"), "Authorized"),
        }
    }

    #[test]
    fn malformed_command_returns_concise_help() {
        let cfg = test_config();
        let bad = route_operator_message(&make_msg("britton@onix.dev", "/kiln bogus-verb"), &cfg);
        match bad {
            CommandRouteDecision::Malformed {
                reply, reaction, ..
            } => {
                assert_eq!(reaction, CommandReaction::Failed);
                assert!(reply.contains("Kiln Zulip Commands"));
            }
            other => assert_eq!(format!("{other:?}"), "Malformed"),
        }
    }
}
