/// Typed kind of one swarm board entry.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum BoardPostKind {
    Brief,
    Status,
    Handoff,
    Review,
    Verdict,
    Decision,
    Failover,
    Watchdog,
}

impl BoardPostKind {
    /// Privileged kinds emitted only by typed control-plane transitions,
    /// never by raw untrusted board posts.
    #[must_use]
    pub const fn is_privileged(self) -> bool {
        matches!(self, Self::Verdict | Self::Failover | Self::Watchdog)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Brief => "brief",
            Self::Status => "status",
            Self::Handoff => "handoff",
            Self::Review => "review",
            Self::Verdict => "verdict",
            Self::Decision => "decision",
            Self::Failover => "failover",
            Self::Watchdog => "watchdog",
        }
    }
}

/// Explicit `@mention` target carried by a board post.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "target", rename_all = "snake_case")]
pub enum MentionTarget {
    Member(alloc::string::String),
    Role(super::super::model::SwarmRole),
    All,
}

impl MentionTarget {
    /// Validate a mention target's syntax.
    ///
    /// # Errors
    /// Refuses malformed member names.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if let Self::Member(name) = self
            && !super::super::model::gamma::valid_member_name(name)
        {
            return Err(crate::support::refusal(
                "fleet_swarm_mention",
                "mentions",
                "mentioned member name must match [a-z0-9][a-z0-9-]*",
            ));
        }
        Ok(())
    }

    /// True if this mention wakes `member`.
    #[must_use]
    pub fn matches_member(&self, member: &super::super::model::SwarmMember) -> bool {
        match self {
            Self::Member(name) => name == &member.name,
            Self::Role(role) => *role == member.role,
            Self::All => true,
        }
    }
}

/// One append-only message on a swarm run board.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardPost {
    pub seq: u64,
    pub sender: alloc::string::String,
    pub sender_role: super::super::model::SwarmRole,
    pub kind: BoardPostKind,
    pub mentions: alloc::vec::Vec<MentionTarget>,
    pub body: alloc::string::String,
    pub posted_ms: u64,
    #[serde(default = "crate::support::none")]
    pub in_reply_to: Option<u64>,
    #[serde(default = "crate::support::none")]
    pub candidate_commit: Option<alloc::string::String>,
}

/// Internal append payload for [`SwarmBoard::append`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct BoardAppendEntry {
    pub(crate) sender: alloc::string::String,
    pub(crate) sender_role: super::super::model::SwarmRole,
    pub(crate) kind: BoardPostKind,
    pub(crate) mentions: alloc::vec::Vec<MentionTarget>,
    pub(crate) body: alloc::string::String,
    pub(crate) in_reply_to: Option<u64>,
    pub(crate) candidate_commit: Option<alloc::string::String>,
    pub(crate) posted_ms: u64,
}

/// Append-only run board with monotonic sequence numbers starting at 1.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmBoard {
    pub next_seq: u64,
    pub posts: alloc::vec::Vec<BoardPost>,
}

impl Default for SwarmBoard {
    fn default() -> Self {
        Self {
            next_seq: 1,
            posts: alloc::vec::Vec::new(),
        }
    }
}

impl SwarmBoard {
    /// Highest sequence number recorded on this board, or 0 if empty.
    #[must_use]
    pub fn head_seq(&self) -> u64 {
        self.posts.last().map_or(0, |post| post.seq)
    }

    /// Oldest posts with `seq > since_seq`, capped at `limit`.
    #[must_use]
    pub fn read_since(
        &self,
        since_seq: u64,
        limit: impl core::convert::TryInto<u64>,
    ) -> alloc::vec::Vec<BoardPost> {
        let cap: u64 = match limit.try_into() {
            Ok(requested) => requested.clamp(1, super::super::model::alpha::MAX_READ_LIMIT_U64),
            Err(_) => super::super::model::alpha::MAX_READ_LIMIT_U64,
        };
        let mut out = alloc::vec::Vec::with_capacity(
            super::super::model::MAX_READ_LIMIT.min(self.posts.len()),
        );
        let mut collected: u64 = 0;
        for post in &self.posts {
            if post.seq > since_seq {
                if collected >= cap {
                    break;
                }
                out.push(post.clone());
                collected = collected.saturating_add(1);
            }
        }
        out
    }

