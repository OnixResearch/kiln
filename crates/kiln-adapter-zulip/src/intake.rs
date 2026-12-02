//! Pure Zulip-to-Work intake projector with deterministic BLAKE3 content
//! identity and `ExternalRef("zulip", "message", message_id)` deduplication.
//!
//! Performs zero network or filesystem I/O.

use std::collections::{BTreeSet, VecDeque};
use std::fmt;

use kiln_fleet_core::wire_types::{
    AttemptBudget, RepoSlug, TenantId, WorkAdmitRequest, WorkPriority,
};
use kiln_provider_api::messaging::InboundMessage;
use kiln_types::{ContentId, ExternalRef, encode_framed_parts};
use serde::{Deserialize, Serialize};

use crate::commands::zulip_actor;
use crate::config::{SenderRole, ZulipAdapterConfig};
use crate::mirror::{contains_secret_marker, scrub_secrets};
use crate::protocol::ZulipMessage;

/// Domain separation tag for deterministic Zulip intake BLAKE3 identities.
pub const ZULIP_INTAKE_IDENTITY_DOMAIN: &[u8] = b"kiln.zulip.intake.v1";
pub const MAX_INTAKE_TITLE_BYTES: usize = 200;
pub const MAX_INTAKE_OUTCOME_BYTES: usize = 4_000;
pub const MAX_PERMITTED_PATHS: usize = 32;

/// Pure Zulip intake error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IntakeError {
    Unauthorized { sender: String },
    MissingRepository,
    InvalidRepository(String),
    InvalidMetadata { field: &'static str, detail: String },
    SecretRejected,
    IdentityFailed(String),
}

impl fmt::Display for IntakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unauthorized { sender } => {
                write!(f, "intake sender `{sender}` is not allowlisted")
            }
            Self::MissingRepository => f.write_str(
                "intake message must specify repository (`repo: owner/repo`, `[owner/repo]` topic prefix, or `default_intake_repo`)",
            ),
            Self::InvalidRepository(err) => write!(f, "invalid intake repository: {err}"),
            Self::InvalidMetadata { field, detail } => {
                write!(f, "invalid intake {field}: {detail}")
            }
            Self::SecretRejected => {
                f.write_str("intake message contains forbidden secret material and was rejected")
            }
            Self::IdentityFailed(err) => write!(f, "failed to compute intake identity: {err}"),
        }
    }
}

impl std::error::Error for IntakeError {}

/// Pure projection of one Zulip intake thread message into a Kiln work admission request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ZulipIntakeProjection {
    pub external_ref: ExternalRef,
    pub content_id: ContentId,
    pub actor: String,
    pub stream: String,
    pub topic: String,
    pub request: WorkAdmitRequest,
}

/// Compute the deterministic BLAKE3 [`ContentId`] for a messaging intake item.
///
/// # Errors
/// Returns [`IntakeError::IdentityFailed`] if framing fails.
pub fn compute_intake_content_id(
    site_url: &str,
    stream: &str,
    message_native_id: &str,
    repository: &RepoSlug,
    title: &str,
) -> Result<ContentId, IntakeError> {
    let framed = encode_framed_parts(
        ZULIP_INTAKE_IDENTITY_DOMAIN,
        &[
            site_url.trim_end_matches('/').as_bytes(),
            stream.as_bytes(),
            message_native_id.as_bytes(),
            repository.as_str().as_bytes(),
            title.as_bytes(),
        ],
    )
    .map_err(|diag| IntakeError::IdentityFailed(diag.message))?;
    let digest = blake3::hash(&framed).to_hex().to_string();
    ContentId::from_blake3_hex(digest).map_err(|diag| IntakeError::IdentityFailed(diag.message))
}

