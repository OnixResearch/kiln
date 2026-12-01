//! Pure Agent Client Protocol (ACP v1) kernel for Kiln Factory.
//!
//! Models both sides of ACP (JSON-RPC 2.0, `protocolVersion: 1`) without I/O,
//! clocks, or processes:
//! - [`AcpServerMachine`]: Kiln acting as an ACP Agent exposing 100% of
//!   [`crate::rpc_registry::FLEET_RPC_REGISTRY`] (`117/117` RPCs), modes,
//!   config options, permission gating, and session history replay.
//! - [`AcpClientMachine`]: Kiln acting as an ACP Client driving external
//!   ACP-speaking coding agents (`omp`, `claude`, `codex`, `agy`) with
//!   strict workspace-root path confinement for `fs/*` callbacks.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::rpc_registry::{
    AccessTier, FLEET_RPC_REGISTRY, FleetRpcSpec, HttpMethod, lookup_mcp_tool,
};

/// Current supported Agent Client Protocol major version.
pub const ACP_PROTOCOL_VERSION: u32 = 1;
/// Maximum byte size of a single newline-delimited JSON-RPC 2.0 ACP frame.
pub const MAX_ACP_LINE_BYTES: usize = 1_024 * 1_024;
/// Maximum concurrent ACP sessions retained by one server instance.
pub const MAX_ACP_SESSIONS: usize = 64;
/// Maximum `session/update` notifications retained per session for `session/load` replay.
pub const MAX_ACP_HISTORY_UPDATES: usize = 256;
/// Maximum content blocks accepted in a single `session/prompt` request.
pub const MAX_ACP_PROMPT_BLOCKS: usize = 64;
/// Maximum combined UTF-8 byte length of text prompt blocks in a single turn.
pub const MAX_ACP_PROMPT_TEXT_BYTES: usize = 128 * 1_024;
/// Maximum byte length of an ACP session identifier.
pub const MAX_ACP_SESSION_ID_BYTES: usize = 64;
/// Maximum byte length of a filesystem path in ACP `cwd` or `fs/*` callbacks.
pub const MAX_ACP_PATH_BYTES: usize = 4_096;
/// Maximum byte length of a config option value.
pub const MAX_ACP_CONFIG_VALUE_BYTES: usize = 128;

/// Standard JSON-RPC 2.0 & ACP error codes.
pub const ACP_ERR_PARSE: i64 = -32_700;
pub const ACP_ERR_INVALID_REQUEST: i64 = -32_600;
pub const ACP_ERR_METHOD_NOT_FOUND: i64 = -32_601;
pub const ACP_ERR_INVALID_PARAMS: i64 = -32_602;
pub const ACP_ERR_INTERNAL: i64 = -32_603;
pub const ACP_ERR_AUTH_REQUIRED: i64 = -32_000;
pub const ACP_ERR_RESOURCE_NOT_FOUND: i64 = -32_002;

/// Operating modes advertised by Kiln's ACP Agent.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpStopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

/// ACP tool call classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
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

/// Derive the ACP [`AcpToolKind`] for any registered [`FleetRpcSpec`].
#[must_use]
pub fn tool_kind_for_rpc(spec: &FleetRpcSpec) -> AcpToolKind {
    if spec.method == HttpMethod::Get {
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpToolCallStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
}

/// ACP plan entry priority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPlanPriority {
    High,
    Medium,
    Low,
}

/// ACP plan entry status.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPlanStatus {
    Pending,
    InProgress,
    Completed,
}

/// One ACP execution plan entry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AcpPlanEntry {
    pub content: String,
    pub priority: AcpPlanPriority,
    pub status: AcpPlanStatus,
}

/// ACP permission option kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

/// One option presented in `session/request_permission`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: AcpPermissionOptionKind,
}

/// Standard 4-choice permission option set.
#[must_use]
pub fn default_permission_options() -> Vec<AcpPermissionOption> {
    vec![
        AcpPermissionOption {
            option_id: "allow_once".to_string(),
            name: "Allow once".to_string(),
            kind: AcpPermissionOptionKind::AllowOnce,
        },
        AcpPermissionOption {
            option_id: "allow_always".to_string(),
            name: "Allow always for this session".to_string(),
            kind: AcpPermissionOptionKind::AllowAlways,
        },
        AcpPermissionOption {
            option_id: "reject_once".to_string(),
            name: "Reject once".to_string(),
            kind: AcpPermissionOptionKind::RejectOnce,
        },
        AcpPermissionOption {
            option_id: "reject_always".to_string(),
            name: "Reject always for this session".to_string(),
            kind: AcpPermissionOptionKind::RejectAlways,
        },
    ]
}

/// Client capabilities advertised in ACP `initialize`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpFsCapabilities {
    #[serde(default)]
    pub read_text_file: bool,
    #[serde(default)]
    pub write_text_file: bool,
}

/// Top-level ACP client capabilities.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpClientCapabilities {
    #[serde(default)]
    pub fs: AcpFsCapabilities,
    #[serde(default)]
    pub terminal: bool,
}

/// ACP prompt content block (MCP-compatible).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        uri: Option<String>,
    },
    Audio {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
    ResourceLink {
        uri: String,
        name: String,
        #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    Resource {
        resource: Value,
    },
}

impl AcpContentBlock {
    /// Construct a plain text content block.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }
}

/// One advertised ACP slash command.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AcpAvailableCommand {
    pub name: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<Value>,
}

/// Canonical Kiln ACP slash commands advertised via `available_commands_update`.
#[must_use]
pub fn available_commands() -> Vec<AcpAvailableCommand> {
    let cmd = |name: &str, description: &str, hint: Option<&str>| AcpAvailableCommand {
        name: name.to_string(),
        description: description.to_string(),
        input: hint.map(|h| json!({ "hint": h })),
    };
    vec![
        cmd(
            "call",
            "Invoke any of Kiln's 117 registered Fleet RPC tools directly by MCP tool name.",
            Some("<kiln_tool_name> [json_arguments]"),
        ),
        cmd(
            "tools",
            "List registered Kiln RPC tools (all 117), optionally filtered by substring.",
            Some("[filter]"),
        ),
        cmd(
            "status",
            "Fetch full Kiln Fleet snapshot (machines, claims, work, attempts, swarms).",
            None,
        ),
        cmd("claims", "List open Kiln Fleet claims.", None),
        cmd("work", "List queued and blocked Kiln work items.", None),
        cmd(
            "cairn",
            "List Cairn changes for the configured or specified repository.",
            Some("[owner/repo]"),
        ),
        cmd(
            "sync-cairns",
            "Scan and auto-import Cairns across all enrolled projects.",
            Some("[owner/repo]"),
        ),
        cmd(
            "slurm",
            "Inspect live Slurm cluster status, partitions, and active jobs.",
            None,
        ),
        cmd(
            "dag",
            "Dry-run or launch a Slurm coding-agent wave across a Cairn DAG.",
            Some("<owner/repo> [--live] [--agent omp|claude|codex|agy] [--root <change_id>]"),
        ),
        cmd("merge-train", "Inspect Merge Train queue status.", None),
        cmd(
            "machines",
            "List fleet machines and drift/cordon status.",
            None,
        ),
        cmd("swarms", "List active Kiln-governed swarm runs.", None),
        cmd("projects", "List enrolled Kiln projects.", None),
        cmd(
            "mode",
            "Switch session operating mode (fleet-ops | cairn-dag | swarm | read-only).",
            Some("<fleet-ops|cairn-dag|swarm|read-only>"),
        ),
        cmd("help", "Show Kiln ACP commands and usage examples.", None),
    ]
}

