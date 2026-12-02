//! Pure Swarm coordination & Kiln Fleet mirror formatting, parsing,
//! secret-token scrubbing, stream/topic routing, and `/v1/watch` projection.
//!
//! Performs zero network or filesystem I/O. Every mirrored body passes through
//! [`scrub_secrets`] and bounded UTF-8 truncation so secrets and oversized
//! payloads can never leak to Zulip.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use kiln_fleet_core::watch::{WatchEvent, WatchEventKind, WatchResourceKind};
use kiln_provider_api::PortResult;
use kiln_provider_api::messaging::{ChannelRef, OutboundMessage, ThreadKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::ZulipAdapterConfig;

/// Replacement placeholder written by [`scrub_secrets`] when secret-shaped text is encountered.
pub const REDACTED_TOKEN: &str = "[REDACTED]";
/// Minimum length of an unstructured token run treated as a potential credential.
pub const MIN_SECRET_TOKEN_RUN: usize = 32;

const SECRET_PREFIX_MARKERS: [&str; 14] = [
    "SECRETSPEC_",
    "/run/secrets",
    "ghp_",
    "github_pat_",
    "gho_",
    "ghs_",
    "ghu_",
    "sk-",
    "xoxb-",
    "xoxp-",
    "kiln_tok_",
    "kiln_",
    "rad_",
    "zulip_key_",
];

const SECRET_ASSIGNMENT_KEYS: [&str; 6] = [
    "api_key=",
    "apikey=",
    "token=",
    "password=",
    "secret=",
    "authorization:",
];

/// Outbound Zulip stream message produced by pure mirror routing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ZulipOutboundMessage {
    pub stream: String,
    pub topic: String,
    pub content: String,
}

impl ZulipOutboundMessage {
    /// Convert into a provider-neutral [`OutboundMessage`] for [`kiln_provider_api::messaging::MessagingPort`].
    ///
    /// # Errors
    /// Returns [`kiln_provider_api::PortFailure`] if channel or topic violates bounds.
    pub fn to_port_message(&self) -> PortResult<OutboundMessage> {
        let channel = ChannelRef::channel(self.stream.clone())?;
        let thread = Some(ThreadKey::new(self.topic.clone())?);
        Ok(OutboundMessage::new(channel, thread, self.content.clone()))
    }
}

/// Structured Kiln coordination / fleet event mirrored to Zulip streams.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CoordinationEvent {
    Claim {
        claim_id: String,
        fence: u64,
        target: String,
        path: String,
        holder: String,
        #[serde(default)]
        host: Option<String>,
        purpose: String,
        eta_rfc3339: String,
    },
    Renew {
        claim_id: String,
        fence: u64,
        target: String,
        path: String,
        holder: String,
        eta_rfc3339: String,
    },
    Release {
        claim_id: String,
        fence: u64,
        target: String,
        path: String,
        holder: String,
        #[serde(default)]
        note: Option<String>,
    },
    Handoff {
        attempt_id: String,
        fence: u64,
        target: String,
        commit: String,
        holder: String,
        #[serde(default)]
        summary: Option<String>,
    },
    Decision {
        decision_id: String,
        attempt_id: String,
        summary: String,
        question: String,
    },
    Announce {
        phase: String,
        summary: String,
        actor: String,
        #[serde(default)]
        detail: Option<String>,
    },
    Swarm {
        swarm_id: String,
        phase: String,
        summary: String,
        #[serde(default)]
        members: Vec<String>,
    },
    MergeTrain {
        repository: String,
        target_branch: String,
        event_kind: String,
        #[serde(default)]
        pr_numbers: Vec<u64>,
        #[serde(default)]
        actor: Option<String>,
        #[serde(default)]
        details: Option<String>,
    },
}

/// Structured verb parsed back from a mirrored Zulip coordination message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoordinationVerb {
    Claim,
    Renew,
    Release,
    Handoff,
    Decision,
    Announce,
    Swarm,
    MergeTrain,
}

