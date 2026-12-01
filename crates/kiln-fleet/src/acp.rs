//! Stdio Agent Client Protocol (ACP v1) server and client shells.
//!
//! - [`AcpServer`] (`kiln-fleet acp`): exposes 100% of Kiln Factory's 117 Fleet
//!   RPCs as a spec-compliant ACP v1 agent over newline-delimited JSON-RPC 2.0,
//!   delegating tool execution to [`crate::mcp::McpServer`].
//! - [`AcpClient`]: thin subprocess/pipe ACP v1 client allowing Kiln to drive
//!   external ACP-speaking coding agents (`omp`, `claude`, `codex`, `agy`) with
//!   workspace-root path confinement on `fs/*` callbacks.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use kiln_fleet_core::acp::{
    ACP_ERR_INVALID_PARAMS, ACP_ERR_INVALID_REQUEST, ACP_ERR_METHOD_NOT_FOUND, ACP_ERR_PARSE,
    AcpClientCallbackEffect, AcpClientMachine, AcpContentBlock, AcpMode, AcpPermissionDecision,
    AcpPlanEntry, AcpPlanPriority, AcpPlanStatus, AcpPromptAction, AcpServerMachine,
    AcpSessionUpdate, AcpStopReason, AcpToolCallStatus, MAX_ACP_LINE_BYTES, available_commands,
    format_tools_catalog, jsonrpc_error, jsonrpc_result, session_update_notification,
    tool_kind_for_rpc,
};
use kiln_fleet_core::rpc_registry::lookup_mcp_tool;
use serde_json::{Value, json};

use crate::client::ApiClient;
use crate::mcp::McpServer;

const MAX_CALLBACK_FILE_BYTES: usize = 512 * 1_024;
const MAX_CLIENT_TURN_FRAMES: usize = 4_096;

/// One stdio ACP v1 server session backed by [`AcpServerMachine`] and [`McpServer`].
#[derive(Debug)]
pub struct AcpServer {
    machine: AcpServerMachine,
    mcp: McpServer,
}

impl AcpServer {
    /// Construct a new ACP server connected to the Kiln Fleet API.
    #[must_use]
    pub fn new(client: ApiClient, default_mode: AcpMode, require_write_permission: bool) -> Self {
        Self {
            machine: AcpServerMachine::new(default_mode, require_write_permission),
            mcp: McpServer::new(client, Some("acp".to_owned())),
        }
    }

    /// Run newline-delimited JSON-RPC 2.0 ACP over `input` and `output` until EOF.
    ///
    /// # Errors
    /// Returns an I/O error if reading or writing stdio fails.
    pub fn run(&mut self, mut input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        let mut line = String::new();
        loop {
            line.clear();
            let read = input.read_line(&mut line)?;
            if read == 0 {
                return Ok(());
            }
            if line.len() > MAX_ACP_LINE_BYTES {
                let err = jsonrpc_error(&Value::Null, ACP_ERR_INVALID_REQUEST, "message too large");
                writeln!(output, "{err}")?;
                output.flush()?;
                continue;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let frames = self.handle_line(trimmed);
            for frame in frames {
                writeln!(output, "{frame}")?;
            }
            output.flush()?;
        }
    }

    /// Process one incoming JSON-RPC 2.0 ACP message and return zero or more
    /// outbound JSON-RPC lines (`session/update` notifications followed by the
    /// final response, if the input was a request with an `id`).
    #[must_use]
    pub fn handle_line(&mut self, line: &str) -> Vec<String> {
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            return vec![
                jsonrpc_error(&Value::Null, ACP_ERR_PARSE, "message is not JSON").to_string(),
            ];
        };
        if !message.is_object() {
            return vec![
                jsonrpc_error(
                    &Value::Null,
                    ACP_ERR_INVALID_REQUEST,
                    "ACP requires a JSON-RPC object",
                )
                .to_string(),
            ];
        }
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return id
                .map(|req_id| {
                    vec![
                        jsonrpc_error(&req_id, ACP_ERR_INVALID_REQUEST, "missing method")
                            .to_string(),
                    ]
                })
                .unwrap_or_default();
        };
        let params = message.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no `id`.
        let Some(id) = id else {
            if method == "session/cancel" {
                let _ = self.machine.cancel_session(&params);
            }
            return Vec::new();
        };