    /// Exact posts matching `seqs`, returned in monotonic sequence order
    /// without duplicates. Missing sequence numbers are omitted.
    #[must_use]
    pub fn read_seqs(&self, seqs: &[u64]) -> alloc::vec::Vec<BoardPost> {
        self.posts
            .iter()
            .filter(|post| seqs.contains(&post.seq))
            .take(super::super::model::MAX_READ_LIMIT)
            .cloned()
            .collect()
    }

    /// Sequence numbers after `since_seq` whose explicit mentions target
    /// `member` (excluding posts sent by `member` itself).
    #[must_use]
    pub fn unread_mentions_for(
        &self,
        member: &super::super::model::SwarmMember,
        since_seq: u64,
    ) -> alloc::vec::Vec<u64> {
        self.posts
            .iter()
            .filter(|post| {
                post.seq > since_seq
                    && post.sender != member.name
                    && post
                        .mentions
                        .iter()
                        .any(|mention| mention.matches_member(member))
            })
            .map(|post| post.seq)
            .collect()
    }

    fn validate_append_entry(&self, entry: &BoardAppendEntry) -> crate::types::CoreResult<()> {
        if self.posts.len() >= super::super::model::MAX_BOARD_POSTS {
            return Err(crate::support::refusal(
                "fleet_swarm_board_limit",
                "board.posts",
                "swarm board reached its post bound",
            ));
        }
        if entry.mentions.len() > super::super::model::MAX_POST_MENTIONS {
            return Err(crate::support::refusal(
                "fleet_swarm_mention",
                "mentions",
                "board post exceeds the mention bound",
            ));
        }
        for mention in &entry.mentions {
            mention.validate()?;
        }
        if !super::super::model::gamma::valid_body_text(
            &entry.body,
            super::super::model::MAX_POST_BODY_BYTES,
        ) {
            return Err(crate::support::refusal(
                "fleet_swarm_body",
                "body",
                "board post body is empty, oversized, or contains NUL",
            ));
        }
        if let Some(reply_seq) = entry.in_reply_to
            && (reply_seq == 0 || reply_seq > self.head_seq())
        {
            return Err(crate::support::refusal(
                "fleet_swarm_reply",
                "in_reply_to",
                "in_reply_to does not refer to an existing board sequence",
            ));
        }
        if let Some(commit) = &entry.candidate_commit
            && !super::super::model::gamma::valid_commit_sha(commit)
        {
            return Err(crate::support::refusal(
                "fleet_swarm_commit",
                "candidate_commit",
                "candidate commit must be a 40- or 64-character lowercase hex id",
            ));
        }
        Ok(())
    }

    pub(crate) fn append(
        &mut self,
        entry: BoardAppendEntry,
    ) -> crate::types::CoreResult<BoardPost> {
        self.validate_append_entry(&entry)?;
        let seq = self.next_seq;
        let next_seq = seq.checked_add(1).ok_or_else(|| {
            crate::support::refusal(
                "fleet_swarm_board_limit",
                "board.next_seq",
                "swarm board sequence numbers are exhausted",
            )
        })?;
        let post = BoardPost {
            seq,
            sender: entry.sender,
            sender_role: entry.sender_role,
            kind: entry.kind,
            mentions: entry.mentions,
            body: entry.body,
            posted_ms: entry.posted_ms,
            in_reply_to: entry.in_reply_to,
            candidate_commit: entry.candidate_commit,
        };
        self.next_seq = next_seq;
        self.posts.push(post.clone());
        Ok(post)
    }
}