/// Per-session mutable configuration options.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AcpSessionConfig {
    pub repository: String,
    pub agent_kind: String,
    pub partition: String,
    pub dry_run: bool,
}

impl Default for AcpSessionConfig {
    fn default() -> Self {
        Self {
            repository: "onixresearch/kiln".to_string(),
            agent_kind: "omp".to_string(),
            partition: "batch".to_string(),
            dry_run: true,
        }
    }
}

impl AcpSessionConfig {
    /// Apply one `session/set_config_option` mutation, rejecting invalid keys/values.
    ///
    /// # Errors
    /// Returns a diagnostic message when `config_id` or `value` is invalid.
    pub fn apply(&mut self, config_id: &str, value: &str) -> Result<(), String> {
        if value.is_empty()
            || value.len() > MAX_ACP_CONFIG_VALUE_BYTES
            || value.chars().any(char::is_control)
        {
            return Err("config option value must be non-empty graphic text".to_string());
        }
        match config_id {
            "repository" => {
                if !value.contains('/') || value.chars().any(char::is_whitespace) {
                    return Err("repository must be `<owner>/<repo>`".to_string());
                }
                self.repository = value.to_string();
                Ok(())
            }
            "agent_kind" => match value {
                "omp" | "claude" | "codex" | "agy" => {
                    self.agent_kind = value.to_string();
                    Ok(())
                }
                _ => Err("agent_kind must be one of: omp, claude, codex, agy".to_string()),
            },
            "partition" => {
                if !value
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err("partition must be an ASCII Slurm partition name".to_string());
                }
                self.partition = value.to_string();
                Ok(())
            }
            "dry_run" => match value {
                "true" => {
                    self.dry_run = true;
                    Ok(())
                }
                "false" => {
                    self.dry_run = false;
                    Ok(())
                }
                _ => Err("dry_run must be `true` or `false`".to_string()),
            },
            _ => Err(format!("unknown config option `{config_id}`")),
        }
    }

    /// Render ACP `SessionConfigOption[]` payload.
    #[must_use]
    pub fn to_acp_options(&self) -> Value {
        json!([
            {
                "id": "agent_kind",
                "name": "Coding Agent",
                "description": "Default coding agent for Slurm Cairn DAG waves.",
                "category": "model",
                "type": "select",
                "currentValue": self.agent_kind,
                "options": [
                    { "value": "omp", "name": "OMP" },
                    { "value": "claude", "name": "Claude Code" },
                    { "value": "codex", "name": "Codex" },
                    { "value": "agy", "name": "Antigravity (agy)" },
                ],
            },
            {
                "id": "partition",
                "name": "Slurm Partition",
                "description": "Default Slurm partition for agent waves.",
                "category": "thought_level",
                "type": "select",
                "currentValue": self.partition,
                "options": [
                    { "value": "batch", "name": "batch (all 3 nodes)" },
                    { "value": "compute", "name": "compute (aspen1 + aspen3)" },
                ],
            },
            {
                "id": "dry_run",
                "name": "Dry-Run DAGs",
                "description": "Preview Slurm Cairn DAG waves before submitting live sbatch jobs.",
                "category": "mode",
                "type": "select",
                "currentValue": if self.dry_run { "true" } else { "false" },
                "options": [
                    { "value": "true", "name": "Dry-run preview" },
                    { "value": "false", "name": "Live sbatch submission" },
                ],
            },
        ])
    }
}

/// Real-time ACP `session/update` notification payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum AcpSessionUpdate {
    AgentMessageChunk {
        content: AcpContentBlock,
    },
    AgentThoughtChunk {
        content: AcpContentBlock,
    },
    UserMessageChunk {
        content: AcpContentBlock,
    },
    Plan {
        entries: Vec<AcpPlanEntry>,
    },
    ToolCall {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        title: String,
        kind: AcpToolKind,
        status: AcpToolCallStatus,
        #[serde(rename = "rawInput", skip_serializing_if = "Option::is_none")]
        raw_input: Option<Value>,
    },
    ToolCallUpdate {
        #[serde(rename = "toolCallId")]
        tool_call_id: String,
        status: AcpToolCallStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<Vec<Value>>,
        #[serde(rename = "rawOutput", skip_serializing_if = "Option::is_none")]
        raw_output: Option<Value>,
    },
    AvailableCommandsUpdate {
        #[serde(rename = "availableCommands")]
        available_commands: Vec<AcpAvailableCommand>,
    },
    CurrentModeUpdate {
        #[serde(rename = "currentModeId")]
        current_mode_id: AcpMode,
    },
    ConfigOptionUpdate {
        #[serde(rename = "configOptions")]
        config_options: Value,
    },
}

/// Authorization outcome for an ACP tool invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcpPermissionDecision {
    Allow,
    RequestPermission {
        tool_name: String,
        title: String,
        kind: AcpToolKind,
        access: AccessTier,
    },
    Refuse {
        reason: String,
    },
}

/// One active ACP session managed by [`AcpServerMachine`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcpSession {
    pub id: String,
    pub cwd: String,
    pub mode: AcpMode,
    pub config: AcpSessionConfig,
    pub mcp_servers: Vec<Value>,
    pub cancelled: bool,
    pub always_allowed_tools: BTreeSet<String>,
    pub always_rejected_tools: BTreeSet<String>,
    pub history: Vec<AcpSessionUpdate>,
    pub next_tool_seq: u64,
}

impl AcpSession {
    /// Allocate the next deterministic `toolCallId` for this session.
    pub fn next_tool_call_id(&mut self) -> String {
        self.next_tool_seq = self.next_tool_seq.saturating_add(1);
        format!("{}-tc-{}", self.id, self.next_tool_seq)
    }

    /// Record a `session/update` into the bounded replay history.
    pub fn push_history(&mut self, update: AcpSessionUpdate) {
        if self.history.len() >= MAX_ACP_HISTORY_UPDATES {
            self.history.remove(0);
        }
        self.history.push(update);
    }

    /// Build the ACP `modes` object for `session/new` / `session/load`.
    #[must_use]
    pub fn modes_payload(&self) -> Value {
        let available: Vec<Value> = AcpMode::ALL
            .iter()
            .map(|mode| {
                json!({
                    "id": mode.as_str(),
                    "name": mode.name(),
                    "description": mode.description(),
                })
            })
            .collect();
        json!({
            "currentModeId": self.mode.as_str(),
            "availableModes": available,
        })
    }