        let mut outbound: Vec<Value> = Vec::new();
        let response = match method {
            "initialize" => match self.machine.initialize(&params, env!("CARGO_PKG_VERSION")) {
                Ok(result) => jsonrpc_result(&id, result),
                Err((code, msg)) => jsonrpc_error(&id, code, &msg),
            },
            "ping" => jsonrpc_result(&id, json!({})),
            "authenticate" => match self.machine.authenticate(&params) {
                Ok(result) => jsonrpc_result(&id, result),
                Err((code, msg)) => jsonrpc_error(&id, code, &msg),
            },
            "session/new" => match self.machine.new_session(&params) {
                Ok((session_id, result)) => {
                    let cmds_update = AcpSessionUpdate::AvailableCommandsUpdate {
                        available_commands: available_commands(),
                    };
                    outbound.push(session_update_notification(&session_id, &cmds_update));
                    jsonrpc_result(&id, result)
                }
                Err((code, msg)) => jsonrpc_error(&id, code, &msg),
            },
            "session/load" => match self.machine.load_session(&params) {
                Ok((session_id, history, result)) => {
                    for update in history {
                        outbound.push(session_update_notification(&session_id, &update));
                    }
                    let cmds_update = AcpSessionUpdate::AvailableCommandsUpdate {
                        available_commands: available_commands(),
                    };
                    outbound.push(session_update_notification(&session_id, &cmds_update));
                    jsonrpc_result(&id, result)
                }
                Err((code, msg)) => jsonrpc_error(&id, code, &msg),
            },
            "session/list" => match self.machine.list_sessions(&params) {
                Ok(result) => jsonrpc_result(&id, result),
                Err((code, msg)) => jsonrpc_error(&id, code, &msg),
            },
            "session/set_mode" => match self.machine.set_mode(&params) {
                Ok((session_id, mode)) => {
                    outbound.push(session_update_notification(
                        &session_id,
                        &AcpSessionUpdate::CurrentModeUpdate {
                            current_mode_id: mode,
                        },
                    ));
                    jsonrpc_result(&id, json!({}))
                }
                Err((code, msg)) => jsonrpc_error(&id, code, &msg),
            },
            "session/set_config_option" => match self.machine.set_config_option(&params) {
                Ok((session_id, result)) => {
                    if let Some(options) = result.get("configOptions") {
                        outbound.push(session_update_notification(
                            &session_id,
                            &AcpSessionUpdate::ConfigOptionUpdate {
                                config_options: options.clone(),
                            },
                        ));
                    }
                    jsonrpc_result(&id, result)
                }
                Err((code, msg)) => jsonrpc_error(&id, code, &msg),
            },
            "session/prompt" => self.handle_prompt(&id, &params, &mut outbound),
            _ => jsonrpc_error(&id, ACP_ERR_METHOD_NOT_FOUND, "method not found"),
        };

