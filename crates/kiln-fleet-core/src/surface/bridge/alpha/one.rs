/// Operating modes advertised by Kiln's ACP Agent.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum AcpMode {
    /// Full Kiln Factory control plane across all 117 Fleet RPCs.
    #[default]
    #[serde(rename = "fleet-ops")]
    FleetOps,
    /// Cairn lifecycle and Slurm DAG agent orchestration focus.
    #[serde(rename = "cairn-dag")]
    CairnDag,
    /// Multi-agent swarm creation, board coordination, and verdict review.
    #[serde(rename = "swarm")]
    Swarm,
    /// Strictly read-only observation; every write/operator RPC is refused.
    #[serde(rename = "read-only")]
    ReadOnly,
}

impl AcpMode {
    /// All supported Kiln ACP modes in deterministic display order.
    pub const ALL: [Self; 4] = [Self::FleetOps, Self::CairnDag, Self::Swarm, Self::ReadOnly];

    /// Canonical wire identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FleetOps => "fleet-ops",
            Self::CairnDag => "cairn-dag",
            Self::Swarm => "swarm",
            Self::ReadOnly => "read-only",
        }
    }

    /// Human-readable title for ACP mode selectors.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::FleetOps => "Fleet Ops",
            Self::CairnDag => "Cairn DAG",
            Self::Swarm => "Swarm",
            Self::ReadOnly => "Read-Only",
        }
    }

    /// Short description advertised in `session/new` / `session/load`.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::FleetOps => {
                "Full 117-RPC Kiln Factory steering (claims, work, merge train, machines, placement, Slurm, Cairn)."
            }
            Self::CairnDag => {
                "Cairn change lifecycle inspection, auto-sync, validation, and Slurm DAG coding-agent waves."
            }
            Self::Swarm => {
                "Kiln-governed multi-agent swarm creation, spawning, board messages, verdicts, and failover."
            }
            Self::ReadOnly => {
                "Observation-only mode; all peer and operator write RPCs are refused fail-closed."
            }
        }
    }

    /// Parse a wire mode identifier.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "fleet-ops" => Some(Self::FleetOps),
            "cairn-dag" => Some(Self::CairnDag),
            "swarm" => Some(Self::Swarm),
            "read-only" => Some(Self::ReadOnly),
            _ => None,
        }
    }
}

/// ACP `session/prompt` stop reason.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpStopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

/// ACP tool call classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpToolKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    Other,
}

/// Derive the ACP [`AcpToolKind`] for any registered [`crate::rpc_registry::FleetRpcSpec`].
#[must_use]
pub fn tool_kind_for_rpc(spec: &crate::rpc_registry::FleetRpcSpec) -> AcpToolKind {
    if spec.method == crate::rpc_registry::HttpMethod::Get {
        return AcpToolKind::Read;
    }
    if spec.path.contains("/cancel")
        || spec.path.contains("/revoke")
        || spec.path.contains("/remove")
        || spec.path.contains("/dequeue")
        || spec.path.contains("/flush")
        || spec.path.contains("/archive")
        || spec.path.contains("/force-clear")
    {
        return AcpToolKind::Delete;
    }
    if spec.path.contains("/move") || spec.path.contains("/split") || spec.path.contains("/reorder")
    {
        return AcpToolKind::Move;
    }
    if spec.path.contains("/slurm/")
        || spec.path.contains("/windows/")
        || spec.path.contains("/prompt")
        || spec.path.contains("/interrupt")
        || spec.path.contains("/remediate/apply")
        || spec.path.contains("/scale/apply")
    {
        return AcpToolKind::Execute;
    }
    if spec.path.contains("/plan") || spec.path.contains("/validate") {
        return AcpToolKind::Think;
    }
    AcpToolKind::Edit
}

/// ACP tool call status.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

/// ACP plan entry priority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPlanPriority {
    High,
    Medium,
    Low,
}

/// ACP plan entry status.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPlanStatus {
    Pending,
    InProgress,
    Completed,
}

/// One ACP execution plan entry.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AcpPlanEntry {
    pub content: alloc::string::String,
    pub priority: AcpPlanPriority,
    pub status: AcpPlanStatus,
}
