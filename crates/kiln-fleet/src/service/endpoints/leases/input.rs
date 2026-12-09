//! Deserialized request bodies for claim, attempt, decision, and dispatch endpoints.

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct ClaimBody {
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) scope: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) scopes: Option<Vec<String>>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) files: Option<Vec<String>>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) repo: Option<String>,
    pub(in crate::gateway::leases) tool: String,
    pub(in crate::gateway::leases) session: String,
    pub(in crate::gateway::leases) purpose: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) lease_minutes: Option<u64>,
    /// Accepted for clients that declare it, and always replaced by the
    /// authenticated machine.
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) host: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
    #[serde(default = "crate::runtime::default_false")]
    pub(in crate::gateway::leases) force_whole: bool,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) reason: Option<String>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    pub(in crate::gateway::leases) pinned: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) wait_secs: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) holder_pid: Option<u32>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) rex_block_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct LivenessReportBody {
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) host: Option<String>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    pub(in crate::gateway::leases) live_pids: Vec<u32>,
    #[serde(default = "crate::runtime::default_empty_vec")]
    pub(in crate::gateway::leases) live_rex_blocks: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) grace_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) now_ms: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct TouchedBody {
    pub(in crate::gateway::leases) fence: u64,
    pub(in crate::gateway::leases) files: Vec<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) pinned: Option<Vec<String>>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct ReleaseSessionBody {
    pub(in crate::gateway::leases) session: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) tool: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) note: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct RenewBody {
    pub(in crate::gateway::leases) fence: u64,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) lease_minutes: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct ReleaseBody {
    pub(in crate::gateway::leases) fence: u64,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) note: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct WidenBody {
    pub(in crate::gateway::leases) fence: u64,
    pub(in crate::gateway::leases) scope: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) lease_minutes: Option<u64>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct NarrowBody {
    pub(in crate::gateway::leases) fence: u64,
    pub(in crate::gateway::leases) scope: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct HandoffBody {
    pub(in crate::gateway::leases) fence: u64,
    pub(in crate::gateway::leases) commit: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) fence_attestation:
        Option<kiln_fleet_core::admission::FenceAttestation>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct CancelBody {
    pub(in crate::gateway::leases) reason: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct AnswerBody {
    pub(in crate::gateway::leases) text: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct AttemptPromptBody {
    pub(in crate::gateway::leases) text: String,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct AttemptInterruptBody {
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) reason: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

impl AttemptInterruptBody {
    pub(in crate::gateway::leases) const fn empty() -> Self {
        Self {
            reason: None,
            request_id: None,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gateway::leases) struct DispatchControlBody {
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) reason: Option<String>,
    #[serde(default = "crate::runtime::default_none")]
    pub(in crate::gateway::leases) request_id: Option<String>,
}

impl DispatchControlBody {
    pub(in crate::gateway::leases) const fn empty() -> Self {
        Self {
            reason: None,
            request_id: None,
        }
    }
}