/// Project one provider-neutral [`InboundMessage`] from `config.streams.intake_stream`
/// into a [`ZulipIntakeProjection`].
///
/// Returns `Ok(None)` when the message is from the bot itself or not in the
/// configured intake channel/stream.
///
/// # Errors
/// Returns [`IntakeError`] for unauthorized senders, missing/invalid repo,
/// malformed intake metadata headers, or embedded secrets.
pub fn project_inbound_intake(
    message: &InboundMessage,
    config: &ZulipAdapterConfig,
) -> Result<Option<ZulipIntakeProjection>, IntakeError> {
    let sender = message.sender_id.as_str();
    let role = config.sender_role(sender);
    if role == SenderRole::SelfBot {
        return Ok(None);
    }
    let Some(stream) = message.channel.channel_name() else {
        return Ok(None);
    };
    if !stream.eq_ignore_ascii_case(&config.streams.intake_stream) {
        return Ok(None);
    }
    if role == SenderRole::Unauthorized {
        return Err(IntakeError::Unauthorized {
            sender: sender.to_owned(),
        });
    }
    if contains_secret_marker(&message.body) {
        return Err(IntakeError::SecretRejected);
    }

    let topic = message
        .thread
        .as_ref()
        .map_or("intake", |t| t.as_str())
        .trim();
    let mut explicit_repo: Option<String> = None;
    let mut explicit_title: Option<String> = None;
    let mut priority = WorkPriority::default_operator();
    let mut budget_attempts = AttemptBudget::default_operator();
    let mut permitted_paths: Vec<String> = Vec::new();
    let mut interactive = true;
    let mut tenant: Option<TenantId> = None;
    let mut body_lines: Vec<&str> = Vec::new();

    for line in message.body.lines() {
        let trimmed = line.trim();
        if let Some(val) = strip_header(trimmed, "repo:") {
            explicit_repo = Some(val.to_owned());
        } else if let Some(val) = strip_header(trimmed, "title:") {
            explicit_title = Some(val.to_owned());
        } else if let Some(val) = strip_header(trimmed, "priority:") {
            priority = WorkPriority::parse(val).map_err(|detail| IntakeError::InvalidMetadata {
                field: "priority",
                detail,
            })?;
        } else if let Some(val) = strip_header(trimmed, "budget:") {
            budget_attempts =
                AttemptBudget::parse(val).map_err(|detail| IntakeError::InvalidMetadata {
                    field: "budget",
                    detail,
                })?;
        } else if let Some(val) = strip_header(trimmed, "interactive:") {
            interactive = match val.to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => true,
                "false" | "no" | "0" => false,
                _ => {
                    return Err(IntakeError::InvalidMetadata {
                        field: "interactive",
                        detail: "expected true or false".to_owned(),
                    });
                }
            };
        } else if let Some(val) = strip_header(trimmed, "tenant:") {
            tenant = Some(
                TenantId::parse(val).map_err(|detail| IntakeError::InvalidMetadata {
                    field: "tenant",
                    detail,
                })?,
            );
        } else if let Some(val) = strip_header(trimmed, "paths:") {
            for raw_path in val.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                if permitted_paths.len() >= MAX_PERMITTED_PATHS {
                    return Err(IntakeError::InvalidMetadata {
                        field: "paths",
                        detail: format!("at most {MAX_PERMITTED_PATHS} permitted paths allowed"),
                    });
                }
                permitted_paths.push(raw_path.to_owned());
            }
        } else {
            body_lines.push(line);
        }
    }

    let (topic_repo, topic_title) = parse_topic_repo_and_title(topic);
    let repo_raw = explicit_repo
        .or(topic_repo)
        .or_else(|| config.topics.default_intake_repo.clone())
        .ok_or(IntakeError::MissingRepository)?;
    let repository = RepoSlug::parse(&repo_raw).map_err(IntakeError::InvalidRepository)?;

    let native_id = message.id.native_id.as_str();
    let raw_title = explicit_title
        .filter(|t| !t.trim().is_empty())
        .or_else(|| (!topic_title.is_empty()).then_some(topic_title))
        .unwrap_or_else(|| format!("Chat intake #{native_id}"));
    let title = truncate_clean(&scrub_secrets(&raw_title), MAX_INTAKE_TITLE_BYTES);

    let body_text = body_lines.join("\n").trim().to_owned();
    let actor = zulip_actor(sender);
    let external_ref = message.id.clone();
    external_ref
        .validate()
        .map_err(|diag| IntakeError::IdentityFailed(diag.message))?;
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
            scrub_secrets(&body_text),
            content_id.as_str()
        )
    };
    let requested_outcome = truncate_clean(&raw_outcome, MAX_INTAKE_OUTCOME_BYTES);

    let request = WorkAdmitRequest {
        repository,
        title,
        requested_outcome,
        priority,
        permitted_paths,
        interactive,
        budget_attempts,
        tenant,
    };

    Ok(Some(ZulipIntakeProjection {
        external_ref,
        content_id,
        actor,
        stream: stream.to_owned(),
        topic: topic.to_owned(),
        request,
    }))
}

