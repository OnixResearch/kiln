/// One provider or shell observation of a session.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Observation {
    Started {
        agent_name: alloc::string::String,
        workspace: super::SessionWorkspace,
    },
    StartFailed {
        reason: alloc::string::String,
    },
    Prompted,
    Status {
        status: super::AgentStatus,
    },
    Gone,
    Handoff {
        commit: alloc::string::String,
    },
    Captured,
    CaptureFailed {
        reason: alloc::string::String,
    },
    Cancelled {
        cause: alloc::string::String,
    },
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionLedger {
    pub sessions: alloc::collections::BTreeMap<crate::types::ContentId, super::FleetSession>,
    #[serde(default = "crate::support::map")]
    pub placing: alloc::collections::BTreeMap<crate::types::ContentId, u64>,
}

impl SessionLedger {
    #[must_use]
    pub fn for_attempt(&self, attempt: &crate::types::ContentId) -> Option<&super::FleetSession> {
        self.sessions
            .values()
            .find(|session| &session.attempt == attempt)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptViewState {
    Claimed,
    Executing,
    CandidateProduced,
    Verifying,
    Terminal,
}

impl AttemptViewState {
    #[must_use]
    pub const fn from_phase(phase: crate::implementation::AttemptPhase) -> Self {
        match phase {
            crate::implementation::AttemptPhase::Claimed => Self::Claimed,
            crate::implementation::AttemptPhase::Executing => Self::Executing,
            crate::implementation::AttemptPhase::CandidateProduced => Self::CandidateProduced,
            crate::implementation::AttemptPhase::Verifying => Self::Verifying,
            crate::implementation::AttemptPhase::Verified
            | crate::implementation::AttemptPhase::Blocked
            | crate::implementation::AttemptPhase::Failed
            | crate::implementation::AttemptPhase::Cancelled
            | crate::implementation::AttemptPhase::Superseded => Self::Terminal,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AttemptView {
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub state: AttemptViewState,
    pub lease_expires_ms: u64,
    pub held_by_fleet: bool,
}

impl AttemptView {
    pub(super) fn is_active(&self, now_ms: u64) -> bool {
        self.state != AttemptViewState::Terminal && self.lease_expires_ms > now_ms
    }

    pub(super) fn is_placeable(&self, now_ms: u64) -> bool {
        self.held_by_fleet
            && matches!(
                self.state,
                AttemptViewState::Claimed | AttemptViewState::Executing
            )
            && self.lease_expires_ms > now_ms
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TickInput<'a> {
    pub now_ms: u64,
    pub ledger: &'a SessionLedger,
    pub attempts: &'a [AttemptView],
    pub free_slots: u32,
    pub ready_work: u32,
    pub decisions: &'a crate::decision::DecisionLedger,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetEffect {
    ClaimNext,
    Place {
        attempt: crate::types::ContentId,
        fence: u64,
    },
    Prompt {
        session: crate::types::ContentId,
        text: alloc::string::String,
    },
    Renew {
        attempt: crate::types::ContentId,
        fence: u64,
    },
    Capture {
        session: crate::types::ContentId,
        commit: alloc::string::String,
    },
    RaiseDecision {
        session: crate::types::ContentId,
        question: alloc::string::String,
    },
    Cancel {
        attempt: crate::types::ContentId,
        fence: u64,
        cause: alloc::string::String,
    },
    Stop {
        session: crate::types::ContentId,
    },
}

/// Named dispatch limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetPolicy {
    pub tick_ms: u64,
    pub renew_before_ms: u64,
    pub blocked_decision_after_ms: u64,
    pub nudge_after_ms: u64,
    pub max_nudges: u32,
    pub attempt_lease_ms: u64,
    #[serde(default = "default_stale_observation_after_ms")]
    pub stale_observation_after_ms: u64,
    #[serde(default = "default_stale_keep_waiting_leases")]
    pub stale_keep_waiting_leases: u32,
}

const fn default_stale_observation_after_ms() -> u64 {
    super::DEFAULT_STALE_OBSERVATION_AFTER_MS
}

const fn default_stale_keep_waiting_leases() -> u32 {
    super::DEFAULT_STALE_KEEP_WAITING_LEASES
}

impl Default for FleetPolicy {
    fn default() -> Self {
        Self {
            tick_ms: super::DEFAULT_TICK_MS,
            renew_before_ms: super::DEFAULT_RENEW_BEFORE_MS,
            blocked_decision_after_ms: super::DEFAULT_BLOCKED_DECISION_AFTER_MS,
            nudge_after_ms: super::DEFAULT_NUDGE_AFTER_MS,
            max_nudges: super::DEFAULT_MAX_NUDGES,
            attempt_lease_ms: super::DEFAULT_ATTEMPT_LEASE_MS,
            stale_observation_after_ms: super::DEFAULT_STALE_OBSERVATION_AFTER_MS,
            stale_keep_waiting_leases: super::DEFAULT_STALE_KEEP_WAITING_LEASES,
        }
    }
}

impl FleetPolicy {
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        let is_valid = self.tick_ms >= super::MIN_TICK_MS
            && self.blocked_decision_after_ms > 0
            && self.nudge_after_ms > 0
            && self.max_nudges <= super::MAX_NUDGES_BOUND
            && self.attempt_lease_ms > 0
            && self.attempt_lease_ms <= crate::implementation::MAX_LEASE_MS
            && self.renew_before_ms > 0
            && self.renew_before_ms < self.attempt_lease_ms
            && self.stale_keep_waiting_leases > 0
            && self.stale_keep_waiting_leases <= super::MAX_STALE_KEEP_WAITING_LEASES;
        if !is_valid {
            return Err(crate::support::refusal(
                "fleet_policy",
                "policy",
                "fleet policy limits are outside their bounds",
            ));
        }
        Ok(())
    }
}

/// herdr's agent status, mapped one-to-one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    Idle,
    Working,
    Blocked,
    Done,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionState {
    Placing,
    Starting,
    Prompted,
    Working,
    Blocked { since_ms: u64 },
    Ready { since_ms: u64 },
    HandoffReceived { commit: alloc::string::String },
    Captured,
    Failed { cause: alloc::string::String },
    Cancelled { cause: alloc::string::String },
}

impl SessionState {
    #[must_use]
    pub const fn is_ended(&self) -> bool {
        matches!(
            self,
            Self::Captured | Self::Failed { .. } | Self::Cancelled { .. }
        )
    }

    pub(super) const fn renews(&self) -> bool {
        matches!(
            self,
            Self::Starting
                | Self::Prompted
                | Self::Working
                | Self::Blocked { .. }
                | Self::Ready { .. }
                | Self::HandoffReceived { .. }
        )
    }

    #[must_use]
    pub const fn requires_observation(&self) -> bool {
        matches!(
            self,
            Self::Starting
                | Self::Prompted
                | Self::Working
                | Self::Blocked { .. }
                | Self::Ready { .. }
        )
    }

    pub(super) const fn promptable(&self) -> bool {
        matches!(
            self,
            Self::Prompted | Self::Working | Self::Blocked { .. } | Self::Ready { .. }
        )
    }
}
