//! Thin stdio ACP v1 client driver for controlling external coding agents.

use std::io::{BufRead, Write};

const MAX_TURN_FRAMES: usize = 4_096;

/// Result of one outbound `session/prompt` turn driven by [`AcpClient`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcpPromptTranscript {
    pub stop_reason: String,
    pub updates: Vec<serde_json::Value>,
    pub agent_text: String,
}

/// Thin stdio ACP v1 client enforcing workspace-root confinement on `fs/*` callbacks.
pub struct AcpClient<R: BufRead, W: Write> {
    pub(super) machine: kiln_fleet_core::acp::AcpClientMachine,
    reader: R,
    writer: W,
    child: Option<std::process::Child>,
    pub(super) should_auto_approve_permissions: bool,
}

impl<R: BufRead, W: Write> std::fmt::Debug for AcpClient<R, W> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpClient")
            .field("machine", &self.machine)
            .field("has_child", &self.child.is_some())
            .field(
                "auto_approve_permissions",
                &self.should_auto_approve_permissions,
            )
            .finish_non_exhaustive()
    }
}

impl AcpClient<std::io::BufReader<std::process::ChildStdout>, std::process::ChildStdin> {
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
        let machine = kiln_fleet_core::acp::AcpClientMachine::new(workspace_root, allow_writes)?;
        let mut child = std::process::Command::new(program)
            .args(args)
            .current_dir(workspace_root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit())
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
            reader: std::io::BufReader::new(stdout),
            writer: stdin,
            child: Some(child),
            should_auto_approve_permissions: false,
        })
    }
}

impl<R: BufRead, W: Write> Drop for AcpClient<R, W> {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            if child.kill().is_err() {
                // Child already exited before drop.
            }
            if child.wait().is_err() {
                // Reaping failed or process already waited.
            }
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
        let machine = kiln_fleet_core::acp::AcpClientMachine::new(workspace_root, allow_writes)?;
        Ok(Self {
            machine,
            reader,
            writer,
            child: None,
            should_auto_approve_permissions: false,
        })
    }

    /// Configure whether `session/request_permission` callbacks auto-approve (`allow_once`) or reject (`reject_once`).
    #[must_use]
    pub const fn with_auto_approve_permissions(mut self, allow: bool) -> Self {
        self.should_auto_approve_permissions = allow;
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
    pub fn new_session(&mut self, mcp_servers: Vec<serde_json::Value>) -> Result<String, String> {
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
            .and_then(serde_json::Value::as_str)
            .unwrap_or("end_turn")
            .to_owned();
        let mut agent_chunks = Vec::with_capacity(updates.len());
        for update in &updates {
            if update
                .get("sessionUpdate")
                .and_then(serde_json::Value::as_str)
                == Some("agent_message_chunk")
                && let Some(chunk) = update
                    .pointer("/content/text")
                    .and_then(serde_json::Value::as_str)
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

    fn send_frame(&mut self, frame: &serde_json::Value) -> Result<(), String> {
        writeln!(self.writer, "{frame}").map_err(|err| format!("ACP write failed: {err}"))?;
        self.writer
            .flush()
            .map_err(|err| format!("ACP flush failed: {err}"))
    }

    fn wait_for_response(
        &mut self,
        expected_id: u64,
    ) -> Result<(serde_json::Value, Vec<serde_json::Value>), String> {
        let mut updates = Vec::with_capacity(MAX_TURN_FRAMES);
        let mut line = String::new();
        for _ in 0..MAX_TURN_FRAMES {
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
            let frame: serde_json::Value = serde_json::from_str(trimmed)
                .map_err(|err| format!("ACP agent emitted invalid JSON: {err}"))?;

            if frame.get("method").is_none()
                && frame.get("id").and_then(serde_json::Value::as_u64) == Some(expected_id)
            {
                if let Some(error) = frame.get("error") {
                    return Err(format!("ACP error response: {error}"));
                }
                let result = frame
                    .get("result")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                return Ok((result, updates));
            }

            if let Some(method) = frame.get("method").and_then(serde_json::Value::as_str) {
                let params = frame
                    .get("params")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                if let Some(cb_id) = frame.get("id") {
                    let reply = super::callback::execute(
                        &self.machine,
                        self.should_auto_approve_permissions,
                        cb_id,
                        method,
                        &params,
                    );
                    self.send_frame(&reply)?;
                } else if method == "session/update"
                    && let Some(update) = params.get("update")
                    && updates.len() < MAX_TURN_FRAMES
                {
                    updates.push(update.clone());
                }
            }
        }
        Err("ACP agent exceeded maximum frames in one turn".to_owned())
    }
}