    /// Evaluate whether `spec` may execute in this session.
    #[must_use]
    pub fn authorize_rpc(
        &self,
        spec: &FleetRpcSpec,
        tool_name: &str,
        require_write_permission: bool,
    ) -> AcpPermissionDecision {
        if spec.access == AccessTier::PublicRead {
            return AcpPermissionDecision::Allow;
        }
        if self.mode == AcpMode::ReadOnly {
            return AcpPermissionDecision::Refuse {
                reason: format!(
                    "session is in `read-only` mode; write RPC `{tool_name}` ({} {}) is refused. Switch modes with `/mode fleet-ops`.",
                    spec.method.as_str(),
                    spec.path
                ),
            };
        }
        if self.always_rejected_tools.contains(tool_name) {
            return AcpPermissionDecision::Refuse {
                reason: format!("tool `{tool_name}` was permanently rejected for this ACP session"),
            };
        }
        if self.always_allowed_tools.contains(tool_name) || !require_write_permission {
            return AcpPermissionDecision::Allow;
        }
        AcpPermissionDecision::RequestPermission {
            tool_name: tool_name.to_string(),
            title: format!("{} {} ({tool_name})", spec.method.as_str(), spec.path),
            kind: tool_kind_for_rpc(spec),
            access: spec.access,
        }
    }

    /// Record a user/client permission outcome for `tool_name`.
    pub fn record_permission_choice(&mut self, tool_name: &str, kind: AcpPermissionOptionKind) {
        match kind {
            AcpPermissionOptionKind::AllowAlways => {
                self.always_rejected_tools.remove(tool_name);
                self.always_allowed_tools.insert(tool_name.to_string());
            }
            AcpPermissionOptionKind::RejectAlways => {
                self.always_allowed_tools.remove(tool_name);
                self.always_rejected_tools.insert(tool_name.to_string());
            }
            AcpPermissionOptionKind::AllowOnce | AcpPermissionOptionKind::RejectOnce => {}
        }
    }
}

/// Pure server-side ACP v1 state machine.
#[derive(Clone, Debug)]
pub struct AcpServerMachine {
    pub initialized: bool,
    pub authenticated: bool,
    pub negotiated_version: Option<u32>,
    pub client_capabilities: AcpClientCapabilities,
    pub client_name: Option<String>,
    pub default_mode: AcpMode,
    pub require_write_permission: bool,
    pub sessions: BTreeMap<String, AcpSession>,
    session_seq: u64,
}

impl Default for AcpServerMachine {
    fn default() -> Self {
        Self::new(AcpMode::FleetOps, false)
    }
}

impl AcpServerMachine {
    /// Construct a fresh uninitialized ACP server state machine.
    #[must_use]
    pub const fn new(default_mode: AcpMode, require_write_permission: bool) -> Self {
        Self {
            initialized: false,
            authenticated: true,
            negotiated_version: None,
            client_capabilities: AcpClientCapabilities {
                fs: AcpFsCapabilities {
                    read_text_file: false,
                    write_text_file: false,
                },
                terminal: false,
            },
            client_name: None,
            default_mode,
            require_write_permission,
            sessions: BTreeMap::new(),
            session_seq: 0,
        }
    }

