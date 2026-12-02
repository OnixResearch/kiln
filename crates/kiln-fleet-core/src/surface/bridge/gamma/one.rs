use alloc::string::ToString;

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
        path: alloc::string::String,
        line: Option<u32>,
        limit: Option<u32>,
    },
    WriteTextFile {
        path: alloc::string::String,
        content: alloc::string::String,
    },
    RequestPermission {
        session_id: alloc::string::String,
        tool_call_id: alloc::string::String,
        title: alloc::string::String,
        options: alloc::vec::Vec<super::super::AcpPermissionOption>,
    },
    Reject {
        code: i64,
        message: alloc::string::String,
    },
}

/// Pure client-side ACP v1 state machine with workspace-root confinement.
#[derive(Clone, Debug)]
pub struct AcpClientMachine {
    pub state: AcpClientState,
    pub workspace_root: alloc::string::String,
    pub allow_writes: bool,
    pub session_id: Option<alloc::string::String>,
    pub negotiated_version: Option<u32>,
    next_id: u64,
}

impl AcpClientMachine {
    /// Create a new ACP client state machine confined to `workspace_root`.
    ///
    /// # Errors
    /// Rejects non-absolute or malformed workspace roots.
    pub fn new(workspace_root: &str, allow_writes: bool) -> Result<Self, alloc::string::String> {
        super::super::validate_abs_path(workspace_root, "workspace_root")?;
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
    pub fn build_initialize(&mut self, version: &str) -> (u64, serde_json::Value) {
        let id = self.alloc_id();
        self.state = AcpClientState::Initializing;
        let frame = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": super::super::ACP_PROTOCOL_VERSION,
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
    pub fn handle_initialize_result(
        &mut self,
        result: &serde_json::Value,
    ) -> Result<u32, alloc::string::String> {
        let ver = result
            .get("protocolVersion")
            .and_then(serde_json::Value::as_u64)
            .and_then(|val| u32::try_from(val).ok())
            .filter(|val| *val >= 1 && *val <= super::super::ACP_PROTOCOL_VERSION)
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
    pub fn build_session_new(
        &mut self,
        mcp_servers: alloc::vec::Vec<serde_json::Value>,
    ) -> Result<(u64, serde_json::Value), alloc::string::String> {
        if self.state != AcpClientState::Ready && self.state != AcpClientState::SessionActive {
            return Err("ACP client must be initialized before session/new".to_string());
        }
        let id = self.alloc_id();
        let cwd = if self.workspace_root.is_empty() {
            "/"
        } else {
            self.workspace_root.as_str()
        };
        let frame = serde_json::json!({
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
    pub fn handle_session_new_result(
        &mut self,
        result: &serde_json::Value,
    ) -> Result<alloc::string::String, alloc::string::String> {
        let session_id = result
            .get("sessionId")
            .and_then(serde_json::Value::as_str)
            .filter(|sid| !sid.is_empty() && sid.len() <= super::super::MAX_ACP_SESSION_ID_BYTES)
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
    pub fn build_prompt(
        &mut self,
        text: &str,
    ) -> Result<(u64, serde_json::Value), alloc::string::String> {
        if self.state != AcpClientState::SessionActive {
            return Err("ACP client has no active session for session/prompt".to_string());
        }
        let Some(session_id) = self.session_id.clone() else {
            return Err("ACP client missing session_id".to_string());
        };
        if text.is_empty() || text.len() > super::super::MAX_ACP_PROMPT_TEXT_BYTES {
            return Err("prompt text is empty or exceeds bound".to_string());
        }
        let id = self.alloc_id();
        self.state = AcpClientState::Prompting;
        let frame = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "session/prompt",
            "params": {
                "sessionId": session_id,
                "prompt": [super::super::AcpContentBlock::text(text)],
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
    pub fn build_cancel(&self) -> Option<serde_json::Value> {
        let session_id = self.session_id.as_ref()?;
        Some(serde_json::json!({
            "jsonrpc": "2.0",
            "method": "session/cancel",
            "params": { "sessionId": session_id }
        }))
    }
}
