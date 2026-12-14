//! ACP `session/prompt` action dispatch.

impl super::host::AcpServer {
    pub(super) fn handle_prompt(
        &mut self,
        id: &serde_json::Value,
        params: &serde_json::Value,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> serde_json::Value {
        let (session_id, combined, action) = match self.machine.prepare_prompt(params) {
            Ok(prepared) => prepared,
            Err((code, msg)) => return kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
        };

        if let Some(session) = self.machine.sessions.get_mut(&session_id) {
            session.push_history(kiln_fleet_core::acp::AcpSessionUpdate::UserMessageChunk {
                content: kiln_fleet_core::acp::AcpContentBlock::text(combined),
            });
        }

        match action {
            kiln_fleet_core::acp::AcpPromptAction::Help => {
                self.emit_help_message(&session_id, outbound);
                super::rpc::stop_reason_reply(id, kiln_fleet_core::acp::AcpStopReason::EndTurn)
            }
            kiln_fleet_core::acp::AcpPromptAction::ListTools { filter } => {
                let text = kiln_fleet_core::acp::format_tools_catalog(filter.as_deref());
                self.emit_agent_text(&session_id, text, outbound);
                super::rpc::stop_reason_reply(id, kiln_fleet_core::acp::AcpStopReason::EndTurn)
            }
            kiln_fleet_core::acp::AcpPromptAction::SetMode(mode) => {
                self.apply_prompt_mode(&session_id, mode, outbound);
                super::rpc::stop_reason_reply(id, kiln_fleet_core::acp::AcpStopReason::EndTurn)
            }
            kiln_fleet_core::acp::AcpPromptAction::Unrecognized { input } => {
                let message = format!(
                    "Unrecognized Kiln ACP request: `{input}`.\nRun `/help` or `/tools [filter]` to inspect all 117 Kiln RPC tools, or `/call <kiln_tool> {{...}}`."
                );
                self.emit_agent_text(&session_id, message, outbound);
                super::rpc::stop_reason_reply(id, kiln_fleet_core::acp::AcpStopReason::EndTurn)
            }
            kiln_fleet_core::acp::AcpPromptAction::InvokeRpc {
                tool_name,
                arguments,
                title,
            } => {
                let req = super::rpc::Invocation {
                    tool_name,
                    arguments,
                    title,
                };
                self.invoke_rpc_action(id, &session_id, req, outbound)
            }
        }
    }

    fn emit_help_message(
        &mut self,
        session_id: &str,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) {
        let text = format!(
            "Kiln Factory ACP v1 Agent (100% Fleet RPC parity: {} tools).\n\
             Commands:\n\
             - `/call <kiln_tool> [json_args]` — invoke any of the 117 Fleet RPC tools\n\
             - `/tools [filter]` — search all 117 registered Kiln tools\n\
             - `/status`, `/claims`, `/work`, `/machines`, `/drift`, `/swarms`, `/projects`\n\
             - `/cairn [owner/repo]`, `/sync-cairns [owner/repo]`\n\
             - `/slurm`, `/dag <owner/repo> [--live] [--agent omp|claude|codex|agy] [--root <change>]`\n\
             - `/merge-train`, `/windows`, `/fairness`, `/presence`, `/hc`, `/whoami`\n\
             - `/mode <fleet-ops|cairn-dag|swarm|read-only>`",
            kiln_fleet_core::routes::FleetRpcId::COUNT
        );
        self.emit_agent_text(session_id, text, outbound);
    }

    fn apply_prompt_mode(
        &mut self,
        session_id: &str,
        mode: kiln_fleet_core::acp::AcpMode,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) {
        if let Some(session) = self.machine.sessions.get_mut(session_id) {
            session.mode = mode;
        }
        self.emit_update(
            session_id,
            kiln_fleet_core::acp::AcpSessionUpdate::CurrentModeUpdate {
                current_mode_id: mode,
            },
            outbound,
        );
        self.emit_agent_text(
            session_id,
            format!(
                "Switched Kiln ACP mode to `{}` ({}).",
                mode.as_str(),
                mode.description()
            ),
            outbound,
        );
    }

    pub(super) fn emit_agent_text(
        &mut self,
        session_id: &str,
        text: String,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) {
        self.emit_update(
            session_id,
            kiln_fleet_core::acp::AcpSessionUpdate::AgentMessageChunk {
                content: kiln_fleet_core::acp::AcpContentBlock::text(text),
            },
            outbound,
        );
    }
}