    /// Negotiate ACP `initialize` handshake and return the spec-compliant result payload.
    ///
    /// # Errors
    /// Returns `(code, message)` when `protocolVersion` is missing or invalid (`0`).
    pub fn initialize(&mut self, params: &Value, version: &str) -> Result<Value, (i64, String)> {
        let requested_version = params
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                (
                    ACP_ERR_INVALID_PARAMS,
                    "initialize requires integer protocolVersion".to_string(),
                )
            })?;
        let requested_u32 = u32::try_from(requested_version).unwrap_or(u32::MAX);
        if requested_u32 == 0 {
            return Err((
                ACP_ERR_INVALID_PARAMS,
                "protocolVersion must be >= 1".to_string(),
            ));
        }
        let negotiated = requested_u32.min(ACP_PROTOCOL_VERSION);
        if let Some(caps) = params.get("clientCapabilities")
            && let Ok(parsed) = serde_json::from_value::<AcpClientCapabilities>(caps.clone())
        {
            self.client_capabilities = parsed;
        }
        self.client_name = params
            .pointer("/clientInfo/name")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        self.negotiated_version = Some(negotiated);
        self.initialized = true;

        Ok(json!({
            "protocolVersion": negotiated,
            "agentCapabilities": {
                "loadSession": true,
                "promptCapabilities": {
                    "image": true,
                    "audio": false,
                    "embeddedContext": true,
                },
                "mcpCapabilities": {
                    "http": false,
                    "stdio": true,
                },
                "sessionCapabilities": {
                    "list": {},
                },
            },
            "agentInfo": {
                "name": "kiln-fleet",
                "title": "Kiln Factory Control Plane (ACP v1)",
                "version": version,
            },
            "authMethods": [
                {
                    "id": "kiln-bearer-token",
                    "name": "Kiln Fleet Bearer Token",
                    "description": "Authenticate via KILN_FLEET_TOKEN or local trusted host credentials.",
                }
            ],
        }))
    }

    /// Handle ACP `authenticate`.
    ///
    /// # Errors
    /// Rejects calls before `initialize` or with unknown `methodId`.
    pub fn authenticate(&mut self, params: &Value) -> Result<Value, (i64, String)> {
        self.require_initialized()?;
        let method_id = params
            .get("methodId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    ACP_ERR_INVALID_PARAMS,
                    "authenticate requires string methodId".to_string(),
                )
            })?;
        if method_id != "kiln-bearer-token" {
            return Err((
                ACP_ERR_INVALID_PARAMS,
                format!("unsupported auth methodId `{method_id}`"),
            ));
        }
        self.authenticated = true;
        Ok(json!({}))
    }

    /// Create a new ACP session (`session/new`).
    ///
    /// # Errors
    /// Rejects calls before `initialize`, invalid `cwd`, or exceeding [`MAX_ACP_SESSIONS`].
    pub fn new_session(&mut self, params: &Value) -> Result<(String, Value), (i64, String)> {
        self.require_initialized()?;
        if self.sessions.len() >= MAX_ACP_SESSIONS {
            return Err((
                ACP_ERR_INTERNAL,
                format!("session limit ({MAX_ACP_SESSIONS}) reached"),
            ));
        }
        let cwd = params.get("cwd").and_then(Value::as_str).ok_or_else(|| {
            (
                ACP_ERR_INVALID_PARAMS,
                "session/new requires string cwd".to_string(),
            )
        })?;
        validate_abs_path(cwd, "cwd").map_err(|msg| (ACP_ERR_INVALID_PARAMS, msg))?;

        let mcp_servers = match params.get("mcpServers") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(items)) => items.clone(),
            Some(_) => {
                return Err((
                    ACP_ERR_INVALID_PARAMS,
                    "session/new mcpServers must be an array".to_string(),
                ));
            }
        };

        self.session_seq = self.session_seq.saturating_add(1);
        let session_id = deterministic_session_id(cwd, self.session_seq);
        let session = AcpSession {
            id: session_id.clone(),
            cwd: cwd.to_string(),
            mode: self.default_mode,
            config: AcpSessionConfig::default(),
            mcp_servers,
            cancelled: false,
            always_allowed_tools: BTreeSet::new(),
            always_rejected_tools: BTreeSet::new(),
            history: Vec::new(),
            next_tool_seq: 0,
        };
        let payload = json!({
            "sessionId": session.id,
            "modes": session.modes_payload(),
            "configOptions": session.config.to_acp_options(),
        });
        self.sessions.insert(session_id.clone(), session);
        Ok((session_id, payload))
    }

    /// Reattach to an existing ACP session (`session/load`), returning replay history + result.
    ///
    /// # Errors
    /// Fails with `ACP_ERR_RESOURCE_NOT_FOUND` if `sessionId` does not exist.
    pub fn load_session(
        &self,
        params: &Value,
    ) -> Result<(String, Vec<AcpSessionUpdate>, Value), (i64, String)> {
        self.require_initialized()?;
        let session_id = extract_session_id(params, "session/load")?;
        if let Some(cwd) = params.get("cwd").and_then(Value::as_str) {
            validate_abs_path(cwd, "cwd").map_err(|msg| (ACP_ERR_INVALID_PARAMS, msg))?;
        }
        let session = self.sessions.get(session_id).ok_or_else(|| {
            (
                ACP_ERR_RESOURCE_NOT_FOUND,
                format!("unknown sessionId `{session_id}`"),
            )
        })?;
        let payload = json!({
            "modes": session.modes_payload(),
            "configOptions": session.config.to_acp_options(),
        });
        Ok((session.id.clone(), session.history.clone(), payload))
    }

    /// List active ACP sessions (`session/list`).
    ///
    /// # Errors
    /// Rejects calls before `initialize`.
    pub fn list_sessions(&self, params: &Value) -> Result<Value, (i64, String)> {
        self.require_initialized()?;
        let cwd_filter = params.get("cwd").and_then(Value::as_str);
        let sessions: Vec<Value> = self
            .sessions
            .values()
            .filter(|s| cwd_filter.is_none_or(|wanted| s.cwd == wanted))
            .map(|s| {
                json!({
                    "sessionId": s.id,
                    "cwd": s.cwd,
                    "title": format!("Kiln ACP ({}, {})", s.mode.as_str(), s.config.repository),
                })
            })
            .collect();
        Ok(json!({ "sessions": sessions }))
    }

    /// Switch an active session's mode (`session/set_mode`).
    ///
    /// # Errors
    /// Rejects unknown sessions or unknown `modeId`.
    pub fn set_mode(&mut self, params: &Value) -> Result<(String, AcpMode), (i64, String)> {
        self.require_initialized()?;
        let session_id = extract_session_id(params, "session/set_mode")?.to_string();
        let mode_raw = params
            .get("modeId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    ACP_ERR_INVALID_PARAMS,
                    "session/set_mode requires string modeId".to_string(),
                )
            })?;
        let mode = AcpMode::parse(mode_raw).ok_or_else(|| {
            (
                ACP_ERR_INVALID_PARAMS,
                format!("unknown modeId `{mode_raw}` (expected fleet-ops, cairn-dag, swarm, or read-only)"),
            )
        })?;
        let session = self.sessions.get_mut(&session_id).ok_or_else(|| {
            (
                ACP_ERR_RESOURCE_NOT_FOUND,
                format!("unknown sessionId `{session_id}`"),
            )
        })?;
        session.mode = mode;
        session.push_history(AcpSessionUpdate::CurrentModeUpdate {
            current_mode_id: mode,
        });
        Ok((session_id, mode))
    }

    /// Update one session configuration option (`session/set_config_option`).
    ///
    /// # Errors
    /// Rejects unknown sessions, unknown config keys, or invalid values.
    pub fn set_config_option(&mut self, params: &Value) -> Result<(String, Value), (i64, String)> {
        self.require_initialized()?;
        let session_id = extract_session_id(params, "session/set_config_option")?.to_string();
        let config_id = params
            .get("configId")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                (
                    ACP_ERR_INVALID_PARAMS,
                    "session/set_config_option requires string configId".to_string(),
                )
            })?;
        let value = params.get("value").and_then(Value::as_str).ok_or_else(|| {
            (
                ACP_ERR_INVALID_PARAMS,
                "session/set_config_option requires string value".to_string(),
            )
        })?;
        let session = self.sessions.get_mut(&session_id).ok_or_else(|| {
            (
                ACP_ERR_RESOURCE_NOT_FOUND,
                format!("unknown sessionId `{session_id}`"),
            )
        })?;
        session
            .config
            .apply(config_id, value)
            .map_err(|msg| (ACP_ERR_INVALID_PARAMS, msg))?;
        let options = session.config.to_acp_options();
        session.push_history(AcpSessionUpdate::ConfigOptionUpdate {
            config_options: options.clone(),
        });
        Ok((session_id, json!({ "configOptions": options })))
    }

    /// Mark a session as cancelled (`session/cancel` notification).
    pub fn cancel_session(&mut self, params: &Value) -> bool {
        let Some(session_id) = params.get("sessionId").and_then(Value::as_str) else {
            return false;
        };
        if let Some(session) = self.sessions.get_mut(session_id) {
            session.cancelled = true;
            true
        } else {
            false
        }
    }

    /// Validate a `session/prompt` request and parse it into a deterministic [`AcpPromptAction`].
    ///
    /// # Errors
    /// Rejects pre-init calls, unknown sessions, empty/oversized prompts, or malformed blocks.
    pub fn prepare_prompt(
        &mut self,
        params: &Value,
    ) -> Result<(String, String, AcpPromptAction), (i64, String)> {
        self.require_initialized()?;
        let session_id = extract_session_id(params, "session/prompt")?.to_string();
        let raw_blocks = params
            .get("prompt")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                (
                    ACP_ERR_INVALID_PARAMS,
                    "session/prompt requires an array prompt".to_string(),
                )
            })?;
        if raw_blocks.is_empty() || raw_blocks.len() > MAX_ACP_PROMPT_BLOCKS {
            return Err((
                ACP_ERR_INVALID_PARAMS,
                format!("prompt must contain 1..={MAX_ACP_PROMPT_BLOCKS} content blocks"),
            ));
        }

        let mut text_parts = Vec::new();
        let mut total_bytes: usize = 0;
        for raw in raw_blocks {
            let block: AcpContentBlock = serde_json::from_value(raw.clone()).map_err(|err| {
                (
                    ACP_ERR_INVALID_PARAMS,
                    format!("invalid prompt content block: {err}"),
                )
            })?;
            match block {
                AcpContentBlock::Text { text } => {
                    total_bytes = total_bytes.saturating_add(text.len());
                    if total_bytes > MAX_ACP_PROMPT_TEXT_BYTES {
                        return Err((
                            ACP_ERR_INVALID_PARAMS,
                            format!("prompt text exceeds {MAX_ACP_PROMPT_TEXT_BYTES} byte limit"),
                        ));
                    }
                    text_parts.push(text);
                }
                AcpContentBlock::ResourceLink { uri, .. } => {
                    text_parts.push(format!("[resource:{uri}]"));
                }
                AcpContentBlock::Resource { resource } => {
                    if let Some(text) = resource.get("text").and_then(Value::as_str) {
                        total_bytes = total_bytes.saturating_add(text.len());
                        if total_bytes > MAX_ACP_PROMPT_TEXT_BYTES {
                            return Err((
                                ACP_ERR_INVALID_PARAMS,
                                format!(
                                    "prompt text exceeds {MAX_ACP_PROMPT_TEXT_BYTES} byte limit"
                                ),
                            ));
                        }
                        text_parts.push(text.to_string());
                    }
                }
                AcpContentBlock::Image { .. } | AcpContentBlock::Audio { .. } => {}
            }
        }

        let combined = text_parts.join("\n").trim().to_string();
        let session = self.sessions.get_mut(&session_id).ok_or_else(|| {
            (
                ACP_ERR_RESOURCE_NOT_FOUND,
                format!("unknown sessionId `{session_id}`"),
            )
        })?;
        session.cancelled = false;
        let action = parse_acp_prompt(&combined, &session.config);
        Ok((session_id, combined, action))
    }

    fn require_initialized(&self) -> Result<(), (i64, String)> {
        if !self.initialized {
            return Err((
                ACP_ERR_INVALID_REQUEST,
                "ACP session must be initialized before calling session methods".to_string(),
            ));
        }
        Ok(())
    }
}