impl CoordinationVerb {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claim => "CLAIM",
            Self::Renew => "RENEW",
            Self::Release => "RELEASE",
            Self::Handoff => "HANDOFF",
            Self::Decision => "DECISION",
            Self::Announce => "ANNOUNCE",
            Self::Swarm => "SWARM",
            Self::MergeTrain => "MERGE_TRAIN",
        }
    }

    #[must_use]
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim() {
            "CLAIM" => Some(Self::Claim),
            "RENEW" => Some(Self::Renew),
            "RELEASE" => Some(Self::Release),
            "HANDOFF" => Some(Self::Handoff),
            "DECISION" => Some(Self::Decision),
            "ANNOUNCE" => Some(Self::Announce),
            "SWARM" => Some(Self::Swarm),
            "MERGE_TRAIN" => Some(Self::MergeTrain),
            _ => None,
        }
    }
}

/// Parsed representation of a structured coordination message read back from Zulip.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ParsedCoordinationMessage {
    pub verb: CoordinationVerb,
    pub subject: String,
    pub stream: String,
    pub topic: String,
    pub fields: BTreeMap<String, String>,
}

/// Scrub known secret markers, `Bearer`/`Basic` auth values, `key=value`
/// credentials, and high-entropy token-shaped runs from free text.
///
/// Preserves normal prose and structured 40-char git SHA / 64-char BLAKE3 hex
/// digests only when they do not carry a secret prefix.
#[must_use]
pub fn scrub_secrets(input: &str) -> String {
    let mut out_lines = Vec::new();
    for line in input.lines() {
        out_lines.push(scrub_line(line));
    }
    let mut joined = out_lines.join("\n");
    if input.ends_with('\n') {
        joined.push('\n');
    }
    joined
}

fn scrub_line(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.char_indices().peekable();
    let mut redact_next_word = false;

    while let Some((start, ch)) = chars.peek().copied() {
        if ch.is_whitespace() {
            out.push(ch);
            chars.next();
            continue;
        }
        let mut end = start;
        while let Some((idx, c)) = chars.peek().copied() {
            if c.is_whitespace() {
                break;
            }
            end = idx + c.len_utf8();
            chars.next();
        }
        let token = line.get(start..end).unwrap_or("");
        if redact_next_word {
            out.push_str(REDACTED_TOKEN);
            redact_next_word = false;
            continue;
        }
        let lower = token.to_ascii_lowercase();
        if lower == "bearer" || lower == "basic" {
            out.push_str(token);
            redact_next_word = true;
            continue;
        }
        if let Some(redacted) = scrub_assignment_token(token, &lower) {
            out.push_str(&redacted);
            continue;
        }
        if is_secret_shaped_token(token) {
            out.push_str(REDACTED_TOKEN);
        } else {
            out.push_str(token);
        }
    }
    out
}

fn scrub_assignment_token(token: &str, lower: &str) -> Option<String> {
    for key in SECRET_ASSIGNMENT_KEYS {
        if let Some(pos) = lower.find(key) {
            let prefix_end = pos + key.len();
            let prefix = token.get(..prefix_end)?;
            return Some(format!("{prefix}{REDACTED_TOKEN}"));
        }
    }
    None
}