        outbound.push(response);
        outbound.into_iter().map(|v| v.to_string()).collect()
    }

    fn emit_update(
        &mut self,
        session_id: &str,
        update: AcpSessionUpdate,
        outbound: &mut Vec<Value>,
    ) {
        outbound.push(session_update_notification(session_id, &update));
        if let Some(session) = self.machine.sessions.get_mut(session_id) {
            session.push_history(update);
        }
    }

    fn handle_prompt(&mut self, id: &Value, params: &Value, outbound: &mut Vec<Value>) -> Value {
        let (session_id, combined, action) = match self.machine.prepare_prompt(params) {
            Ok(prepared) => prepared,
            Err((code, msg)) => return jsonrpc_error(id, code, &msg),
        };

        if let Some(session) = self.machine.sessions.get_mut(&session_id) {
            session.push_history(AcpSessionUpdate::UserMessageChunk {
                content: AcpContentBlock::text(combined),
            });
        }

        match action {
            AcpPromptAction::Help => {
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
                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::AgentMessageChunk {
                        content: AcpContentBlock::text(text),
                    },
                    outbound,
                );
                jsonrpc_result(id, json!({ "stopReason": AcpStopReason::EndTurn }))
            }
            AcpPromptAction::ListTools { filter } => {
                let text = format_tools_catalog(filter.as_deref());
                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::AgentMessageChunk {
                        content: AcpContentBlock::text(text),
                    },
                    outbound,
                );
                jsonrpc_result(id, json!({ "stopReason": AcpStopReason::EndTurn }))
            }
            AcpPromptAction::SetMode(mode) => {
                if let Some(session) = self.machine.sessions.get_mut(&session_id) {
                    session.mode = mode;
                }
                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::CurrentModeUpdate {
                        current_mode_id: mode,
                    },
                    outbound,
                );
                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::AgentMessageChunk {
                        content: AcpContentBlock::text(format!(
                            "Switched Kiln ACP mode to `{}` ({}).",
                            mode.as_str(),
                            mode.description()
                        )),
                    },
                    outbound,
                );
                jsonrpc_result(id, json!({ "stopReason": AcpStopReason::EndTurn }))
            }
            AcpPromptAction::Unrecognized { input } => {
                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::AgentMessageChunk {
                        content: AcpContentBlock::text(format!(
                            "Unrecognized Kiln ACP request: `{input}`.\nRun `/help` or `/tools [filter]` to inspect all 117 Kiln RPC tools, or `/call <kiln_tool> {{...}}`."
                        )),
                    },
                    outbound,
                );
                jsonrpc_result(id, json!({ "stopReason": AcpStopReason::EndTurn }))
            }
            AcpPromptAction::InvokeRpc {
                tool_name,
                arguments,
                title,
            } => {
                let Some(spec) = lookup_mcp_tool(&tool_name) else {
                    return jsonrpc_error(
                        id,
                        ACP_ERR_INVALID_PARAMS,
                        &format!("unknown Kiln RPC tool `{tool_name}`"),
                    );
                };

                let require_perm = self.machine.require_write_permission;
                let decision = match self.machine.sessions.get(&session_id) {
                    Some(session) => {
                        if session.cancelled {
                            return jsonrpc_result(
                                id,
                                json!({ "stopReason": AcpStopReason::Cancelled }),
                            );
                        }
                        session.authorize_rpc(spec, &tool_name, require_perm)
                    }
                    None => {
                        return jsonrpc_error(id, ACP_ERR_INVALID_PARAMS, "session disappeared");
                    }
                };

                match decision {
                    AcpPermissionDecision::Refuse { reason } => {
                        self.emit_update(
                            &session_id,
                            AcpSessionUpdate::AgentMessageChunk {
                                content: AcpContentBlock::text(format!("Refused: {reason}")),
                            },
                            outbound,
                        );
                        return jsonrpc_result(id, json!({ "stopReason": AcpStopReason::Refusal }));
                    }
                    AcpPermissionDecision::RequestPermission {
                        title: perm_title, ..
                    } => {
                        self.emit_update(
                            &session_id,
                            AcpSessionUpdate::AgentMessageChunk {
                                content: AcpContentBlock::text(format!(
                                    "Permission required for write operation `{perm_title}`; refusing fail-closed in non-interactive ACP turn."
                                )),
                            },
                            outbound,
                        );
                        return jsonrpc_result(id, json!({ "stopReason": AcpStopReason::Refusal }));
                    }
                    AcpPermissionDecision::Allow => {}
                }

                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::Plan {
                        entries: vec![AcpPlanEntry {
                            content: format!("Invoke Kiln RPC `{tool_name}` ({title})"),
                            priority: AcpPlanPriority::High,
                            status: AcpPlanStatus::InProgress,
                        }],
                    },
                    outbound,
                );

                let tool_call_id = self
                    .machine
                    .sessions
                    .get_mut(&session_id)
                    .map_or_else(|| "tc-1".to_owned(), |s| s.next_tool_call_id());

                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::ToolCall {
                        tool_call_id: tool_call_id.clone(),
                        title: format!("{tool_name}: {title}"),
                        kind: tool_kind_for_rpc(spec),
                        status: AcpToolCallStatus::InProgress,
                        raw_input: Some(arguments.clone()),
                    },
                    outbound,
                );

                let outcome = self.mcp.invoke_tool(&tool_name, arguments);
                let (status, summary_text, raw_output) = match outcome {
                    Ok(mcp_result) => {
                        let is_error = mcp_result
                            .get("isError")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let text = mcp_result
                            .pointer("/content/0/text")
                            .and_then(Value::as_str)
                            .unwrap_or("{}")
                            .to_owned();
                        let structured = mcp_result
                            .get("structuredContent")
                            .cloned()
                            .unwrap_or_else(|| mcp_result.clone());
                        let status = if is_error {
                            AcpToolCallStatus::Failed
                        } else {
                            AcpToolCallStatus::Completed
                        };
                        (status, text, structured)
                    }
                    Err(err_msg) => (
                        AcpToolCallStatus::Failed,
                        json!({ "error": err_msg }).to_string(),
                        json!({ "error": err_msg }),
                    ),
                };

                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::ToolCallUpdate {
                        tool_call_id,
                        status,
                        content: Some(vec![json!({
                            "type": "content",
                            "content": AcpContentBlock::text(summary_text.clone()),
                        })]),
                        raw_output: Some(raw_output),
                    },
                    outbound,
                );

                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::Plan {
                        entries: vec![AcpPlanEntry {
                            content: format!("Invoke Kiln RPC `{tool_name}` ({title})"),
                            priority: AcpPlanPriority::High,
                            status: AcpPlanStatus::Completed,
                        }],
                    },
                    outbound,
                );

                self.emit_update(
                    &session_id,
                    AcpSessionUpdate::AgentMessageChunk {
                        content: AcpContentBlock::text(summary_text),
                    },
                    outbound,
                );

                jsonrpc_result(id, json!({ "stopReason": AcpStopReason::EndTurn }))
            }
        }
    }
}