/// Parsed intent produced by [`parse_acp_prompt`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcpPromptAction {
    Help,
    ListTools {
        filter: Option<String>,
    },
    SetMode(AcpMode),
    InvokeRpc {
        tool_name: String,
        arguments: Value,
        title: String,
    },
    Unrecognized {
        input: String,
    },
}

/// Parse an ACP prompt string into a deterministic [`AcpPromptAction`].
#[must_use]
pub fn parse_acp_prompt(input: &str, config: &AcpSessionConfig) -> AcpPromptAction {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "/help" || trimmed.eq_ignore_ascii_case("help") {
        return AcpPromptAction::Help;
    }

    // Direct JSON invocation: {"tool": "kiln_...", "arguments": {...}}
    if trimmed.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed)
        && let Some(tool) = map
            .get("tool")
            .or_else(|| map.get("name"))
            .and_then(Value::as_str)
        && let Some(spec) = lookup_mcp_tool(tool)
    {
        let args = map.get("arguments").cloned().unwrap_or_else(|| json!({}));
        return AcpPromptAction::InvokeRpc {
            tool_name: tool.to_string(),
            arguments: args,
            title: format!("{} {}", spec.method.as_str(), spec.path),
        };
    }

    if let Some(rest) = trimmed.strip_prefix('/') {
        let mut parts = rest.splitn(2, char::is_whitespace);
        let cmd = parts.next().unwrap_or("").trim();
        let tail = parts.next().unwrap_or("").trim();
        return parse_slash_command(cmd, tail, config);
    }

    // Natural-language routing for common Kiln Factory queries.
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("sync") && lower.contains("cairn") {
        return invoke_spec("kiln_projects_sync_cairns", json!({}));
    }
    if lower.contains("slurm") && (lower.contains("dag") || lower.contains("cairn")) {
        return invoke_spec(
            "kiln_slurm_cairn_dag_launch",
            json!({
                "repository": config.repository,
                "agent_kind": config.agent_kind,
                "partition": config.partition,
                "dry_run": config.dry_run,
            }),
        );
    }
    if lower.contains("merge train") || lower.contains("merge queue") {
        return invoke_spec("kiln_merge_train_status", json!({}));
    }
    if lower.contains("slurm") {
        return invoke_spec("kiln_slurm_status", json!({}));
    }
    if lower.contains("claim") {
        return invoke_spec("kiln_claims", json!({}));
    }
    if lower.contains("cairn") {
        return invoke_spec(
            "kiln_cairn_changes",
            json!({ "repository": config.repository }),
        );
    }
    if lower.contains("swarm") {
        return invoke_spec("kiln_swarms", json!({}));
    }
    if lower.contains("machine") || lower.contains("host") || lower.contains("drift") {
        return invoke_spec("kiln_drift", json!({}));
    }
    if lower.contains("project") {
        return invoke_spec("kiln_projects", json!({}));
    }
    if lower.contains("work") || lower.contains("queue") {
        return invoke_spec("kiln_work", json!({}));
    }
    if lower.contains("status") || lower.contains("snapshot") || lower.contains("health") {
        return invoke_spec("kiln_snapshot", json!({}));
    }

    AcpPromptAction::Unrecognized {
        input: trimmed.to_string(),
    }
}

fn parse_slash_command(cmd: &str, tail: &str, config: &AcpSessionConfig) -> AcpPromptAction {
    match cmd {
        "help" => AcpPromptAction::Help,
        "tools" => AcpPromptAction::ListTools {
            filter: if tail.is_empty() {
                None
            } else {
                Some(tail.to_string())
            },
        },
        "mode" => match AcpMode::parse(tail) {
            Some(mode) => AcpPromptAction::SetMode(mode),
            None => AcpPromptAction::Unrecognized {
                input: format!("/mode {tail}"),
            },
        },
        "call" | "rpc" => {
            let mut parts = tail.splitn(2, char::is_whitespace);
            let tool = parts.next().unwrap_or("").trim();
            let raw_args = parts.next().unwrap_or("").trim();
            if let Some(spec) = lookup_mcp_tool(tool) {
                let arguments = if raw_args.is_empty() {
                    json!({})
                } else if let Ok(parsed) = serde_json::from_str::<Value>(raw_args) {
                    parsed
                } else {
                    return AcpPromptAction::Unrecognized {
                        input: format!("invalid JSON arguments for `{tool}`: {raw_args}"),
                    };
                };
                AcpPromptAction::InvokeRpc {
                    tool_name: tool.to_string(),
                    arguments,
                    title: format!("{} {}", spec.method.as_str(), spec.path),
                }
            } else {
                AcpPromptAction::Unrecognized {
                    input: format!("unknown Kiln RPC tool `{tool}` (use `/tools` to list all 117)"),
                }
            }
        }
        "status" | "snapshot" => invoke_spec("kiln_snapshot", json!({})),
        "health" => invoke_spec("kiln_health", json!({})),
        "claims" => invoke_spec("kiln_claims", json!({})),
        "work" => invoke_spec("kiln_work", json!({})),
        "attempts" => invoke_spec("kiln_attempts", json!({})),
        "decisions" => invoke_spec("kiln_decisions", json!({})),
        "machines" => invoke_spec("kiln_machines", json!({})),
        "drift" => invoke_spec("kiln_drift", json!({})),
        "swarms" => invoke_spec("kiln_swarms", json!({})),
        "projects" => invoke_spec("kiln_projects", json!({})),
        "sync-cairns" => {
            let body = if tail.is_empty() {
                json!({})
            } else {
                json!({ "repository": tail })
            };
            invoke_spec("kiln_projects_sync_cairns", body)
        }
        "cairn" => {
            let repo = if tail.is_empty() {
                config.repository.as_str()
            } else {
                tail
            };
            invoke_spec("kiln_cairn_changes", json!({ "repository": repo }))
        }
        "slurm" => invoke_spec("kiln_slurm_status", json!({})),
        "dag" => parse_dag_slash_command(tail, config),
        "merge-train" => invoke_spec("kiln_merge_train_status", json!({})),
        "windows" => invoke_spec("kiln_windows", json!({})),
        "fairness" => invoke_spec("kiln_fairness", json!({})),
        "presence" => invoke_spec("kiln_presence", json!({})),
        "hc" => invoke_spec("kiln_hc_connections", json!({})),
        "whoami" => invoke_spec("kiln_whoami", json!({})),
        other => {
            // Allow `/kiln_<tool> [json]` direct invocation too!
            if let Some(spec) = lookup_mcp_tool(other) {
                let arguments = if tail.is_empty() {
                    json!({})
                } else if let Ok(parsed) = serde_json::from_str::<Value>(tail) {
                    parsed
                } else {
                    return AcpPromptAction::Unrecognized {
                        input: format!("invalid JSON arguments for `{other}`: {tail}"),
                    };
                };
                AcpPromptAction::InvokeRpc {
                    tool_name: other.to_string(),
                    arguments,
                    title: format!("{} {}", spec.method.as_str(), spec.path),
                }
            } else {
                AcpPromptAction::Unrecognized {
                    input: format!("/{other} {tail}").trim().to_string(),
                }
            }
        }
    }
}