fn is_secret_shaped_token(token: &str) -> bool {
    let stripped = token
        .trim_matches(|c: char| matches!(c, '`' | '\'' | '"' | ',' | ';' | ')' | '(' | '[' | ']'));
    if stripped.is_empty() {
        return false;
    }
    for marker in SECRET_PREFIX_MARKERS {
        if stripped.contains(marker) {
            return true;
        }
    }
    // JWTs (`header.payload.signature` with long base64url segments).
    if stripped.len() >= MIN_SECRET_TOKEN_RUN
        && stripped.split('.').count() == 3
        && stripped.starts_with("eyJ")
    {
        return true;
    }
    if stripped.len() >= MIN_SECRET_TOKEN_RUN
        && stripped
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+' | b'/' | b'='))
    {
        // Preserve exact lowercase git SHA-1 (40) or BLAKE3 (64) hex digests.
        let is_exact_hex_digest = (stripped.len() == 40 || stripped.len() == 64)
            && stripped
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if is_exact_hex_digest {
            return false;
        }
        // Preserve normal repo slugs and filesystem paths (`owner/repo`, `crates/foo/bar`)
        // unless they carry base64 `+`/`=` characters or a 32+ char high-entropy segment.
        if stripped.contains('/') {
            let has_b64_markers = stripped.contains('+') || stripped.contains('=');
            let has_secret_segment = stripped
                .split('/')
                .any(|seg| seg.len() >= MIN_SECRET_TOKEN_RUN && looks_high_entropy(seg));
            return has_b64_markers || has_secret_segment;
        }
        return looks_high_entropy(stripped);
    }
    false
}

fn looks_high_entropy(segment: &str) -> bool {
    let has_upper = segment.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = segment.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = segment.bytes().any(|b| b.is_ascii_digit());
    let has_b64_punct = segment.bytes().any(|b| matches!(b, b'+' | b'='));
    let classes =
        u8::from(has_upper) + u8::from(has_lower) + u8::from(has_digit) + u8::from(has_b64_punct);
    classes >= 2
}

/// Return `true` if `text` still contains any forbidden secret prefix marker.
#[must_use]
pub fn contains_secret_marker(text: &str) -> bool {
    SECRET_PREFIX_MARKERS
        .iter()
        .any(|marker| text.contains(marker))
        || text.contains("Bearer ")
        || text.contains("Basic ")
}

/// Truncate a string to at most `max_bytes` UTF-8 bytes without splitting a
/// multi-byte scalar value.
#[must_use]
pub fn truncate_utf8_bytes(input: &str, max_bytes: usize) -> String {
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
    input.get(..end).unwrap_or("").to_owned()
}

/// Format a deterministic, sanitized single-line Zulip topic bounded to `max_topic_bytes`.
#[must_use]
pub fn format_topic(raw: &str, max_topic_bytes: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let base = if collapsed.is_empty() {
        "general".to_owned()
    } else {
        collapsed
    };
    let scrubbed = scrub_secrets(&base);
    if scrubbed.len() <= max_topic_bytes {
        return scrubbed;
    }
    let suffix = "...";
    if max_topic_bytes <= suffix.len() {
        return truncate_utf8_bytes(&scrubbed, max_topic_bytes);
    }
    let mut truncated = truncate_utf8_bytes(&scrubbed, max_topic_bytes - suffix.len());
    truncated.push_str(suffix);
    truncated
}

/// Format a message body bounded to `max_message_bytes` with secret scrubbing.
#[must_use]
pub fn bound_and_scrub_content(raw: &str, max_message_bytes: usize) -> String {
    let scrubbed = scrub_secrets(raw);
    if scrubbed.len() <= max_message_bytes {
        return scrubbed;
    }
    let suffix = "\n... (truncated)";
    if max_message_bytes <= suffix.len() {
        return truncate_utf8_bytes(&scrubbed, max_message_bytes);
    }
    let mut truncated = truncate_utf8_bytes(&scrubbed, max_message_bytes - suffix.len());
    truncated.push_str(suffix);
    truncated
}

