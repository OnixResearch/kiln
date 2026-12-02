//! Interactive agent sessions and the pure dispatch tick.

mod commit;
mod lifecycle;
mod step;
#[cfg(test)]
mod tests;
mod types;

pub use commit::{record_issued, record_issued_with_policy};
pub use lifecycle::{bind, clear_placing, observe, session_identity};
pub use step::plan_tick;
pub use types::{
    AgentStatus, AttemptView, AttemptViewState, FleetEffect, FleetPolicy, Observation,
    SessionLedger, SessionState, TickInput,
};

use alloc::string::ToString;

pub const FLEET_SESSION_SCHEMA: &str = "kiln.fleet-session.v1";
pub const FLEET_WORKSPACE_SCHEMA: &str = "kiln.fleet-workspace.v1";
pub const MAX_SESSION_TEXT_BYTES: usize = 256;
pub const MAX_WORKSPACE_PATH_BYTES: usize = 512;
pub const MAX_CAUSE_BYTES: usize = 512;
pub const MAX_LIVE_FLEET_SESSIONS: usize = 256;
pub const GIT_SHA1_HEX_BYTES: usize = 40;
pub const GIT_SHA256_HEX_BYTES: usize = 64;
pub const QUESTION_ATTEMPT_CHARS: usize = 12;
pub(super) const MS_PER_MINUTE: u64 = 60 * 1_000;

pub const DEFAULT_TICK_MS: u64 = 15 * 1_000;
pub const DEFAULT_RENEW_BEFORE_MS: u64 = 10 * MS_PER_MINUTE;
pub const DEFAULT_BLOCKED_DECISION_AFTER_MS: u64 = 5 * MS_PER_MINUTE;
pub const DEFAULT_NUDGE_AFTER_MS: u64 = 10 * MS_PER_MINUTE;
pub const DEFAULT_MAX_NUDGES: u32 = 2;
pub const DEFAULT_ATTEMPT_LEASE_MS: u64 = crate::implementation::DEFAULT_LEASE_MS;
pub const DEFAULT_STALE_OBSERVATION_AFTER_MS: u64 = 15 * MS_PER_MINUTE;
pub const DEFAULT_STALE_KEEP_WAITING_LEASES: u32 = 2;
pub const MAX_STALE_KEEP_WAITING_LEASES: u32 = 16;
pub const MIN_TICK_MS: u64 = 1_000;
pub const MAX_NUDGES_BOUND: u32 = 10;

/// The isolated worktree an agent runs in.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionWorkspace {
    pub identity: crate::types::ContentId,
    pub herdr_workspace: alloc::string::String,
    pub pane: alloc::string::String,
    pub path: alloc::string::String,
    pub branch: alloc::string::String,
    pub base_commit: alloc::string::String,
}

impl SessionWorkspace {
    pub fn new(
        herdr_workspace: &str,
        pane: &str,
        path: &str,
        branch: &str,
        base_commit: &str,
    ) -> crate::types::CoreResult<Self> {
        for (value, field) in [
            (herdr_workspace, "workspace.herdr_workspace"),
            (pane, "workspace.pane"),
            (branch, "workspace.branch"),
        ] {
            if !crate::support::bounded_token(value, MAX_SESSION_TEXT_BYTES) {
                return Err(crate::support::refusal(
                    "fleet_session_workspace",
                    field,
                    "workspace label is empty, oversized or malformed",
                ));
            }
        }
        if !path.starts_with('/') || !crate::support::bounded_line(path, MAX_WORKSPACE_PATH_BYTES) {
            return Err(crate::support::refusal(
                "fleet_session_workspace",
                "workspace.path",
                "workspace path must be a bounded absolute path",
            ));
        }
        if !lifecycle::is_commit_hex(base_commit) {
            return Err(crate::support::refusal(
                "fleet_session_workspace",
                "workspace.base_commit",
                "base commit must be a lowercase hexadecimal object id",
            ));
        }
        let mut bytes = alloc::vec::Vec::new();
        for value in [
            FLEET_WORKSPACE_SCHEMA,
            herdr_workspace,
            pane,
            path,
            branch,
            base_commit,
        ] {
            crate::support::push_field(&mut bytes, value, "workspace.identity")?;
        }
        Ok(Self {
            identity: crate::support::content_identity(&bytes)?,
            herdr_workspace: herdr_workspace.to_string(),
            pane: pane.to_string(),
            path: path.to_string(),
            branch: branch.to_string(),
            base_commit: base_commit.to_string(),
        })
    }