fn parse_dag_slash_command(tail: &str, config: &AcpSessionConfig) -> AcpPromptAction {
    let mut repository = config.repository.clone();
    let mut agent_kind = config.agent_kind.clone();
    let mut partition = config.partition.clone();
    let mut dry_run = config.dry_run;
    let mut root_change_id: Option<String> = None;

    let tokens: Vec<&str> = tail.split_whitespace().collect();
    let mut idx = 0;
    while idx < tokens.len() {
        let token = tokens.get(idx).copied().unwrap_or("");
        match token {
            "--live" => dry_run = false,
            "--dry-run" => dry_run = true,
            "--agent" => {
                if let Some(val) = tokens.get(idx.saturating_add(1)) {
                    agent_kind = (*val).to_string();
                    idx = idx.saturating_add(1);
                }
            }
            "--partition" => {
                if let Some(val) = tokens.get(idx.saturating_add(1)) {
                    partition = (*val).to_string();
                    idx = idx.saturating_add(1);
                }
            }
            "--root" => {
                if let Some(val) = tokens.get(idx.saturating_add(1)) {
                    root_change_id = Some((*val).to_string());
                    idx = idx.saturating_add(1);
                }
            }
            pos if !pos.starts_with("--") => {
                repository = pos.to_string();
            }
            _ => {}
        }
        idx = idx.saturating_add(1);
    }

    let mut body = json!({
        "repository": repository,
        "agent_kind": agent_kind,
        "partition": partition,
        "dry_run": dry_run,
    });
    if let (Some(root), Some(obj)) = (root_change_id, body.as_object_mut()) {
        obj.insert("root_change_id".to_string(), json!(root));
    }
    invoke_spec("kiln_slurm_cairn_dag_launch", body)
}

fn invoke_spec(tool_name: &str, arguments: Value) -> AcpPromptAction {
    let title = lookup_mcp_tool(tool_name).map_or_else(
        || tool_name.to_string(),
        |spec| format!("{} {}", spec.method.as_str(), spec.path),
    );
    AcpPromptAction::InvokeRpc {
        tool_name: tool_name.to_string(),
        arguments,
        title,
    }
}

/// Format a human-readable filtered listing of all registered Kiln MCP/ACP tools.
#[must_use]
pub fn format_tools_catalog(filter: Option<&str>) -> String {
    let needle = filter.map(str::to_ascii_lowercase);
    let mut lines = Vec::new();
    for spec in FLEET_RPC_REGISTRY {
        let Some(tool) = spec.mcp_tool else {
            continue;
        };
        if let Some(ref f) = needle
            && !tool.to_ascii_lowercase().contains(f)
            && !spec.path.to_ascii_lowercase().contains(f)
        {
            continue;
        }
        lines.push(format!(
            "- `{tool}` ({} {}, {:?})",
            spec.method.as_str(),
            spec.path,
            spec.access
        ));
    }
    format!(
        "Kiln ACP/MCP RPC catalog ({} / {} tools):\n{}",
        lines.len(),
        FLEET_RPC_REGISTRY.len(),
        lines.join("\n")
    )
}

/// Build a JSON-RPC 2.0 `session/update` notification value.
#[must_use]
pub fn session_update_notification(session_id: &str, update: &AcpSessionUpdate) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": update,
        }
    })
}

/// Build a JSON-RPC 2.0 success response.
#[must_use]
pub fn jsonrpc_result(id: &Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Build a JSON-RPC 2.0 error response.
#[must_use]
pub fn jsonrpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

// ============================================================================
// Pure Client-Side ACP State Machine (Kiln driving external ACP coding agents)
// ============================================================================

/// Lifecycle state of an outbound ACP client connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcpClientState {
    Disconnected,
    Initializing,
    Ready,
    SessionActive,
    Prompting,
    Closed,
}

/// Pure requested effect produced when an external ACP agent invokes a client callback.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcpClientCallbackEffect {
    ReadTextFile {
        path: String,
        line: Option<u32>,
        limit: Option<u32>,
    },
    WriteTextFile {
        path: String,
        content: String,
    },
    RequestPermission {
        session_id: String,
        tool_call_id: String,
        title: String,
        options: Vec<AcpPermissionOption>,
    },
    Reject {
        code: i64,
        message: String,
    },
}

/// Pure client-side ACP v1 state machine with workspace-root confinement.
#[derive(Clone, Debug)]
pub struct AcpClientMachine {
    pub state: AcpClientState,
    pub workspace_root: String,
    pub allow_writes: bool,
    pub session_id: Option<String>,
    pub negotiated_version: Option<u32>,
    next_id: u64,
}

impl AcpClientMachine {
    /// Create a new ACP client state machine confined to `workspace_root`.
    ///
    /// # Errors
    /// Rejects non-absolute or malformed workspace roots.
    pub fn new(workspace_root: &str, allow_writes: bool) -> Result<Self, String> {
        validate_abs_path(workspace_root, "workspace_root")?;
        Ok(Self {
            state: AcpClientState::Disconnected,
            workspace_root: workspace_root.trim_end_matches('/').to_string(),
            allow_writes,
            session_id: None,
            negotiated_version: None,
            next_id: 0,
        })
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        self.next_id
    }