// ============================================================================
// Thin ACP v1 Client Driver (Kiln driving external ACP coding agents)
// ============================================================================

/// Result of one outbound `session/prompt` turn driven by [`AcpClient`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcpPromptTranscript {
    pub stop_reason: String,
    pub updates: Vec<Value>,
    pub agent_text: String,
}

/// Thin stdio ACP v1 client enforcing workspace-root confinement on `fs/*` callbacks.
pub struct AcpClient<R: BufRead, W: Write> {
    machine: AcpClientMachine,
    reader: R,
    writer: W,
    child: Option<Child>,
    auto_approve_permissions: bool,
}

impl<R: BufRead, W: Write> std::fmt::Debug for AcpClient<R, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpClient")
            .field("machine", &self.machine)
            .field("has_child", &self.child.is_some())
            .field("auto_approve_permissions", &self.auto_approve_permissions)
            .finish_non_exhaustive()
    }
}

impl AcpClient<BufReader<ChildStdout>, ChildStdin> {
    /// Spawn an external ACP v1 coding agent subprocess (`omp`, `claude`, `codex`, `agy`, or `kiln-fleet acp`).
    ///
    /// # Errors
    /// Returns a diagnostic if `workspace_root` is invalid or the subprocess fails to start.
    pub fn spawn(
        program: &str,
        args: &[&str],
        workspace_root: &str,
        allow_writes: bool,
    ) -> Result<Self, String> {
        let machine = AcpClientMachine::new(workspace_root, allow_writes)?;
        let mut child = Command::new(program)
            .args(args)
            .current_dir(workspace_root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|err| format!("failed to spawn ACP agent `{program}`: {err}"))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "spawned ACP agent missing stdin".to_owned())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "spawned ACP agent missing stdout".to_owned())?;
        Ok(Self {
            machine,
            reader: BufReader::new(stdout),
            writer: stdin,
            child: Some(child),
            auto_approve_permissions: false,
        })
    }
}

impl<R: BufRead, W: Write> Drop for AcpClient<R, W> {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl<R: BufRead, W: Write> AcpClient<R, W> {
    /// Wrap any `BufRead` + `Write` pair (for pipe/in-memory testing without spawning a child).
    ///
    /// # Errors
    /// Rejects malformed `workspace_root`.
    pub fn from_io(
        reader: R,
        writer: W,
        workspace_root: &str,
        allow_writes: bool,
    ) -> Result<Self, String> {
        let machine = AcpClientMachine::new(workspace_root, allow_writes)?;
        Ok(Self {
            machine,
            reader,
            writer,
            child: None,
            auto_approve_permissions: false,
        })
    }