/// Route and render one structured [`CoordinationEvent`] into a scrubbed,
/// bounded [`ZulipOutboundMessage`].
#[must_use]
pub fn route_coordination_event(
    event: &CoordinationEvent,
    config: &ZulipAdapterConfig,
) -> ZulipOutboundMessage {
    let max_topic = config.topics.max_topic_bytes;
    let max_body = config.limits.max_message_bytes;

    let (stream, topic, body) = match event {
        CoordinationEvent::Claim {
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
            lines.push(format!("purpose: {}", scrub_secrets(purpose)));
            (
                config.streams.claims_stream.clone(),
                format_topic(&format!("{target} {path}"), max_topic),
                lines.join("\n"),
            )
        }
        CoordinationEvent::Renew {
            claim_id,
            fence,
            target,
            path,
            holder,
            eta_rfc3339,
        } => {
            let lines = [
                format!("**RENEW** `{target} {path}`"),
                format!("claim_id: `{claim_id}`"),
                format!("fence: `{fence}`"),
                format!("holder: `{holder}`"),
                format!("eta: `{eta_rfc3339}`"),
            ];
            (
                config.streams.claims_stream.clone(),
                format_topic(&format!("{target} {path}"), max_topic),
                lines.join("\n"),
            )
        }
        CoordinationEvent::Release {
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
                lines.push(format!("note: {}", scrub_secrets(note)));
            }
            (
                config.streams.claims_stream.clone(),
                format_topic(&format!("{target} {path}"), max_topic),
                lines.join("\n"),
            )
        }
        CoordinationEvent::Handoff {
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
                lines.push(format!("summary: {}", scrub_secrets(summary)));
            }
            (
                config.streams.claims_stream.clone(),
                format_topic(target, max_topic),
                lines.join("\n"),
            )
        }
        CoordinationEvent::Decision {
            decision_id,
            attempt_id,
            summary,
            question,
        } => {
            let lines = [
                format!("**DECISION** `{decision_id}`"),
                format!("attempt_id: `{attempt_id}`"),
                format!("summary: {}", scrub_secrets(summary)),
                format!("question: {}", scrub_secrets(question)),
            ];
            (
                config.streams.general_stream.clone(),
                format_topic(&format!("decision {decision_id}"), max_topic),
                lines.join("\n"),
            )
        }
        CoordinationEvent::Announce {
            phase,
            summary,
            actor,
            detail,
        } => {
            let mut lines = vec![
                format!("**ANNOUNCE** `{phase}`"),
                format!("actor: `{actor}`"),
                format!("summary: {}", scrub_secrets(summary)),
            ];
            if let Some(detail) = detail {
                lines.push(format!("detail: {}", scrub_secrets(detail)));
            }
            (
                config.streams.announce_stream.clone(),
                format_topic(&config.topics.announce_topic, max_topic),
                lines.join("\n"),
            )
        }
        CoordinationEvent::Swarm {
            swarm_id,
            phase,
            summary,
            members,
        } => {
            let mut lines = vec![
                format!("**SWARM** `{swarm_id}`"),
                format!("phase: `{phase}`"),
                format!("summary: {}", scrub_secrets(summary)),
            ];
            if !members.is_empty() {
                lines.push(format!("members: {}", members.join(", ")));
            }
            (
                config.streams.swarms_stream.clone(),
                format_topic(swarm_id, max_topic),
                lines.join("\n"),
            )
        }
        CoordinationEvent::MergeTrain {
            repository,
            target_branch,
            event_kind,
            pr_numbers,
            actor,
            details,
        } => {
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
                lines.push(format!("details: {}", scrub_secrets(details)));
            }
            (
                config.streams.merge_train_stream.clone(),
                format_topic(&format!("{repository} -> {target_branch}"), max_topic),
                lines.join("\n"),
            )
        }
    };

    ZulipOutboundMessage {
        stream,
        topic,
        content: bound_and_scrub_content(&body, max_body),
    }
}

