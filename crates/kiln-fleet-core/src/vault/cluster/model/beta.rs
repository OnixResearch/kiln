/// Lifecycle phase of one swarm run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmRunPhase {
    Active,
    ReadyForPublication,
    Escalated,
    Completed,
    Cancelled,
}

/// Explicit authority role of a swarm member.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SwarmRole {
    Coordinator,
    Author,
    Verifier,
}

impl SwarmRole {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Author => "author",
            Self::Verifier => "verifier",
        }
    }
}

/// First-class member execution state.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SwarmMemberState {
    Working,
    Waiting {
        since_seq: u64,
    },
    PausedQuota {
        checkpoint_commit: Option<alloc::string::String>,
        board_cursor: u64,
        reason: alloc::string::String,
        paused_ms: u64,
    },
    Retired,
    Terminal,
}

impl SwarmMemberState {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !matches!(self, Self::Retired | Self::Terminal)
    }

    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Working => "working",
            Self::Waiting { .. } => "waiting",
            Self::PausedQuota { .. } => "paused_quota",
            Self::Retired => "retired",
            Self::Terminal => "terminal",
        }
    }
}

/// Typed provider capacity or quota failure observed on a swarm member.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapacityFailureKind {
    Http503Unavailable,
    RateLimited,
    QuotaExhausted,
}

impl CapacityFailureKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http503Unavailable => "http_503_unavailable",
            Self::RateLimited => "rate_limited",
            Self::QuotaExhausted => "quota_exhausted",
        }
    }

    /// True iff this failure class requires immediate failover without waiting
    /// for [`super::MAX_CONSECUTIVE_CAPACITY_ERRORS`] retries.
    #[must_use]
    pub const fn triggers_immediate_failover(self) -> bool {
        match self {
            Self::QuotaExhausted => true,
            Self::Http503Unavailable | Self::RateLimited => false,
        }
    }
}

/// One member in a swarm run roster.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmMember {
    pub name: alloc::string::String,
    pub role: SwarmRole,
    pub state: SwarmMemberState,
    pub host: alloc::string::String,
    pub harness: alloc::string::String,
    pub model: alloc::string::String,
    pub scope: Option<crate::scope::FleetScope>,
    pub claim_identity: Option<crate::types::ContentId>,
    pub claim_fence: Option<u64>,
    #[serde(default = "crate::support::vec")]
    pub attempt_lineage: alloc::vec::Vec<crate::types::ContentId>,
    pub budget_draw: u64,
    pub last_read_seq: u64,
    pub last_post_seq: Option<u64>,
    pub spawned_ms: u64,
    pub observed_ms: u64,
    #[serde(default = "crate::support::zero_u32")]
    pub failover_count: u32,
    #[serde(default = "crate::support::zero_u32")]
    pub consecutive_capacity_errors: u32,
    #[serde(default = "crate::support::none")]
    pub last_capacity_failure: Option<CapacityFailureKind>,
}

impl SwarmMember {
    /// True iff recorded capacity/quota failures on this member have reached
    /// the automatic failover threshold.
    #[must_use]
    pub const fn capacity_failover_due(&self) -> bool {
        self.consecutive_capacity_errors >= super::MAX_CONSECUTIVE_CAPACITY_ERRORS
            || matches!(
                self.last_capacity_failure,
                Some(CapacityFailureKind::QuotaExhausted)
            )
    }
}

/// Complete state of one Kiln-governed swarm run.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmRun {
    pub identity: crate::types::ContentId,
    pub config: super::SwarmRunConfig,
    pub budget: super::SwarmBudget,
    pub phase: SwarmRunPhase,
    pub members: alloc::collections::BTreeMap<alloc::string::String, SwarmMember>,
    pub board: super::super::feed::SwarmBoard,
    pub verdicts: alloc::vec::Vec<super::super::judge::VerifierVerdict>,
    pub repair_round: u32,
    pub approved_commit: Option<alloc::string::String>,
    pub escalation_reason: Option<alloc::string::String>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

impl SwarmRun {
    /// Count of active (neither retired nor terminal) members.
    #[must_use]
    pub fn active_member_count(&self) -> u64 {
        let mut count: u64 = 0;
        for member in self.members.values() {
            if member.state.is_active() {
                count = count.saturating_add(1);
            }
        }
        count
    }

    /// Deterministically compute the replayable directed weighted mention graph
    /// up to `up_to_seq` (defaults to current board head).
    #[must_use]
    pub fn mention_graph(&self, up_to_seq: Option<u64>) -> super::super::feed::MentionGraph {
        super::super::feed::mention_graph(self, up_to_seq)
    }
}

/// Durable collection of swarm runs inside `FleetState`.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SwarmLedger {
    pub runs: alloc::collections::BTreeMap<crate::types::ContentId, SwarmRun>,
}