    /// Configure whether `session/request_permission` callbacks auto-approve (`allow_once`) or reject (`reject_once`).
    #[must_use]
    pub const fn with_auto_approve_permissions(mut self, allow: bool) -> Self {
        self.auto_approve_permissions = allow;
        self
    }

    /// Run ACP `initialize` handshake.
    ///
    /// # Errors
    /// Fails if transport fails or the agent rejects initialization.
    pub fn initialize(&mut self) -> Result<u32, String> {
        let (id, frame) = self.machine.build_initialize(env!("CARGO_PKG_VERSION"));
        self.send_frame(&frame)?;
        let (result, _) = self.wait_for_response(id)?;
        self.machine.handle_initialize_result(&result)
    }

    /// Create a new remote ACP session (`session/new`).
    ///
    /// # Errors
    /// Fails if not initialized or the agent returns an error.
    pub fn new_session(&mut self, mcp_servers: Vec<Value>) -> Result<String, String> {
        let (id, frame) = self.machine.build_session_new(mcp_servers)?;
        self.send_frame(&frame)?;
        let (result, _) = self.wait_for_response(id)?;
        self.machine.handle_session_new_result(&result)
    }

    /// Send one prompt turn (`session/prompt`), servicing any workspace-confined
    /// callbacks and collecting all streamed `session/update` notifications.
    ///
    /// # Errors
    /// Fails if no session is active or the agent returns a JSON-RPC error.
    pub fn prompt(&mut self, text: &str) -> Result<AcpPromptTranscript, String> {
        let (id, frame) = self.machine.build_prompt(text)?;
        self.send_frame(&frame)?;
        let outcome = self.wait_for_response(id);
        self.machine.finish_prompt();
        let (result, updates) = outcome?;
        let stop_reason = result
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("end_turn")
            .to_owned();
        let mut agent_chunks = Vec::new();
        for update in &updates {
            if update.get("sessionUpdate").and_then(Value::as_str) == Some("agent_message_chunk")
                && let Some(chunk) = update.pointer("/content/text").and_then(Value::as_str)
            {
                agent_chunks.push(chunk.to_owned());
            }
        }
        Ok(AcpPromptTranscript {
            stop_reason,
            updates,
            agent_text: agent_chunks.join(""),
        })
    }

    /// Send a `session/cancel` notification for the active session.
    ///
    /// # Errors
    /// Fails if no session is active or writing to the stream fails.
    pub fn cancel(&mut self) -> Result<(), String> {
        let frame = self
            .machine
            .build_cancel()
            .ok_or_else(|| "no active ACP session to cancel".to_owned())?;
        self.send_frame(&frame)
    }

    fn send_frame(&mut self, frame: &Value) -> Result<(), String> {
        writeln!(self.writer, "{frame}").map_err(|err| format!("ACP write failed: {err}"))?;
        self.writer
            .flush()
            .map_err(|err| format!("ACP flush failed: {err}"))
    }

