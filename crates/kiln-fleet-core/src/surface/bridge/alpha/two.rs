use alloc::string::ToString;

/// ACP permission option kind.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AcpPermissionOptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

/// One option presented in `session/request_permission`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPermissionOption {
    pub option_id: alloc::string::String,
    pub name: alloc::string::String,
    pub kind: AcpPermissionOptionKind,
}

/// Standard 4-choice permission option set.
#[must_use]
pub fn default_permission_options() -> alloc::vec::Vec<AcpPermissionOption> {
    alloc::vec![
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
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpFsCapabilities {
    #[serde(default = "crate::support::false_flag")]
    pub read_text_file: bool,
    #[serde(default = "crate::support::false_flag")]
    pub write_text_file: bool,
}

const fn default_fs_capabilities() -> AcpFsCapabilities {
    AcpFsCapabilities {
        read_text_file: false,
        write_text_file: false,
    }
}

/// Top-level ACP client capabilities.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpClientCapabilities {
    #[serde(default = "default_fs_capabilities")]
    pub fs: AcpFsCapabilities,
    #[serde(default = "crate::support::false_flag")]
    pub terminal: bool,
}

/// ACP prompt content block (MCP-compatible).
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AcpContentBlock {
    Text {
        text: alloc::string::String,
    },
    Image {
        data: alloc::string::String,
        #[serde(rename = "mimeType")]
        mime_type: alloc::string::String,
        #[serde(skip_serializing_if = "Option::is_none")]
        uri: Option<alloc::string::String>,
    },
    Audio {
        data: alloc::string::String,
        #[serde(rename = "mimeType")]
        mime_type: alloc::string::String,
    },
    ResourceLink {
        uri: alloc::string::String,
        name: alloc::string::String,
        #[serde(rename = "mimeType", skip_serializing_if = "Option::is_none")]
        mime_type: Option<alloc::string::String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<alloc::string::String>,
    },
    Resource {
        resource: serde_json::Value,
    },
}

impl AcpContentBlock {
    /// Construct a plain text content block.
    #[must_use]
    pub fn text(text: impl Into<alloc::string::String>) -> Self {
        Self::Text { text: text.into() }
    }
}

/// One advertised ACP slash command.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AcpAvailableCommand {
    pub name: alloc::string::String,
    pub description: alloc::string::String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<serde_json::Value>,
}

const SLASH_COMMAND_SPECS: &[(&str, &str, Option<&str>)] = &[
    (
        "call",
        "Invoke any of Kiln's 120 registered Fleet RPC tools directly by MCP tool name.",
        Some("<kiln_tool_name> [json_arguments]"),
    ),
    (
        "tools",
        "List registered Kiln RPC tools (all 120), optionally filtered by substring.",
        Some("[filter]"),
    ),
    (
        "status",
        "Fetch full Kiln Fleet snapshot (machines, claims, work, attempts, swarms).",
        None,
    ),
    ("claims", "List open Kiln Fleet claims.", None),
    ("work", "List queued and blocked Kiln work items.", None),
    (
        "cairn",
        "List Cairn changes for the configured or specified repository.",
        Some("[owner/repo]"),
    ),
    (
        "sync-cairns",
        "Scan and auto-import Cairns across all enrolled projects.",
        Some("[owner/repo]"),
    ),
    (
        "slurm",
        "Inspect live Slurm cluster status, partitions, and active jobs.",
        None,
    ),
    (
        "dag",
        "Dry-run or launch a Slurm coding-agent wave across a Cairn DAG.",
        Some("<owner/repo> [--live] [--agent omp|claude|codex|agy] [--root <change_id>]"),
    ),
    ("merge-train", "Inspect Merge Train queue status.", None),
    (
        "machines",
        "List fleet machines and drift/pause status.",
        None,
    ),
    ("swarms", "List active Kiln-governed swarm runs.", None),
    ("projects", "List enrolled Kiln projects.", None),
    (
        "mode",
        "Switch session operating mode (fleet-ops | cairn-dag | swarm | read-only).",
        Some("<fleet-ops|cairn-dag|swarm|read-only>"),
    ),
    ("help", "Show Kiln ACP commands and usage examples.", None),
];

/// Canonical Kiln ACP slash commands advertised via `available_commands_update`.
#[must_use]
pub fn available_commands() -> alloc::vec::Vec<AcpAvailableCommand> {
    SLASH_COMMAND_SPECS
        .iter()
        .map(|(name, description, hint)| AcpAvailableCommand {
            name: (*name).to_string(),
            description: (*description).to_string(),
            input: hint.map(|text| serde_json::json!({ "hint": text })),
        })
        .collect()
}
