//! ACP RPC tool authorization and MCP delegation.

pub(super) struct Invocation {
    pub(super) tool_name: String,
    pub(super) arguments: serde_json::Value,
    pub(super) title: String,
}

impl super::host::AcpServer {
    pub(super) fn invoke_rpc_action(
        &mut self,
        id: &serde_json::Value,
        session_id: &str,
        req: Invocation,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> serde_json::Value {
        let Some(spec) = kiln_fleet_core::rpc_registry::lookup_mcp_tool(&req.tool_name) else {
            return kiln_fleet_core::acp::jsonrpc_error(
                id,
                kiln_fleet_core::acp::ACP_ERR_INVALID_PARAMS,
                &format!("unknown Kiln RPC tool `{}`", req.tool_name),
            );
        };

        if let Some(early_reply) = self.check_authorization(id, session_id, spec, &req, outbound) {
            return early_reply;
        }

        self.emit_plan_entry(
            session_id,
            &req,
            kiln_fleet_core::acp::AcpPlanStatus::InProgress,
            outbound,
        );

        let tool_call_id = self
            .machine
            .sessions
            .get_mut(session_id)
            .map_or_else(|| "tc-1".to_owned(), |s| s.next_tool_call_id());

        self.emit_update(
            session_id,
            kiln_fleet_core::acp::AcpSessionUpdate::ToolCall {
                tool_call_id: tool_call_id.clone(),
                title: format!("{}: {}", req.tool_name, req.title),
                kind: kiln_fleet_core::acp::tool_kind_for_rpc(spec),
                status: kiln_fleet_core::acp::AcpToolCallStatus::InProgress,
                raw_input: Some(req.arguments.clone()),
            },
            outbound,
        );

        let outcome = self.mcp.invoke_tool(&req.tool_name, req.arguments.clone());
        let (status, summary_text, raw_output) = summarize_mcp_outcome(outcome);

        self.emit_update(
            session_id,
            kiln_fleet_core::acp::AcpSessionUpdate::ToolCallUpdate {
                tool_call_id,
                status,
                content: Some(vec![serde_json::json!({
                    "type": "content",
                    "content": kiln_fleet_core::acp::AcpContentBlock::text(summary_text.clone()),
                })]),
                raw_output: Some(raw_output),
            },
            outbound,
        );
        self.emit_plan_entry(
            session_id,
            &req,
            kiln_fleet_core::acp::AcpPlanStatus::Completed,
            outbound,
        );
        self.emit_agent_text(session_id, summary_text, outbound);

        stop_reason_reply(id, kiln_fleet_core::acp::AcpStopReason::EndTurn)
    }

    fn check_authorization(
        &mut self,
        id: &serde_json::Value,
        session_id: &str,
        spec: &kiln_fleet_core::rpc_registry::FleetRpcSpec,
        req: &Invocation,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> Option<serde_json::Value> {
        let should_require_perm = self.machine.require_write_permission;
        let decision = match self.machine.sessions.get(session_id) {
            Some(session) => {
                if session.cancelled {
                    return Some(stop_reason_reply(
                        id,
                        kiln_fleet_core::acp::AcpStopReason::Cancelled,
                    ));
                }
                session.authorize_rpc(spec, &req.tool_name, should_require_perm)
            }
            None => {
                return Some(kiln_fleet_core::acp::jsonrpc_error(
                    id,
                    kiln_fleet_core::acp::ACP_ERR_INVALID_PARAMS,
                    "session disappeared",
                ));
            }
        };

        match decision {
            kiln_fleet_core::acp::AcpPermissionDecision::Refuse { reason } => {
                self.emit_agent_text(session_id, format!("Refused: {reason}"), outbound);
                Some(stop_reason_reply(
                    id,
                    kiln_fleet_core::acp::AcpStopReason::Refusal,
                ))
            }
            kiln_fleet_core::acp::AcpPermissionDecision::RequestPermission {
                title: perm_title,
                ..
            } => {
                self.emit_agent_text(
                    session_id,
                    format!(
                        "Permission required for write operation `{perm_title}`; refusing fail-closed in non-interactive ACP turn."
                    ),
                    outbound,
                );
                Some(stop_reason_reply(
                    id,
                    kiln_fleet_core::acp::AcpStopReason::Refusal,
                ))
            }
            kiln_fleet_core::acp::AcpPermissionDecision::Allow => None,
        }
    }

    fn emit_plan_entry(
        &mut self,
        session_id: &str,
        req: &Invocation,
        status: kiln_fleet_core::acp::AcpPlanStatus,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) {
        self.emit_update(
            session_id,
            kiln_fleet_core::acp::AcpSessionUpdate::Plan {
                entries: vec![kiln_fleet_core::acp::AcpPlanEntry {
                    content: format!("Invoke Kiln RPC `{}` ({})", req.tool_name, req.title),
                    priority: kiln_fleet_core::acp::AcpPlanPriority::High,
                    status,
                }],
            },
            outbound,
        );
    }
}

fn summarize_mcp_outcome(
    outcome: Result<serde_json::Value, String>,
) -> (
    kiln_fleet_core::acp::AcpToolCallStatus,
    String,
    serde_json::Value,
) {
    match outcome {
        Ok(mcp_result) => {
            let is_error = mcp_result
                .get("isError")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let text = mcp_result
                .pointer("/content/0/text")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("{}")
                .to_owned();
            let structured = mcp_result
                .get("structuredContent")
                .cloned()
                .unwrap_or_else(|| mcp_result.clone());
            let status = if is_error {
                kiln_fleet_core::acp::AcpToolCallStatus::Failed
            } else {
                kiln_fleet_core::acp::AcpToolCallStatus::Completed
            };
            (status, text, structured)
        }
        Err(err_msg) => (
            kiln_fleet_core::acp::AcpToolCallStatus::Failed,
            serde_json::json!({ "error": err_msg }).to_string(),
            serde_json::json!({ "error": err_msg }),
        ),
    }
}

pub(super) fn stop_reason_reply(
    id: &serde_json::Value,
    reason: kiln_fleet_core::acp::AcpStopReason,
) -> serde_json::Value {
    kiln_fleet_core::acp::jsonrpc_result(id, serde_json::json!({ "stopReason": reason }))
}