/// Parse a structured Kiln coordination message posted in Zulip back into its
/// verb, subject, and key/value fields.
#[must_use]
pub fn parse_coordination_message(
    stream: &str,
    topic: &str,
    content: &str,
) -> Option<ParsedCoordinationMessage> {
    let mut lines = content.lines();
    let first = lines.next()?.trim();
    let (verb_token, subject_raw) = if let Some(rest) = first.strip_prefix("**") {
        let (v, after) = rest.split_once("**")?;
        (v.trim(), after.trim())
    } else {
        first.split_once(' ')?
    };
    let verb = CoordinationVerb::parse(verb_token)?;
    let subject = subject_raw.trim_matches('`').trim().to_owned();
    if subject.is_empty() {
        return None;
    }

    let mut fields = BTreeMap::new();
    for line in lines {
        let trimmed = line.trim();
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().trim_matches('`').trim().to_owned();
            if !key.is_empty() && !val.is_empty() {
                fields.insert(key, val);
            }
        }
    }

    Some(ParsedCoordinationMessage {
        verb,
        subject,
        stream: stream.to_owned(),
        topic: topic.to_owned(),
        fields,
    })
}

/// Project one Kiln Fleet `/v1/watch` event into a mirrored [`ZulipOutboundMessage`].
///
/// Returns `None` for synthetic `Bookmark` keepalive events.
#[must_use]
pub fn project_watch_event(
    event: &WatchEvent,
    config: &ZulipAdapterConfig,
) -> Option<ZulipOutboundMessage> {
    if event.kind == WatchEventKind::Bookmark || event.resource == WatchResourceKind::Bookmark {
        return None;
    }

    let payload: Option<Value> = event
        .payload_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok());
    let verb_str = match event.kind {
        WatchEventKind::Added => "added",
        WatchEventKind::Modified => "modified",
        WatchEventKind::Deleted => "deleted",
        WatchEventKind::Bookmark => return None,
    };

    match event.resource {
        WatchResourceKind::Claim => {
            let target = payload_str(payload.as_ref(), "target")
                .or_else(|| payload_str(payload.as_ref(), "scope"))
                .unwrap_or(&event.key);
            let path = payload_str(payload.as_ref(), "path").unwrap_or(".");
            let holder = payload_str(payload.as_ref(), "holder")
                .or_else(|| payload_str(payload.as_ref(), "session"))
                .unwrap_or("unknown");
            let fence = payload_u64(payload.as_ref(), "fence").unwrap_or(event.rv);
            let coord = match event.kind {
                WatchEventKind::Added => CoordinationEvent::Claim {
                    claim_id: event.key.clone(),
                    fence,
                    target: target.to_owned(),
                    path: path.to_owned(),
                    holder: holder.to_owned(),
                    host: payload_str(payload.as_ref(), "host").map(str::to_owned),
                    purpose: payload_str(payload.as_ref(), "purpose")
                        .unwrap_or("fleet claim")
                        .to_owned(),
                    eta_rfc3339: payload_str(payload.as_ref(), "eta")
                        .unwrap_or("active")
                        .to_owned(),
                },
                WatchEventKind::Modified => CoordinationEvent::Renew {
                    claim_id: event.key.clone(),
                    fence,
                    target: target.to_owned(),
                    path: path.to_owned(),
                    holder: holder.to_owned(),
                    eta_rfc3339: payload_str(payload.as_ref(), "eta")
                        .unwrap_or("renewed")
                        .to_owned(),
                },
                WatchEventKind::Deleted => CoordinationEvent::Release {
                    claim_id: event.key.clone(),
                    fence,
                    target: target.to_owned(),
                    path: path.to_owned(),
                    holder: holder.to_owned(),
                    note: payload_str(payload.as_ref(), "note").map(str::to_owned),
                },
                WatchEventKind::Bookmark => return None,
            };
            Some(route_coordination_event(&coord, config))
        }
        WatchResourceKind::Swarm => {
            let summary = payload_str(payload.as_ref(), "summary")
                .or_else(|| payload_str(payload.as_ref(), "state"))
                .unwrap_or(verb_str);
            let coord = CoordinationEvent::Swarm {
                swarm_id: event.key.clone(),
                phase: verb_str.to_owned(),
                summary: summary.to_owned(),
                members: Vec::new(),
            };
            Some(route_coordination_event(&coord, config))
        }
        WatchResourceKind::Decision => {
            let attempt = payload_str(payload.as_ref(), "attempt_id").unwrap_or("unknown");
            let question = payload_str(payload.as_ref(), "question")
                .or_else(|| payload_str(payload.as_ref(), "summary"))
                .unwrap_or("operator decision requested");
            let coord = CoordinationEvent::Decision {
                decision_id: event.key.clone(),
                attempt_id: attempt.to_owned(),
                summary: format!("decision {verb_str} (rv={})", event.rv),
                question: question.to_owned(),
            };
            Some(route_coordination_event(&coord, config))
        }
        WatchResourceKind::Machine
        | WatchResourceKind::MachineDrift
        | WatchResourceKind::MachineScheduling
        | WatchResourceKind::DisruptionBudget
        | WatchResourceKind::Finalizer
        | WatchResourceKind::Work
        | WatchResourceKind::Attempt => {
            let resource_label = watch_resource_label(event.resource);
            let detail = event.payload_json.as_deref().map(scrub_secrets);
            let coord = CoordinationEvent::Announce {
                phase: format!("{resource_label}.{verb_str}"),
                summary: format!(
                    "{resource_label} `{}` {verb_str} (rv={})",
                    event.key, event.rv
                ),
                actor: "kiln-fleet".to_owned(),
                detail,
            };
            Some(route_coordination_event(&coord, config))
        }
        WatchResourceKind::Bookmark => None,
    }
}