/// Project one [`ZulipMessage`] from `config.streams.intake_stream` into a
/// [`ZulipIntakeProjection`].
///
/// # Errors
/// Returns [`IntakeError`] on projection or authorization failure.
pub fn project_intake_message(
    message: &ZulipMessage,
    config: &ZulipAdapterConfig,
) -> Result<Option<ZulipIntakeProjection>, IntakeError> {
    let inbound = message
        .to_inbound_message(None)
        .map_err(|err| IntakeError::IdentityFailed(err.to_string()))?;
    project_inbound_intake(&inbound, config)
}

fn strip_header<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    if line.len() < key.len() {
        return None;
    }
    let head = line.get(..key.len())?;
    if head.eq_ignore_ascii_case(key) {
        Some(line.get(key.len()..)?.trim())
    } else {
        None
    }
}

fn parse_topic_repo_and_title(topic: &str) -> (Option<String>, String) {
    let trimmed = topic.trim();
    if let Some(after_open) = trimmed.strip_prefix('[')
        && let Some((candidate, rest)) = after_open.split_once(']')
        && RepoSlug::parse(candidate.trim()).is_ok()
    {
        return (Some(candidate.trim().to_owned()), rest.trim().to_owned());
    }
    if let Some((candidate, rest)) = trimmed.split_once(':')
        && RepoSlug::parse(candidate.trim()).is_ok()
    {
        return (Some(candidate.trim().to_owned()), rest.trim().to_owned());
    }
    (None, trimmed.to_owned())
}

fn truncate_clean(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = 0;
    for (idx, ch) in input.char_indices() {
        let next = idx + ch.len_utf8();
        if next > max_bytes {
            break;
        }
        end = next;
    }
    input.get(..end).unwrap_or("").trim().to_owned()
}

/// Bounded idempotent deduplicator keyed by `(ExternalRef native_id, ContentId)`
/// preventing duplicate `POST /v1/work/admit` submissions on replayed events.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IntakeDeduplicator {
    capacity: usize,
    order: VecDeque<(String, String)>,
    seen: BTreeSet<(String, String)>,
}

impl IntakeDeduplicator {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::new(),
            seen: BTreeSet::new(),
        }
    }

    /// Return `true` when this projection has not been admitted yet and record it.
    pub fn admit(&mut self, projection: &ZulipIntakeProjection) -> bool {
        let key = (
            projection.external_ref.native_id.as_str().to_owned(),
            projection.content_id.as_str().to_owned(),
        );
        if !self.seen.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        while self.order.len() > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.seen.remove(&evicted);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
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

    fn intake_msg(id: u64, sender: &str, topic: &str, content: &str) -> ZulipMessage {
        ZulipMessage {
            id,
            sender_id: 12,
            sender_email: sender.to_owned(),
            sender_full_name: "Alice".to_owned(),
            recipient: MessageRecipient::Stream {
                stream: "kiln-intake".to_owned(),
                topic: topic.to_owned(),
            },
            content: content.to_owned(),
            timestamp: 1_700_000_000,
        }
    }

    #[test]
    fn projects_intake_thread_with_deterministic_blake3_identity_and_dedup() {
        let cfg = test_config();
        let msg = intake_msg(
            555,
            "alice@onix.dev",
            "[OnixResearch/kiln] Add Zulip bridge",
            "priority: 80\npaths: crates/kiln-adapter-zulip, flake.nix\nImplement event queue reconnect.",
        );
        let first = project_intake_message(&msg, &cfg)
            .unwrap_or_else(|_| unreachable!())
            .unwrap_or_else(|| unreachable!());
        let second = project_intake_message(&msg, &cfg)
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

        let mut dedup = IntakeDeduplicator::new(16);
        assert!(dedup.admit(&first));
        assert!(!dedup.admit(&second));
    }

    #[test]
    fn rejects_unauthorized_and_secret_bearing_intake_messages() {
        let cfg = test_config();
        let unauth = intake_msg(1, "stranger@evil.com", "[OnixResearch/kiln] Hi", "work");
        assert!(matches!(
            project_intake_message(&unauth, &cfg),
            Err(IntakeError::Unauthorized { .. })
        ));

        let leaky = intake_msg(
            2,
            "alice@onix.dev",
            "[OnixResearch/kiln] Leak",
            "use ghp_secret1234567890",
        );
        assert_eq!(
            project_intake_message(&leaky, &cfg),
            Err(IntakeError::SecretRejected)
        );
    }
}
