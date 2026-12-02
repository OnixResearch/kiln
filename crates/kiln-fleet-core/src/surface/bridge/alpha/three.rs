use alloc::string::ToString;

/// Per-session mutable configuration options.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AcpSessionConfig {
    pub repository: alloc::string::String,
    pub agent_kind: alloc::string::String,
    pub partition: alloc::string::String,
    pub dry_run: bool,
}

impl Default for AcpSessionConfig {
    fn default() -> Self {
        Self::initial()
    }
}

impl AcpSessionConfig {
    pub(crate) fn initial() -> Self {
        Self {
            repository: "onixresearch/kiln".to_string(),
            agent_kind: "omp".to_string(),
            partition: "batch".to_string(),
            dry_run: true,
        }
    }

    /// Apply one `session/set_config_option` mutation, rejecting invalid keys/values.
    ///
    /// # Errors
    /// Returns a diagnostic message when `config_id` or `value` is invalid.
    pub fn apply(&mut self, config_id: &str, value: &str) -> Result<(), alloc::string::String> {
        if value.is_empty()
            || value.len() > super::super::MAX_ACP_CONFIG_VALUE_BYTES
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
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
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
            _ => Err(alloc::format!("unknown config option `{config_id}`")),
        }
    }

    /// Render ACP `SessionConfigOption[]` payload.
    #[must_use]
    pub fn to_acp_options(&self) -> serde_json::Value {
        serde_json::json!([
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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "sessionUpdate", rename_all = "snake_case")]
pub enum AcpSessionUpdate {
    AgentMessageChunk {
        content: super::two::AcpContentBlock,
    },
    AgentThoughtChunk {
        content: super::two::AcpContentBlock,
    },
    UserMessageChunk {
        content: super::two::AcpContentBlock,
    },
    Plan {
        entries: alloc::vec::Vec<super::one::AcpPlanEntry>,
    },
    ToolCall {
        #[serde(rename = "toolCallId")]
        tool_call_id: alloc::string::String,
        title: alloc::string::String,
        kind: super::one::AcpToolKind,
        status: super::one::AcpToolCallStatus,
        #[serde(rename = "rawInput", skip_serializing_if = "Option::is_none")]
        raw_input: Option<serde_json::Value>,
    },
    ToolCallUpdate {
        #[serde(rename = "toolCallId")]
        tool_call_id: alloc::string::String,
        status: super::one::AcpToolCallStatus,
        #[serde(skip_serializing_if = "Option::is_none")]
        content: Option<alloc::vec::Vec<serde_json::Value>>,
        #[serde(rename = "rawOutput", skip_serializing_if = "Option::is_none")]
        raw_output: Option<serde_json::Value>,
    },
    AvailableCommandsUpdate {
        #[serde(rename = "availableCommands")]
        available_commands: alloc::vec::Vec<super::two::AcpAvailableCommand>,
    },
    CurrentModeUpdate {
        #[serde(rename = "currentModeId")]
        current_mode_id: super::one::AcpMode,
    },
    ConfigOptionUpdate {
        #[serde(rename = "configOptions")]
        config_options: serde_json::Value,
    },
}

/// Authorization outcome for an ACP tool invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcpPermissionDecision {
    Allow,
    RequestPermission {
        tool_name: alloc::string::String,
        title: alloc::string::String,
        kind: super::one::AcpToolKind,
        access: crate::rpc_registry::AccessTier,
    },
    Refuse {
        reason: alloc::string::String,
    },
}
