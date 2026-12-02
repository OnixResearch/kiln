use alloc::string::ToString;

/// Pure server-side ACP v1 state machine.
#[derive(Clone, Debug)]
pub struct AcpServerMachine {
    pub initialized: bool,
    pub authenticated: bool,
    pub negotiated_version: Option<u32>,
    pub client_capabilities: super::super::AcpClientCapabilities,
    pub client_name: Option<alloc::string::String>,
    pub default_mode: super::super::AcpMode,
    pub require_write_permission: bool,
    pub sessions: alloc::collections::BTreeMap<alloc::string::String, super::one::AcpSession>,
    session_seq: u64,
}

impl Default for AcpServerMachine {
    fn default() -> Self {
        Self::new(super::super::AcpMode::FleetOps, false)
    }
}

impl AcpServerMachine {
    /// Construct a fresh uninitialized ACP server state machine.
    #[must_use]
    pub const fn new(default_mode: super::super::AcpMode, require_write_permission: bool) -> Self {
        Self {
            initialized: false,
            authenticated: true,
            negotiated_version: None,
            client_capabilities: super::super::AcpClientCapabilities {
                fs: super::super::AcpFsCapabilities {
                    read_text_file: false,
                    write_text_file: false,
                },
                terminal: false,
            },
            client_name: None,
            default_mode,
            require_write_permission,
            sessions: alloc::collections::BTreeMap::new(),
            session_seq: 0,
        }
    }

    /// Negotiate ACP `initialize` handshake and return the spec-compliant result payload.
    ///
    /// # Errors
    /// Returns `(code, message)` when `protocolVersion` is missing or invalid (`0`).
    pub fn initialize(
        &mut self,
        params: &serde_json::Value,
        version: &str,
    ) -> Result<serde_json::Value, (i64, alloc::string::String)> {
        let requested_version = params
            .get("protocolVersion")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    "initialize requires integer protocolVersion".to_string(),
                )
            })?;
        if requested_version == 0 {
            return Err((
                super::super::ACP_ERR_INVALID_PARAMS,
                "protocolVersion must be >= 1".to_string(),
            ));
        }
        let capped = requested_version.min(u64::from(super::super::ACP_PROTOCOL_VERSION));
        let negotiated = u32::try_from(capped).map_err(|_| {
            (
                super::super::ACP_ERR_INVALID_PARAMS,
                "protocolVersion out of supported range".to_string(),
            )
        })?;
        if let Some(caps) = params.get("clientCapabilities")
            && let Ok(parsed) =
                serde_json::from_value::<super::super::AcpClientCapabilities>(caps.clone())
        {
            self.client_capabilities = parsed;
        }
        self.client_name = params
            .pointer("/clientInfo/name")
            .and_then(serde_json::Value::as_str)
            .map(ToString::to_string);
        self.negotiated_version = Some(negotiated);
        self.initialized = true;
        Ok(initialize_payload(negotiated, version))
    }

    /// Handle ACP `authenticate`.
    ///
    /// # Errors
    /// Rejects calls before `initialize` or with unknown `methodId`.
    pub fn authenticate(
        &mut self,
        params: &serde_json::Value,
    ) -> Result<serde_json::Value, (i64, alloc::string::String)> {
        self.require_initialized()?;
        let method_id = params
            .get("methodId")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    "authenticate requires string methodId".to_string(),
                )
            })?;
        if method_id != "kiln-bearer-token" {
            return Err((
                super::super::ACP_ERR_INVALID_PARAMS,
                alloc::format!("unsupported auth methodId `{method_id}`"),
            ));
        }
        self.authenticated = true;
        Ok(serde_json::json!({}))
    }

    /// Create a new ACP session (`session/new`).
    ///
    /// # Errors
    /// Rejects calls before `initialize`, invalid `cwd`, or exceeding [`super::super::MAX_ACP_SESSIONS`].
    pub fn new_session(
        &mut self,
        params: &serde_json::Value,
    ) -> Result<(alloc::string::String, serde_json::Value), (i64, alloc::string::String)> {
        self.require_initialized()?;
        if self.sessions.len() >= super::super::MAX_ACP_SESSIONS {
            return Err((
                super::super::ACP_ERR_INTERNAL,
                alloc::format!("session limit ({}) reached", super::super::MAX_ACP_SESSIONS),
            ));
        }
        let cwd = params
            .get("cwd")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                (
                    super::super::ACP_ERR_INVALID_PARAMS,
                    "session/new requires string cwd".to_string(),
                )
            })?;
        super::super::validate_abs_path(cwd, "cwd")
            .map_err(|msg| (super::super::ACP_ERR_INVALID_PARAMS, msg))?;
        let mcp_servers = parse_mcp_servers(params)?;
        self.session_seq = self.session_seq.saturating_add(1);
        let session_id = super::one::deterministic_session_id(cwd, self.session_seq);
        let session = super::one::AcpSession {
            id: session_id.clone(),
            cwd: cwd.to_string(),
            mode: self.default_mode,
            config: super::super::AcpSessionConfig::initial(),
            mcp_servers,
            cancelled: false,
            always_allowed_tools: alloc::collections::BTreeSet::new(),
            always_rejected_tools: alloc::collections::BTreeSet::new(),
            history: alloc::vec::Vec::new(),
            next_tool_seq: 0,
        };
        let payload = serde_json::json!({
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
        params: &serde_json::Value,
    ) -> Result<
        (
            alloc::string::String,
            alloc::vec::Vec<super::super::AcpSessionUpdate>,
            serde_json::Value,
        ),
        (i64, alloc::string::String),
    > {
        self.require_initialized()?;
        let session_id = super::one::extract_session_id(params, "session/load")?;
        if let Some(cwd) = params.get("cwd").and_then(serde_json::Value::as_str) {
            super::super::validate_abs_path(cwd, "cwd")
                .map_err(|msg| (super::super::ACP_ERR_INVALID_PARAMS, msg))?;
        }
        let session = self.sessions.get(session_id).ok_or_else(|| {
            (
                super::super::ACP_ERR_RESOURCE_NOT_FOUND,
                alloc::format!("unknown sessionId `{session_id}`"),
            )
        })?;
        let payload = serde_json::json!({
            "modes": session.modes_payload(),
            "configOptions": session.config.to_acp_options(),
        });
        Ok((session.id.clone(), session.history.clone(), payload))
    }

    pub(super) fn require_initialized(&self) -> Result<(), (i64, alloc::string::String)> {
        if !self.initialized {
            return Err((
                super::super::ACP_ERR_INVALID_REQUEST,
                "ACP session must be initialized before calling session methods".to_string(),
            ));
        }
        Ok(())
    }
}

fn initialize_payload(negotiated: u32, version: &str) -> serde_json::Value {
    serde_json::json!({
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
    })
}

fn parse_mcp_servers(
    params: &serde_json::Value,
) -> Result<alloc::vec::Vec<serde_json::Value>, (i64, alloc::string::String)> {
    match params.get("mcpServers") {
        None | Some(serde_json::Value::Null) => Ok(alloc::vec::Vec::new()),
        Some(serde_json::Value::Array(items)) => Ok(items.clone()),
        Some(
            serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_)
            | serde_json::Value::Object(_),
        ) => Err((
            super::super::ACP_ERR_INVALID_PARAMS,
            "session/new mcpServers must be an array".to_string(),
        )),
    }
}