    fn wait_for_response(&mut self, expected_id: u64) -> Result<(Value, Vec<Value>), String> {
        let mut updates = Vec::new();
        let mut line = String::new();
        for _ in 0..MAX_CLIENT_TURN_FRAMES {
            line.clear();
            let read = self
                .reader
                .read_line(&mut line)
                .map_err(|err| format!("ACP read failed: {err}"))?;
            if read == 0 {
                return Err("ACP agent closed stdout before replying".to_owned());
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let frame: Value = serde_json::from_str(trimmed)
                .map_err(|err| format!("ACP agent emitted invalid JSON: {err}"))?;

            // Check if this is the response to our pending request.
            if frame.get("method").is_none()
                && frame.get("id").and_then(Value::as_u64) == Some(expected_id)
            {
                if let Some(error) = frame.get("error") {
                    return Err(format!("ACP error response: {error}"));
                }
                let result = frame.get("result").cloned().unwrap_or(Value::Null);
                return Ok((result, updates));
            }

            // Notification from agent (e.g. session/update).
            if let Some(method) = frame.get("method").and_then(Value::as_str) {
                let params = frame.get("params").cloned().unwrap_or(Value::Null);
                if let Some(cb_id) = frame.get("id") {
                    let reply = self.execute_callback(cb_id, method, &params);
                    self.send_frame(&reply)?;
                } else if method == "session/update"
                    && let Some(update) = params.get("update")
                {
                    updates.push(update.clone());
                }
            }
        }
        Err("ACP agent exceeded maximum frames in one turn".to_owned())
    }

    fn execute_callback(&self, id: &Value, method: &str, params: &Value) -> Value {
        match self.machine.handle_agent_request(method, params) {
            AcpClientCallbackEffect::ReadTextFile { path, line, limit } => {
                match read_confined_text_file(Path::new(&path), line, limit) {
                    Ok(content) => jsonrpc_result(id, json!({ "content": content })),
                    Err(msg) => jsonrpc_error(id, ACP_ERR_INVALID_PARAMS, &msg),
                }
            }
            AcpClientCallbackEffect::WriteTextFile { path, content } => {
                if content.len() > MAX_CALLBACK_FILE_BYTES {
                    return jsonrpc_error(
                        id,
                        ACP_ERR_INVALID_PARAMS,
                        "write content exceeds callback byte bound",
                    );
                }
                match fs::write(&path, content.as_bytes()) {
                    Ok(()) => jsonrpc_result(id, json!({})),
                    Err(err) => {
                        jsonrpc_error(id, ACP_ERR_INVALID_PARAMS, &format!("write failed: {err}"))
                    }
                }
            }
            AcpClientCallbackEffect::RequestPermission { options, .. } => {
                let chosen = if self.auto_approve_permissions {
                    options
                        .iter()
                        .find(|o| o.option_id == "allow_once")
                        .or_else(|| options.first())
                        .map(|o| o.option_id.clone())
                } else {
                    options
                        .iter()
                        .find(|o| o.option_id == "reject_once")
                        .map(|o| o.option_id.clone())
                };
                match chosen {
                    Some(option_id) => jsonrpc_result(
                        id,
                        json!({
                            "outcome": {
                                "outcome": "selected",
                                "optionId": option_id,
                            }
                        }),
                    ),
                    None => jsonrpc_result(id, json!({ "outcome": { "outcome": "cancelled" } })),
                }
            }
            AcpClientCallbackEffect::Reject { code, message } => jsonrpc_error(id, code, &message),
        }
    }
}

fn read_confined_text_file(
    path: &Path,
    line: Option<u32>,
    limit: Option<u32>,
) -> Result<String, String> {
    let raw = fs::read(path).map_err(|err| format!("read failed: {err}"))?;
    if raw.len() > MAX_CALLBACK_FILE_BYTES {
        return Err(format!(
            "file exceeds {MAX_CALLBACK_FILE_BYTES} byte ACP callback limit"
        ));
    }
    let text = String::from_utf8(raw).map_err(|_| "file is not valid UTF-8".to_owned())?;
    if line.is_none() && limit.is_none() {
        return Ok(text);
    }
    let start = usize::try_from(line.unwrap_or(1).saturating_sub(1)).unwrap_or(0);
    let max_lines = limit
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(usize::MAX);
    let sliced: Vec<&str> = text.lines().skip(start).take(max_lines).collect();
    Ok(sliced.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn acp_server_full_handshake_session_modes_and_read_only_refusal() -> TestResult {
        let client = ApiClient::new("http://127.0.0.1:1")?;
        let mut server = AcpServer::new(client, AcpMode::FleetOps, false);

        // Pre-init session/new fails closed.
        let pre = server.handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/tmp"}}"#,
        );
        let pre_val: Value = serde_json::from_str(pre.first().map_or("", String::as_str))?;
        assert_eq!(
            pre_val.pointer("/error/code"),
            Some(&json!(ACP_ERR_INVALID_REQUEST))
        );

        // Initialize succeeds with protocolVersion: 1.
        let init_frames = server.handle_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"zed"}}}"#,
        );
        assert_eq!(init_frames.len(), 1);
        let init: Value = serde_json::from_str(init_frames.first().map_or("", String::as_str))?;
        assert_eq!(init.pointer("/result/protocolVersion"), Some(&json!(1)));
        assert_eq!(
            init.pointer("/result/agentCapabilities/loadSession"),
            Some(&json!(true))
        );

        // session/new emits available_commands_update + sessionId.
        let new_frames = server.handle_line(
            r#"{"jsonrpc":"2.0","id":3,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#,
        );
        assert_eq!(new_frames.len(), 2);
        let notif: Value = serde_json::from_str(new_frames.first().map_or("", String::as_str))?;
        assert_eq!(notif.get("method"), Some(&json!("session/update")));
        assert_eq!(
            notif.pointer("/params/update/sessionUpdate"),
            Some(&json!("available_commands_update"))
        );
        let resp: Value = serde_json::from_str(new_frames.get(1).map_or("", String::as_str))?;
        let sid = resp
            .pointer("/result/sessionId")
            .and_then(Value::as_str)
            .ok_or("missing sessionId")?
            .to_owned();

        // /tools lists all 117 tools cleanly.
        let tools_frames = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "session/prompt",
                "params": {
                    "sessionId": sid,
                    "prompt": [{ "type": "text", "text": "/tools slurm" }],
                }
            })
            .to_string(),
        );
        assert_eq!(tools_frames.len(), 2);
        let chunk: Value = serde_json::from_str(tools_frames.first().map_or("", String::as_str))?;
        let text = chunk
            .pointer("/params/update/content/text")
            .and_then(Value::as_str)
            .unwrap_or("");
        assert!(text.contains("kiln_slurm_cairn_dag_launch"));
        assert!(text.contains("5 / 117"));

        // Switch to read-only mode and confirm write RPC is refused with stopReason: refusal.
        let mode_frames = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "session/set_mode",
                "params": { "sessionId": sid, "modeId": "read-only" }
            })
            .to_string(),
        );
        assert_eq!(mode_frames.len(), 2);

        let refused_frames = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "session/prompt",
                "params": {
                    "sessionId": sid,
                    "prompt": [{ "type": "text", "text": "/call kiln_projects_sync_cairns {}" }],
                }
            })
            .to_string(),
        );
        let final_resp: Value =
            serde_json::from_str(refused_frames.last().map_or("", String::as_str))?;
        assert_eq!(
            final_resp.pointer("/result/stopReason"),
            Some(&json!("refusal"))
        );

        // session/load replays accumulated history!
        let load_frames = server.handle_line(
            &json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "session/load",
                "params": { "sessionId": sid }
            })
            .to_string(),
        );
        assert!(
            load_frames.len() >= 4,
            "expected history replay + commands + response"
        );
        Ok(())
    }

    #[test]
    fn acp_client_and_server_round_trip_over_in_memory_streams() -> TestResult {
        let client = ApiClient::new("http://127.0.0.1:1")?;
        let mut server = AcpServer::new(client, AcpMode::FleetOps, false);

        let mut server_out = Vec::<u8>::new();
        {
            let init_req = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": { "protocolVersion": 1 }
            });
            let new_req = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "session/new",
                "params": { "cwd": "/tmp", "mcpServers": [] }
            });
            for line in server.handle_line(&init_req.to_string()) {
                writeln!(server_out, "{line}")?;
            }
            let new_frames = server.handle_line(&new_req.to_string());
            let mut sid = String::new();
            for line in new_frames {
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && let Some(s) = v.pointer("/result/sessionId").and_then(Value::as_str)
                {
                    sid = s.to_owned();
                }
                writeln!(server_out, "{line}")?;
            }
            let prompt_req = json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "session/prompt",
                "params": {
                    "sessionId": sid,
                    "prompt": [{ "type": "text", "text": "/help" }]
                }
            });
            for line in server.handle_line(&prompt_req.to_string()) {
                writeln!(server_out, "{line}")?;
            }
        }

        let mut sink = Vec::<u8>::new();
        let mut acp_client =
            AcpClient::from_io(std::io::Cursor::new(server_out), &mut sink, "/tmp", false)?;
        assert_eq!(acp_client.initialize()?, 1);
        let sid = acp_client.new_session(vec![])?;
        assert!(sid.starts_with("acp-sess-"));
        let transcript = acp_client.prompt("/help")?;
        assert_eq!(transcript.stop_reason, "end_turn");
        assert!(transcript.agent_text.contains("117"));
        assert!(!transcript.updates.is_empty());
        Ok(())
    }
}
