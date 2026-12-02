//! Stdio ACP v1 server session backed by `AcpServerMachine` and `McpServer`.

use std::io::{BufRead, Write};

/// One stdio ACP v1 server session backed by
/// [`kiln_fleet_core::acp::AcpServerMachine`] and [`crate::mcp::McpServer`].
#[derive(Debug)]
pub struct AcpServer {
    pub(super) machine: kiln_fleet_core::acp::AcpServerMachine,
    pub(super) mcp: crate::mcp::McpServer,
}

impl AcpServer {
    /// Construct a new ACP server connected to the Kiln Fleet API.
    #[must_use]
    pub fn new(
        client: crate::client::ApiClient,
        default_mode: kiln_fleet_core::acp::AcpMode,
        require_write_permission: bool,
    ) -> Self {
        Self {
            machine: kiln_fleet_core::acp::AcpServerMachine::new(
                default_mode,
                require_write_permission,
            ),
            mcp: crate::mcp::McpServer::new(client, Some("acp".to_owned())),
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
            if line.len() > kiln_fleet_core::acp::MAX_ACP_LINE_BYTES {
                let err = kiln_fleet_core::acp::jsonrpc_error(
                    &serde_json::Value::Null,
                    kiln_fleet_core::acp::ACP_ERR_INVALID_REQUEST,
                    "message too large",
                );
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
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            return vec![
                kiln_fleet_core::acp::jsonrpc_error(
                    &serde_json::Value::Null,
                    kiln_fleet_core::acp::ACP_ERR_PARSE,
                    "message is not JSON",
                )
                .to_string(),
            ];
        };
        if !message.is_object() {
            return vec![
                kiln_fleet_core::acp::jsonrpc_error(
                    &serde_json::Value::Null,
                    kiln_fleet_core::acp::ACP_ERR_INVALID_REQUEST,
                    "ACP requires a JSON-RPC object",
                )
                .to_string(),
            ];
        }
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(serde_json::Value::as_str) else {
            return id
                .map(|req_id| {
                    vec![
                        kiln_fleet_core::acp::jsonrpc_error(
                            &req_id,
                            kiln_fleet_core::acp::ACP_ERR_INVALID_REQUEST,
                            "missing method",
                        )
                        .to_string(),
                    ]
                })
                .unwrap_or_default();
        };
        let params = message
            .get("params")
            .cloned()
            .unwrap_or(serde_json::Value::Null);

        let Some(id) = id else {
            if method == "session/cancel" && !self.machine.cancel_session(&params) {
                // Notification cancellation is best-effort per JSON-RPC 2.0.
            }
            return Vec::new();
        };

        let mut outbound: Vec<serde_json::Value> = Vec::new();
        let response = self.dispatch_method(method, &id, &params, &mut outbound);
        outbound.push(response);
        outbound.into_iter().map(|v| v.to_string()).collect()
    }

    fn dispatch_method(
        &mut self,
        method: &str,
        id: &serde_json::Value,
        params: &serde_json::Value,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> serde_json::Value {
        match method {
            "initialize" => match self.machine.initialize(params, env!("CARGO_PKG_VERSION")) {
                Ok(result) => kiln_fleet_core::acp::jsonrpc_result(id, result),
                Err((code, msg)) => kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
            },
            "ping" => kiln_fleet_core::acp::jsonrpc_result(id, serde_json::json!({})),
            "authenticate" => match self.machine.authenticate(params) {
                Ok(result) => kiln_fleet_core::acp::jsonrpc_result(id, result),
                Err((code, msg)) => kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
            },
            "session/new" => self.handle_session_new(id, params, outbound),
            "session/load" => self.handle_session_load(id, params, outbound),
            "session/list" => match self.machine.list_sessions(params) {
                Ok(result) => kiln_fleet_core::acp::jsonrpc_result(id, result),
                Err((code, msg)) => kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
            },
            "session/set_mode" => self.handle_set_mode(id, params, outbound),
            "session/set_config_option" => self.handle_set_config_option(id, params, outbound),
            "session/prompt" => self.handle_prompt(id, params, outbound),
            _ => kiln_fleet_core::acp::jsonrpc_error(
                id,
                kiln_fleet_core::acp::ACP_ERR_METHOD_NOT_FOUND,
                "method not found",
            ),
        }
    }

    fn handle_session_new(
        &mut self,
        id: &serde_json::Value,
        params: &serde_json::Value,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> serde_json::Value {
        match self.machine.new_session(params) {
            Ok((session_id, result)) => {
                let cmds_update = kiln_fleet_core::acp::AcpSessionUpdate::AvailableCommandsUpdate {
                    available_commands: kiln_fleet_core::acp::available_commands(),
                };
                outbound.extend([kiln_fleet_core::acp::session_update_notification(
                    &session_id,
                    &cmds_update,
                )]);
                kiln_fleet_core::acp::jsonrpc_result(id, result)
            }
            Err((code, msg)) => kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
        }
    }

    fn handle_session_load(
        &mut self,
        id: &serde_json::Value,
        params: &serde_json::Value,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> serde_json::Value {
        match self.machine.load_session(params) {
            Ok((session_id, history, result)) => {
                for update in history {
                    outbound.extend([kiln_fleet_core::acp::session_update_notification(
                        &session_id,
                        &update,
                    )]);
                }
                let cmds_update = kiln_fleet_core::acp::AcpSessionUpdate::AvailableCommandsUpdate {
                    available_commands: kiln_fleet_core::acp::available_commands(),
                };
                outbound.extend([kiln_fleet_core::acp::session_update_notification(
                    &session_id,
                    &cmds_update,
                )]);
                kiln_fleet_core::acp::jsonrpc_result(id, result)
            }
            Err((code, msg)) => kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
        }
    }

    fn handle_set_mode(
        &mut self,
        id: &serde_json::Value,
        params: &serde_json::Value,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> serde_json::Value {
        match self.machine.set_mode(params) {
            Ok((session_id, mode)) => {
                outbound.extend([kiln_fleet_core::acp::session_update_notification(
                    &session_id,
                    &kiln_fleet_core::acp::AcpSessionUpdate::CurrentModeUpdate {
                        current_mode_id: mode,
                    },
                )]);
                kiln_fleet_core::acp::jsonrpc_result(id, serde_json::json!({}))
            }
            Err((code, msg)) => kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
        }
    }

    fn handle_set_config_option(
        &mut self,
        id: &serde_json::Value,
        params: &serde_json::Value,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) -> serde_json::Value {
        match self.machine.set_config_option(params) {
            Ok((session_id, result)) => {
                if let Some(options) = result.get("configOptions") {
                    outbound.extend([kiln_fleet_core::acp::session_update_notification(
                        &session_id,
                        &kiln_fleet_core::acp::AcpSessionUpdate::ConfigOptionUpdate {
                            config_options: options.clone(),
                        },
                    )]);
                }
                kiln_fleet_core::acp::jsonrpc_result(id, result)
            }
            Err((code, msg)) => kiln_fleet_core::acp::jsonrpc_error(id, code, &msg),
        }
    }

    pub(super) fn emit_update(
        &mut self,
        session_id: &str,
        update: kiln_fleet_core::acp::AcpSessionUpdate,
        outbound: &mut impl std::iter::Extend<serde_json::Value>,
    ) {
        outbound.extend([kiln_fleet_core::acp::session_update_notification(
            session_id, &update,
        )]);
        if let Some(session) = self.machine.sessions.get_mut(session_id) {
            session.push_history(update);
        }
    }
}