    pub fn validate(&self) -> crate::types::CoreResult<()> {
        let expected = Self::new(
            &self.herdr_workspace,
            &self.pane,
            &self.path,
            &self.branch,
            &self.base_commit,
        )?;
        if expected.identity != self.identity {
            return Err(crate::support::refusal(
                "fleet_session_workspace",
                "workspace.identity",
                "workspace identity does not match its fields",
            ));
        }
        Ok(())
    }
}

/// One interactive session.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetSession {
    pub identity: crate::types::ContentId,
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub work: crate::types::ContentId,
    pub work_revision: u64,
    pub machine: alloc::string::String,
    pub kind: alloc::string::String,
    pub agent_name: Option<alloc::string::String>,
    pub workspace: Option<SessionWorkspace>,
    pub state: SessionState,
    pub created_ms: u64,
    pub observed_ms: u64,
    pub worked: bool,
    pub nudges: u32,
    #[serde(default = "crate::support::false_flag")]
    pub prompt_pending: bool,
    #[serde(default = "crate::support::none")]
    pub delivered_decision: Option<crate::types::ContentId>,
    #[serde(default = "crate::support::false_flag")]
    pub decision_raised: bool,
    #[serde(default = "crate::support::none")]
    pub renew_requested_for: Option<u64>,
    #[serde(default = "crate::support::false_flag")]
    pub capture_pending: bool,
    #[serde(default = "crate::support::false_flag")]
    pub cancel_requested: bool,
    #[serde(default = "crate::support::false_flag")]
    pub stop_requested: bool,
    #[serde(default = "crate::support::false_flag")]
    pub stale_decision_raised: bool,
    #[serde(default = "crate::support::zero_u32")]
    pub stale_renewals_remaining: u32,
    #[serde(default = "crate::support::none")]
    pub stale_handled_decision: Option<crate::types::ContentId>,
    #[serde(default = "crate::support::false_flag")]
    pub stale_wait_until_renewal: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Placement {
    pub attempt: crate::types::ContentId,
    pub fence: u64,
    pub work: crate::types::ContentId,
    pub work_revision: u64,
    pub machine: alloc::string::String,
    pub kind: alloc::string::String,
}

impl FleetSession {
    pub fn placing(placement: Placement, now_ms: u64) -> crate::types::CoreResult<Self> {
        placement.attempt.validate()?;
        placement.work.validate()?;
        for (value, field) in [
            (&placement.machine, "session.machine"),
            (&placement.kind, "session.kind"),
        ] {
            if !crate::support::bounded_token(value, MAX_SESSION_TEXT_BYTES) {
                return Err(crate::support::refusal(
                    "fleet_session",
                    field,
                    "session label is empty, oversized or malformed",
                ));
            }
        }
        Ok(Self {
            identity: session_identity(&placement.attempt, placement.fence)?,
            attempt: placement.attempt,
            fence: placement.fence,
            work: placement.work,
            work_revision: placement.work_revision,
            machine: placement.machine,
            kind: placement.kind,
            agent_name: None,
            workspace: None,
            state: SessionState::Placing,
            created_ms: now_ms,
            observed_ms: now_ms,
            worked: false,
            nudges: 0,
            prompt_pending: false,
            delivered_decision: None,
            decision_raised: false,
            renew_requested_for: None,
            capture_pending: false,
            cancel_requested: false,
            stop_requested: false,
            stale_decision_raised: false,
            stale_renewals_remaining: 0,
            stale_handled_decision: None,
            stale_wait_until_renewal: false,
        })
    }

    #[must_use]
    pub const fn observation_age_ms(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.observed_ms)
    }

    #[must_use]
    pub const fn is_observation_stale(&self, now_ms: u64, policy: &FleetPolicy) -> bool {
        policy.stale_observation_after_ms > 0
            && self.state.requires_observation()
            && self.observation_age_ms(now_ms) >= policy.stale_observation_after_ms
    }
}