const fn watch_resource_label(resource: WatchResourceKind) -> &'static str {
    match resource {
        WatchResourceKind::Claim => "claim",
        WatchResourceKind::Machine => "machine",
        WatchResourceKind::MachineDrift => "machine_drift",
        WatchResourceKind::MachineScheduling => "machine_scheduling",
        WatchResourceKind::DisruptionBudget => "disruption_budget",
        WatchResourceKind::Finalizer => "finalizer",
        WatchResourceKind::Work => "work",
        WatchResourceKind::Attempt => "attempt",
        WatchResourceKind::Decision => "decision",
        WatchResourceKind::Swarm => "swarm",
        WatchResourceKind::Bookmark => "bookmark",
    }
}

fn payload_str<'a>(payload: Option<&'a Value>, field: &str) -> Option<&'a str> {
    payload.and_then(|v| v.get(field)).and_then(Value::as_str)
}

fn payload_u64(payload: Option<&Value>, field: &str) -> Option<u64> {
    payload.and_then(|v| v.get(field)).and_then(Value::as_u64)
}

/// Bounded watch-event deduplicator preventing double-mirroring of replayed `rv`s.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MirrorDeduplicator {
    capacity: usize,
    order: VecDeque<u64>,
    seen: BTreeSet<u64>,
}