    /// Build the outbound `initialize` request.
    pub fn build_initialize(&mut self, version: &str) -> (u64, Value) {
        let id = self.alloc_id();
        self.state = AcpClientState::Initializing;
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": {
                        "readTextFile": true,
                        "writeTextFile": self.allow_writes,
                    },
                    "terminal": false,
                },
                "clientInfo": {
                    "name": "kiln-fleet-acp-client",
                    "version": version,
                }
            }
        });
        (id, frame)
    }

    /// Ingest the `initialize` response from the remote ACP agent.
    ///
    /// # Errors
    /// Fails closed if `protocolVersion` is missing or `0`.
    pub fn handle_initialize_result(&mut self, result: &Value) -> Result<u32, String> {
        let ver = result
            .get("protocolVersion")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|v| *v >= 1 && *v <= ACP_PROTOCOL_VERSION)
            .ok_or_else(|| {
                "unsupported or missing ACP protocolVersion in initialize result".to_string()
            })?;
        self.negotiated_version = Some(ver);
        self.state = AcpClientState::Ready;
        Ok(ver)
    }

    /// Build the outbound `session/new` request.
    ///
    /// # Errors
    /// Fails if the client has not completed `initialize`.
    pub fn build_session_new(&mut self, mcp_servers: Vec<Value>) -> Result<(u64, Value), String> {
        if self.state != AcpClientState::Ready && self.state != AcpClientState::SessionActive {
            return Err("ACP client must be initialized before session/new".to_string());
        }
        let id = self.alloc_id();
        let cwd = if self.workspace_root.is_empty() {
            "/"
        } else {
            self.workspace_root.as_str()
        };
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/new",
            "params": {
                "cwd": cwd,
                "mcpServers": mcp_servers,
            }
        });
        Ok((id, frame))
    }

    /// Ingest `session/new` result and record `sessionId`.
    ///
    /// # Errors
    /// Fails if `sessionId` is missing or invalid.
    pub fn handle_session_new_result(&mut self, result: &Value) -> Result<String, String> {
        let session_id = result
            .get("sessionId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty() && s.len() <= MAX_ACP_SESSION_ID_BYTES)
            .ok_or_else(|| "session/new result missing valid sessionId".to_string())?
            .to_string();
        self.session_id = Some(session_id.clone());
        self.state = AcpClientState::SessionActive;
        Ok(session_id)
    }

    /// Build an outbound `session/prompt` request.
    ///
    /// # Errors
    /// Fails if no session is active or `prompt` is empty.
    pub fn build_prompt(&mut self, text: &str) -> Result<(u64, Value), String> {
        if self.state != AcpClientState::SessionActive {
            return Err("ACP client has no active session for session/prompt".to_string());
        }
        let Some(session_id) = self.session_id.clone() else {
            return Err("ACP client missing session_id".to_string());
        };
        if text.is_empty() || text.len() > MAX_ACP_PROMPT_TEXT_BYTES {
            return Err("prompt text is empty or exceeds bound".to_string());
        }
        let id = self.alloc_id();
        self.state = AcpClientState::Prompting;
        let frame = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [AcpContentBlock::text(text)],
            }
        });
        Ok((id, frame))
    }

    /// Mark an in-flight prompt finished.
    pub fn finish_prompt(&mut self) {
        if self.state == AcpClientState::Prompting {
            self.state = AcpClientState::SessionActive;
        }
    }

    /// Build a `session/cancel` notification.
    #[must_use]
    pub fn build_cancel(&self) -> Option<Value> {
        let session_id = self.session_id.as_ref()?;
        Some(json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id }
        }))
    }

    /// Evaluate an inbound agent-to-client JSON-RPC request under workspace-root confinement.
    #[must_use]
    pub fn handle_agent_request(&self, method: &str, params: &Value) -> AcpClientCallbackEffect {
        match method {
            "fs/read_text_file" => {
                let Some(path) = params.get("path").and_then(Value::as_str) else {
                    return AcpClientCallbackEffect::Reject {
                        code: ACP_ERR_INVALID_PARAMS,
                        message: "fs/read_text_file requires string path".to_string(),
                    };
                };
                if let Err(msg) = validate_confined_path(&self.workspace_root, path) {
                    return AcpClientCallbackEffect::Reject {
                        code: ACP_ERR_INVALID_PARAMS,
                        message: msg,
                    };
                }
                let line = params
                    .get("line")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                let limit = params
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok());
                AcpClientCallbackEffect::ReadTextFile {
                    path: path.to_string(),
                    line,
                    limit,
                }
            }
            "fs/write_text_file" => {
                if !self.allow_writes {
                    return AcpClientCallbackEffect::Reject {
                        code: ACP_ERR_INVALID_REQUEST,
                        message: "fs/write_text_file is disabled by Kiln ACP client policy"
                            .to_string(),
                    };
                }
                let Some(path) = params.get("path").and_then(Value::as_str) else {
                    return AcpClientCallbackEffect::Reject {
                        code: ACP_ERR_INVALID_PARAMS,
                        message: "fs/write_text_file requires string path".to_string(),
                    };
                };
                if let Err(msg) = validate_confined_path(&self.workspace_root, path) {
                    return AcpClientCallbackEffect::Reject {
                        code: ACP_ERR_INVALID_PARAMS,
                        message: msg,
                    };
                }
                let Some(content) = params.get("content").and_then(Value::as_str) else {
                    return AcpClientCallbackEffect::Reject {
                        code: ACP_ERR_INVALID_PARAMS,
                        message: "fs/write_text_file requires string content".to_string(),
                    };
                };
                AcpClientCallbackEffect::WriteTextFile {
                    path: path.to_string(),
                    content: content.to_string(),
                }
            }
            "session/request_permission" => {
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let tool_call_id = params
                    .pointer("/toolCall/toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let title = params
                    .pointer("/toolCall/title")
                    .and_then(Value::as_str)
                    .unwrap_or("tool call")
                    .to_string();
                let options = params
                    .get("options")
                    .and_then(|v| {
                        serde_json::from_value::<Vec<AcpPermissionOption>>(v.clone()).ok()
                    })
                    .unwrap_or_default();
                AcpClientCallbackEffect::RequestPermission {
                    session_id,
                    tool_call_id,
                    title,
                    options,
                }
            }
            _ => AcpClientCallbackEffect::Reject {
                code: ACP_ERR_METHOD_NOT_FOUND,
                message: format!("unsupported client callback `{method}`"),
            },
        }
    }
}

/// Validate that `requested` is an absolute path strictly confined inside `workspace_root`
/// with no `..` traversal segments or control characters.
///
/// # Errors
/// Returns a diagnostic when the path escapes `workspace_root` or is malformed.
pub fn validate_confined_path(workspace_root: &str, requested: &str) -> Result<(), String> {
    validate_abs_path(requested, "path")?;
    let root = workspace_root.trim_end_matches('/');
    if root.is_empty() {
        return Ok(());
    }
    if requested == root {
        return Ok(());
    }
    let Some(rest) = requested.strip_prefix(root) else {
        return Err(format!(
            "path `{requested}` escapes workspace root `{root}`"
        ));
    };
    if !rest.starts_with('/') {
        return Err(format!(
            "path `{requested}` escapes workspace root `{root}`"
        ));
    }
    Ok(())
}

fn validate_abs_path(path: &str, field: &str) -> Result<(), String> {
    if path.is_empty()
        || path.len() > MAX_ACP_PATH_BYTES
        || !path.starts_with('/')
        || path.chars().any(char::is_control)
    {
        return Err(format!(
            "{field} must be a non-empty absolute path without control characters"
        ));
    }
    if path.split('/').any(|seg| seg == "..") {
        return Err(format!("{field} must not contain `..` traversal segments"));
    }
    Ok(())
}

fn extract_session_id<'a>(params: &'a Value, method: &str) -> Result<&'a str, (i64, String)> {
    let id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                ACP_ERR_INVALID_PARAMS,
                format!("{method} requires string sessionId"),
            )
        })?;
    if id.is_empty()
        || id.len() > MAX_ACP_SESSION_ID_BYTES
        || id.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err((
            ACP_ERR_INVALID_PARAMS,
            format!("{method} sessionId is malformed"),
        ));
    }
    Ok(id)
}

