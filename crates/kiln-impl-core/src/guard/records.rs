//! Fleet claim holder, state, mirror, and conflict types.

/// Bound for each of a holder's tool, host and session fields.
pub const MAX_AGENT_FIELD_BYTES: usize = 64;

fn is_bounded_token(value: &str, maximum: usize) -> bool {
    !value.is_empty() && value.len() <= maximum && value.bytes().all(|byte| byte.is_ascii_graphic())
}

fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

/// The agent holding a claim. All agents on one machine share its swarm
/// account, so the tool and session distinguish them.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetAgent {
    pub tool: alloc::string::String,
    pub host: alloc::string::String,
    pub session: alloc::string::String,
}

impl FleetAgent {
    /// Human-facing holder label: `<tool> on <host>, session <session>`.
    #[must_use]
    pub fn label(&self) -> alloc::string::String {
        alloc::format!("{} on {}, session {}", self.tool, self.host, self.session)
    }

    /// # Errors
    /// Refuses empty, oversized, non-ASCII or whitespace-bearing fields.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        for (value, field) in [
            (&self.tool, "holder.tool"),
            (&self.host, "holder.host"),
            (&self.session, "holder.session"),
        ] {
            if !is_bounded_token(value, MAX_AGENT_FIELD_BYTES) {
                return Err(refusal(
                    "fleet_claim_holder",
                    field,
                    "holder field is empty, oversized, non-ASCII or contains whitespace",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimState {
    Open,
    Released {
        at_ms: u64,
        note: alloc::string::String,
    },
    Expired {
        at_ms: u64,
    },
}

/// Outcome of one swarm article post.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorStatus {
    /// Requested and not yet reported.
    Pending,
    /// Posted; the message id once the shell has read it back.
    Posted {
        message_id: Option<alloc::string::String>,
    },
    /// The post outcome is ambiguous. The shell reconciles it by reading the
    /// newest window and never reposts blindly.
    Unknown,
    /// The post definitely did not happen.
    Failed,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetClaim {
    pub identity: crate::types::ContentId,
    pub scope: crate::guard::bounds::FleetScope,
    pub holder: FleetAgent,
    pub purpose: alloc::string::String,
    pub fence: u64,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub initial_fence: Option<u64>,
    pub granted_ms: u64,
    pub expires_ms: u64,
    pub state: ClaimState,
    pub attempt: Option<crate::types::ContentId>,
    pub claim_mirror: MirrorStatus,
    pub release_mirror: MirrorStatus,
}

impl FleetClaim {
    /// Open and unexpired at `now_ms`.
    #[must_use]
    pub fn is_live(&self, now_ms: u64) -> bool {
        self.state == ClaimState::Open && self.expires_ms > now_ms
    }

    /// Fence of the original `CLAIM` article; falls back to [`Self::fence`]
    /// for claims persisted before `initial_fence` was recorded.
    #[must_use]
    pub const fn initial_fence(&self) -> u64 {
        match self.initial_fence {
            Some(fence) => fence,
            None => self.fence,
        }
    }
}

/// The overlapping source that refused an acquisition.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimConflict {
    Claim {
        identity: crate::types::ContentId,
        holder: alloc::string::String,
        scope: alloc::string::String,
    },
    Attempt {
        attempt: crate::types::ContentId,
        scope: alloc::string::String,
    },
    Foreign {
        message_id: alloc::string::String,
        author: alloc::string::String,
        scope: alloc::string::String,
    },
}