impl MirrorDeduplicator {
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            order: VecDeque::new(),
            seen: BTreeSet::new(),
        }
    }

    /// Return `true` if `rv` has not been mirrored yet and record it.
    pub fn admit(&mut self, rv: u64) -> bool {
        if !self.seen.insert(rv) {
            return false;
        }
        self.order.push_back(rv);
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
            allowed_senders: BTreeSet::new(),
            admin_senders: BTreeSet::new(),
            command_prefix: DEFAULT_COMMAND_PREFIX.to_owned(),
            mention_trigger: DEFAULT_MENTION_TRIGGER.to_owned(),
            limits: LimitsConfig::default(),
            retry: RetryPolicyConfig::default(),
        }
    }

    #[test]
    fn scrubs_all_secret_patterns_while_preserving_git_shas() {
        let sha = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2";
        let raw = format!(
            "commit {sha} using Bearer my-secret-jwt and ghp_1234567890abcdef and api_key=hunter2 and SECRETSPEC_ZULIP and AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"
        );
        let scrubbed = scrub_secrets(&raw);
        assert!(scrubbed.contains(sha));
        assert!(!scrubbed.contains("my-secret-jwt"));
        assert!(!scrubbed.contains("ghp_1234567890abcdef"));
        assert!(!scrubbed.contains("hunter2"));
        assert!(!scrubbed.contains("SECRETSPEC_ZULIP"));
        assert!(!scrubbed.contains("AbCdEfGhIjKlMnOpQrStUvWxYz0123456789"));
        assert!(scrubbed.contains(REDACTED_TOKEN));
    }

    #[test]
    fn coordination_events_route_and_round_trip_cleanly() {
        let cfg = test_config();
        let claim = CoordinationEvent::Claim {
            claim_id: "claim-99".to_owned(),
            fence: 42,
            target: "OnixResearch/kiln".to_owned(),
            path: "crates/kiln-adapter-zulip".to_owned(),
            holder: "zulip:britton".to_owned(),
            host: Some("britton-desktop".to_owned()),
            purpose: "implement adapter with ghp_leakedsecret".to_owned(),
            eta_rfc3339: "2026-12-02T16:00:00Z".to_owned(),
        };
        let outbound = route_coordination_event(&claim, &cfg);
        assert_eq!(outbound.stream, "kiln-claims");
        assert_eq!(
            outbound.topic,
            "OnixResearch/kiln crates/kiln-adapter-zulip"
        );
        assert!(!outbound.content.contains("ghp_leakedsecret"));
        assert!(outbound.content.contains(REDACTED_TOKEN));

        let parsed =
            parse_coordination_message(&outbound.stream, &outbound.topic, &outbound.content)
                .unwrap_or_else(|| unreachable!());
        assert_eq!(parsed.verb, CoordinationVerb::Claim);
        assert_eq!(
            parsed.subject,
            "OnixResearch/kiln crates/kiln-adapter-zulip"
        );
        assert_eq!(parsed.fields.get("fence").map(String::as_str), Some("42"));

        let mt = CoordinationEvent::MergeTrain {
            repository: "OnixResearch/kiln".to_owned(),
            target_branch: "main".to_owned(),
            event_kind: "enqueued".to_owned(),
            pr_numbers: vec![101, 102],
            actor: Some("zulip:britton".to_owned()),
            details: Some("queued".to_owned()),
        };
        let mt_msg = route_coordination_event(&mt, &cfg);
        assert_eq!(mt_msg.stream, "kiln-merge-train");
        assert_eq!(mt_msg.topic, "OnixResearch/kiln -> main");
        let mt_parsed = parse_coordination_message(&mt_msg.stream, &mt_msg.topic, &mt_msg.content)
            .unwrap_or_else(|| unreachable!());
        assert_eq!(mt_parsed.verb, CoordinationVerb::MergeTrain);
    }

    #[test]
    fn topic_truncation_is_utf8_safe_and_bounded() {
        let long =
            "OnixResearch/very-long-repository-name crates/deeply/nested/path/component/éééé";
        let topic = format_topic(long, 60);
        assert!(topic.len() <= 60);
        assert!(topic.ends_with("..."));
    }

    #[test]
    fn watch_event_projects_claims_swarms_and_skips_bookmarks() {
        let cfg = test_config();
        let bookmark = WatchEvent {
            rv: 5,
            kind: WatchEventKind::Bookmark,
            resource: WatchResourceKind::Bookmark,
            key: "bookmark".to_owned(),
            observed_ms: 1_000,
            payload_json: None,
        };
        assert!(project_watch_event(&bookmark, &cfg).is_none());

        let claim = WatchEvent {
            rv: 6,
            kind: WatchEventKind::Added,
            resource: WatchResourceKind::Claim,
            key: "claim-7".to_owned(),
            observed_ms: 2_000,
            payload_json: Some(
                r#"{"target":"OnixResearch/kiln","path":"crates/kiln-fleet","holder":"omp","fence":7,"purpose":"fix token Bearer secret123"}"#
                    .to_owned(),
            ),
        };
        let projected = project_watch_event(&claim, &cfg).unwrap_or_else(|| unreachable!());
        assert_eq!(projected.stream, "kiln-claims");
        assert!(!projected.content.contains("secret123"));
    }
}
