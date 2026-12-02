//! Coordination event records, parsed message types, and bounded mirror deduplicator.

const fn default_none_string() -> Option<String> {
    None
}

const fn default_empty_string_vec() -> Vec<String> {
    Vec::new()
}

const fn default_empty_u64_vec() -> Vec<u64> {
    Vec::new()
}

/// Outbound Zulip stream message produced by pure mirror routing.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZulipOutboundMessage {
    pub stream: String,
    pub topic: String,
    pub content: String,
}

impl ZulipOutboundMessage {
    /// Convert into a provider-neutral [`kiln_provider_api::messaging::OutboundMessage`] for
    /// [`kiln_provider_api::messaging::MessagingPort`].
    ///
    /// # Errors
    /// Returns [`kiln_provider_api::PortFailure`] if channel or topic violates bounds.
    pub fn to_port_message(
        &self,
    ) -> kiln_provider_api::PortResult<kiln_provider_api::messaging::OutboundMessage> {
        let channel = kiln_provider_api::messaging::ChannelRef::channel(self.stream.clone())?;
        let thread = Some(kiln_provider_api::messaging::ThreadKey::new(
            self.topic.clone(),
        )?);
        Ok(kiln_provider_api::messaging::OutboundMessage::new(
            channel,
            thread,
            self.content.clone(),
        ))
    }
}

/// Structured Kiln coordination / fleet event mirrored to Zulip streams.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CoordinationEvent {
    Claim {
        claim_id: String,
        fence: u64,
        target: String,
        path: String,
        holder: String,
        #[serde(default = "default_none_string")]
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
        #[serde(default = "default_none_string")]
        note: Option<String>,
    },
    Handoff {
        attempt_id: String,
        fence: u64,
        target: String,
        commit: String,
        holder: String,
        #[serde(default = "default_none_string")]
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
        #[serde(default = "default_none_string")]
        detail: Option<String>,
    },
    Swarm {
        swarm_id: String,
        phase: String,
        summary: String,
        #[serde(default = "default_empty_string_vec")]
        members: Vec<String>,
    },
    MergeTrain {
        repository: String,
        target_branch: String,
        event_kind: String,
        #[serde(default = "default_empty_u64_vec")]
        pr_numbers: Vec<u64>,
        #[serde(default = "default_none_string")]
        actor: Option<String>,
        #[serde(default = "default_none_string")]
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
    pub fields: std::collections::BTreeMap<String, String>,
}

const MAX_COORDINATION_FIELDS: usize = 64;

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

    let mut fields = std::collections::BTreeMap::new();
    for line in lines {
        if fields.len() >= MAX_COORDINATION_FIELDS {
            break;
        }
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

/// Bounded watch-event deduplicator preventing double-mirroring of replayed `rv`s.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MirrorDeduplicator {
    capacity: u32,
    count: u32,
    order: std::collections::VecDeque<u64>,
    seen: std::collections::BTreeSet<u64>,
}

impl MirrorDeduplicator {
    #[must_use]
    pub fn new(capacity: u32) -> Self {
        Self {
            capacity: capacity.max(1),
            count: 0,
            order: std::collections::VecDeque::new(),
            seen: std::collections::BTreeSet::new(),
        }
    }

    /// Return `true` if `rv` has not been mirrored yet and record it.
    pub fn admit(&mut self, rv: u64) -> bool {
        if !self.seen.insert(rv) {
            return false;
        }
        self.order.push_back(rv);
        self.count = self.count.saturating_add(1);
        while self.count > self.capacity {
            if let Some(evicted) = self.order.pop_front() {
                self.seen.remove(&evicted);
                self.count = self.count.saturating_sub(1);
            } else {
                break;
            }
        }
        true
    }
}
