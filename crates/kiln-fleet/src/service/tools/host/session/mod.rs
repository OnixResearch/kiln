//! JSON-RPC 2.0 stdio session state and protocol method dispatch.

mod digest;
mod invoke;

use std::io::BufRead;
use std::io::Write;

/// One MCP session.
#[derive(Debug)]
pub struct McpServer {
    pub(super) client: crate::client::ApiClient,
    /// `--tool`, which overrides the client-derived identity.
    tool: Option<String>,
    client_tool: Option<String>,
    log_level: String,
    pub(super) tracker: super::cadence::ClaimTracker,
}

impl Drop for McpServer {
    fn drop(&mut self) {
        self.tracker.shutdown();
    }
}

impl McpServer {
    /// Composite and rollout-planning MCP tools exposed alongside the 1:1 `FLEET_RPC_REGISTRY` tools.
    pub const COMPOSITE_TOOLS: &'static [&'static str] = &[
        "kiln_status",
        "kiln_fence",
        "kiln_speculative_plan",
        "kiln_canary_plan",
        "kiln_watchdog_probe",
        "kiln_watchdog_probes",
    ];

    #[must_use]
    pub fn new(client: crate::client::ApiClient, tool: Option<String>) -> Self {
        Self {
            client,
            tool,
            client_tool: None,
            log_level: "info".to_owned(),
            tracker: super::cadence::ClaimTracker::new(),
        }
    }

    /// Return the full 117-tool MCP `2025-06-18` tool catalog (shared with ACP).
    #[must_use]
    pub fn list_tools() -> serde_json::Value {
        super::catalog::all_entries()
    }

    /// Invoke any registered Kiln MCP tool directly (reused by `AcpServer` for 100% parity).
    ///
    /// # Errors
    /// Returns a validation error if the tool name or arguments are invalid.
    pub fn invoke_tool(
        &mut self,
        name: &str,
        arguments: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.run_call(&serde_json::json!({ "name": name, "arguments": arguments }))
    }

    /// Configure the background claim heartbeat wake interval (primarily for tests).
    #[must_use]
    pub fn with_heartbeat_interval(mut self, interval: std::time::Duration) -> Self {
        self.tracker.set_heartbeat_interval(interval);
        self
    }

    /// Configure a custom clock source for claim renewal scheduling (primarily for tests).
    #[must_use]
    pub fn with_clock(mut self, clock: std::sync::Arc<dyn Fn() -> u64 + Send + Sync>) -> Self {
        self.tracker.set_clock(clock);
        self
    }

    /// Return the latest auto-tracked fence for `claim_id`, if currently tracked.
    #[must_use]
    pub fn tracked_fence(&self, claim_id: &str) -> Option<u64> {
        self.tracker.tracked_fence(claim_id)
    }

    /// The holder tool used for claims.
    #[must_use]
    pub fn tool(&self) -> String {
        self.tool
            .clone()
            .or_else(|| self.client_tool.clone())
            .unwrap_or_else(|| super::FALLBACK_TOOL.to_owned())
    }

    /// Serve until stdin closes.
    ///
    /// # Errors
    /// Returns an I/O diagnostic.
    pub fn run(&mut self, input: impl BufRead, mut output: impl Write) -> Result<(), String> {
        for line in input.split(b'\n') {
            let line = line.map_err(|error| error.to_string())?;
            let reply = self.decode_frame(&line);
            if let Some(reply) = reply {
                writeln!(output, "{reply}").map_err(|error| error.to_string())?;
                output.flush().map_err(|error| error.to_string())?;
            }
        }
        Ok(())
    }

    fn decode_frame(&mut self, line: &[u8]) -> Option<String> {
        if line.len() > super::MAX_LINE_BYTES {
            return Some(super::codec::error_reply(
                &serde_json::Value::Null,
                super::INVALID_REQUEST,
                "message exceeds its bound",
            ));
        }
        match std::str::from_utf8(line) {
            Ok(text) if text.trim().is_empty() => None,
            Ok(text) => self.handle_line(text),
            Err(_) => Some(super::codec::error_reply(
                &serde_json::Value::Null,
                super::PARSE_ERROR,
                "message is not UTF-8",
            )),
        }
    }

    /// Handle one message; notifications return `None`.
    #[must_use]
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            return Some(super::codec::error_reply(
                &serde_json::Value::Null,
                super::PARSE_ERROR,
                "message is not JSON",
            ));
        };
        // MCP 2025-06-18 removes JSON-RPC batching; reject batch arrays explicitly.
        if !message.is_object() {
            return Some(super::codec::error_reply(
                &serde_json::Value::Null,
                super::INVALID_REQUEST,
                "MCP 2025-06-18 requires a single JSON-RPC object (batching is not supported)",
            ));
        }
        let id = message.get("id").cloned();
        let Some(method) = message.get("method").and_then(serde_json::Value::as_str) else {
            return id.map(|id| {
                super::codec::error_reply(&id, super::INVALID_REQUEST, "missing method")
            });
        };
        let params = message
            .get("params")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let id = id?;
        Some(self.dispatch_method(&id, method, &params))
    }

    fn dispatch_method(
        &mut self,
        id: &serde_json::Value,
        method: &str,
        params: &serde_json::Value,
    ) -> String {
        match method {
            "initialize" => self.handle_initialize(id, params),
            "ping" => super::codec::result_reply(id, serde_json::json!({})),
            "tools/list" => super::codec::result_reply(
                id,
                serde_json::json!({ "tools": super::catalog::all_entries() }),
            ),
            "tools/call" => reply_or_invalid_params(id, self.run_call(params)),
            "resources/list" => super::codec::result_reply(
                id,
                serde_json::json!({ "resources": crate::service::tools::addon::all_resources() }),
            ),
            "resources/templates/list" => super::codec::result_reply(
                id,
                serde_json::json!({
                    "resourceTemplates": crate::service::tools::addon::resource_templates()
                }),
            ),
            "resources/read" => reply_or_invalid_params(id, self.read_resource(params)),
            "prompts/list" => super::codec::result_reply(
                id,
                serde_json::json!({ "prompts": crate::service::tools::addon::prompts() }),
            ),
            "prompts/get" => {
                reply_or_invalid_params(id, crate::service::tools::addon::get_prompt(params))
            }
            "logging/setLevel" => self.handle_set_level(id, params),
            "completion/complete" => {
                reply_or_invalid_params(id, crate::service::tools::addon::complete(params))
            }
            _ => super::codec::error_reply(id, super::METHOD_NOT_FOUND, "method not found"),
        }
    }

    fn handle_initialize(&mut self, id: &serde_json::Value, params: &serde_json::Value) -> String {
        self.client_tool = params
            .pointer("/clientInfo/name")
            .and_then(serde_json::Value::as_str)
            .map(super::codec::tool_for_client);
        let untrusted = super::UNTRUSTED;
        super::codec::result_reply(
            id,
            serde_json::json!({
                "protocolVersion": super::PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false },
                    "prompts": { "listChanged": false },
                    "logging": {},
                    "completions": {}
                },
                "serverInfo": {
                    "name": super::SERVER_NAME,
                    "title": "Kiln Factory Control Plane (100% Fleet RPC MCP)",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": format!(
                    "Kiln Factory control plane: 117/117 Fleet RPCs covering claims, work, attempts, handoffs, decisions, swarms, Cairn lifecycle, Slurm DAG execution, merge train, placement, machines, and terminals. {untrusted}"
                ),
            }),
        )
    }

    fn handle_set_level(&mut self, id: &serde_json::Value, params: &serde_json::Value) -> String {
        let Some(level) = params.get("level").and_then(serde_json::Value::as_str) else {
            return super::codec::error_reply(
                id,
                super::INVALID_PARAMS,
                "logging/setLevel needs a string level",
            );
        };
        if !crate::service::tools::addon::is_valid_log_level(level) {
            return super::codec::error_reply(
                id,
                super::INVALID_PARAMS,
                "invalid RFC 5424 log level",
            );
        }
        self.log_level = level.to_owned();
        super::codec::result_reply(id, serde_json::json!({}))
    }
}

fn reply_or_invalid_params(
    id: &serde_json::Value,
    outcome: Result<serde_json::Value, String>,
) -> String {
    match outcome {
        Ok(result) => super::codec::result_reply(id, result),
        Err(message) => super::codec::error_reply(id, super::INVALID_PARAMS, &message),
    }
}