fn deterministic_session_id(cwd: &str, seq: u64) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln-acp-session-v1\0");
    hasher.update(&seq.to_be_bytes());
    hasher.update(cwd.as_bytes());
    let hex = hasher.finalize().to_hex();
    let short = hex.as_str().get(..16).unwrap_or(hex.as_str());
    format!("acp-sess-{short}")
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), String>;

    #[test]
    fn initialize_negotiates_version_and_blocks_pre_init_sessions() -> TestResult {
        let mut machine = AcpServerMachine::default();
        let pre = machine.new_session(&json!({ "cwd": "/tmp" }));
        assert_eq!(pre.err().map(|(c, _)| c), Some(ACP_ERR_INVALID_REQUEST));

        let bad_ver = machine.initialize(&json!({ "protocolVersion": 0 }), "0.1.0");
        assert_eq!(bad_ver.err().map(|(c, _)| c), Some(ACP_ERR_INVALID_PARAMS));

        let payload = machine
            .initialize(
                &json!({
                    "protocolVersion": 2,
                    "clientCapabilities": { "fs": { "readTextFile": true }, "terminal": false },
                    "clientInfo": { "name": "zed" }
                }),
                "0.1.0",
            )
            .map_err(|(_, msg)| msg)?;
        assert_eq!(payload.get("protocolVersion"), Some(&json!(1)));
        assert_eq!(machine.negotiated_version, Some(1));
        assert_eq!(machine.client_name.as_deref(), Some("zed"));
        assert!(machine.client_capabilities.fs.read_text_file);
        Ok(())
    }

    #[test]
    fn session_lifecycle_modes_config_and_load_replay() -> TestResult {
        let mut machine = AcpServerMachine::default();
        let _ = machine
            .initialize(&json!({ "protocolVersion": 1 }), "0.1.0")
            .map_err(|(_, msg)| msg)?;
        let (sid, created) = machine
            .new_session(
                &json!({ "cwd": "/home/brittonr/git/OnixResearch/kiln", "mcpServers": [] }),
            )
            .map_err(|(_, msg)| msg)?;
        assert!(sid.starts_with("acp-sess-"));
        assert_eq!(
            created.pointer("/modes/currentModeId"),
            Some(&json!("fleet-ops"))
        );

        let (sid2, mode) = machine
            .set_mode(&json!({ "sessionId": sid, "modeId": "read-only" }))
            .map_err(|(_, msg)| msg)?;
        assert_eq!(sid2, sid);
        assert_eq!(mode, AcpMode::ReadOnly);

        let (_, cfg) = machine
            .set_config_option(&json!({
                "sessionId": sid,
                "configId": "agent_kind",
                "value": "claude"
            }))
            .map_err(|(_, msg)| msg)?;
        assert_eq!(
            cfg.pointer("/configOptions/0/currentValue"),
            Some(&json!("claude"))
        );

        let bad_cfg = machine.set_config_option(&json!({
            "sessionId": sid,
            "configId": "agent_kind",
            "value": "evil-shell"
        }));
        assert_eq!(bad_cfg.err().map(|(c, _)| c), Some(ACP_ERR_INVALID_PARAMS));

        let (_, replay, loaded) = machine
            .load_session(&json!({ "sessionId": sid }))
            .map_err(|(_, msg)| msg)?;
        assert_eq!(replay.len(), 2);
        assert_eq!(
            loaded.pointer("/modes/currentModeId"),
            Some(&json!("read-only"))
        );

        let listed = machine.list_sessions(&json!({})).map_err(|(_, msg)| msg)?;
        assert_eq!(
            listed
                .get("sessions")
                .and_then(Value::as_array)
                .map(Vec::len),
            Some(1)
        );
        Ok(())
    }

    #[test]
    fn read_only_mode_refuses_writes_and_allows_reads() -> TestResult {
        let mut machine = AcpServerMachine::new(AcpMode::ReadOnly, false);
        let _ = machine
            .initialize(&json!({ "protocolVersion": 1 }), "0.1.0")
            .map_err(|(_, msg)| msg)?;
        let (sid, _) = machine
            .new_session(&json!({ "cwd": "/tmp" }))
            .map_err(|(_, msg)| msg)?;
        let session = machine
            .sessions
            .get(&sid)
            .ok_or_else(|| "missing session".to_string())?;

        let read_spec =
            lookup_mcp_tool("kiln_claims").ok_or_else(|| "missing kiln_claims".to_string())?;
        assert_eq!(
            session.authorize_rpc(read_spec, "kiln_claims", false),
            AcpPermissionDecision::Allow
        );

        let write_spec = lookup_mcp_tool("kiln_slurm_cairn_dag_launch")
            .ok_or_else(|| "missing kiln_slurm_cairn_dag_launch".to_string())?;
        assert!(matches!(
            session.authorize_rpc(write_spec, "kiln_slurm_cairn_dag_launch", false),
            AcpPermissionDecision::Refuse { .. }
        ));
        Ok(())
    }

    #[test]
    fn prompt_parser_routes_all_117_registered_rpcs() -> TestResult {
        let cfg = AcpSessionConfig::default();
        for spec in FLEET_RPC_REGISTRY {
            let tool = spec
                .mcp_tool
                .ok_or_else(|| format!("missing mcp_tool on {}", spec.id))?;
            let action = parse_acp_prompt(&format!("/call {tool} {{}}"), &cfg);
            assert!(
                matches!(action, AcpPromptAction::InvokeRpc { ref tool_name, .. } if tool_name == tool),
                "ACP /call failed to route {tool}"
            );
        }

        let dag = parse_acp_prompt(
            "/dag onixresearch/kiln --live --agent claude --root change-1",
            &cfg,
        );
        assert_eq!(
            dag,
            AcpPromptAction::InvokeRpc {
                tool_name: "kiln_slurm_cairn_dag_launch".to_string(),
                arguments: json!({
                    "repository": "onixresearch/kiln",
                    "agent_kind": "claude",
                    "partition": "batch",
                    "dry_run": false,
                    "root_change_id": "change-1",
                }),
                title: "POST /v1/slurm/cairn-dag/launch".to_string(),
            }
        );
        Ok(())
    }

    #[test]
    fn client_machine_enforces_workspace_confinement_and_write_policy() -> TestResult {
        let mut client = AcpClientMachine::new("/home/brittonr/git/OnixResearch/kiln", false)?;
        assert!(client.build_session_new(vec![]).is_err());

        let (_, _) = client.build_initialize("0.1.0");
        assert_eq!(
            client.handle_initialize_result(&json!({ "protocolVersion": 1 }))?,
            1
        );
        let (_, _) = client.build_session_new(vec![])?;
        let sid = client.handle_session_new_result(&json!({ "sessionId": "s1" }))?;
        assert_eq!(sid, "s1");

        // Confined read allowed
        assert!(matches!(
            client.handle_agent_request(
                "fs/read_text_file",
                &json!({ "path": "/home/brittonr/git/OnixResearch/kiln/Cargo.toml" })
            ),
            AcpClientCallbackEffect::ReadTextFile { .. }
        ));
        // Path traversal rejected
        assert!(matches!(
            client.handle_agent_request(
                "fs/read_text_file",
                &json!({ "path": "/home/brittonr/git/OnixResearch/kiln/../secret" })
            ),
            AcpClientCallbackEffect::Reject {
                code: ACP_ERR_INVALID_PARAMS,
                ..
            }
        ));
        // Sibling prefix escape rejected
        assert!(matches!(
            client.handle_agent_request(
                "fs/read_text_file",
                &json!({ "path": "/home/brittonr/git/OnixResearch/kiln-cockpit-gui/Cargo.toml" })
            ),
            AcpClientCallbackEffect::Reject {
                code: ACP_ERR_INVALID_PARAMS,
                ..
            }
        ));
        // Write rejected when allow_writes = false
        assert!(matches!(
            client.handle_agent_request(
                "fs/write_text_file",
                &json!({ "path": "/home/brittonr/git/OnixResearch/kiln/README.md", "content": "hi" })
            ),
            AcpClientCallbackEffect::Reject {
                code: ACP_ERR_INVALID_REQUEST,
                ..
            }
        ));
        Ok(())
    }
}
