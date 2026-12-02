use alloc::string::ToString;

/// One active ACP session managed by [`super::two::AcpServerMachine`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcpSession {
    pub id: alloc::string::String,
    pub cwd: alloc::string::String,
    pub mode: super::super::AcpMode,
    pub config: super::super::AcpSessionConfig,
    pub mcp_servers: alloc::vec::Vec<serde_json::Value>,
    pub cancelled: bool,
    pub always_allowed_tools: alloc::collections::BTreeSet<alloc::string::String>,
    pub always_rejected_tools: alloc::collections::BTreeSet<alloc::string::String>,
    pub history: alloc::vec::Vec<super::super::AcpSessionUpdate>,
    pub next_tool_seq: u64,
}

impl AcpSession {
    /// Allocate the next deterministic `toolCallId` for this session.
    pub fn next_tool_call_id(&mut self) -> alloc::string::String {
        self.next_tool_seq = self.next_tool_seq.saturating_add(1);
        alloc::format!("{}-tc-{}", self.id, self.next_tool_seq)
    }

    /// Record a `session/update` into the bounded replay history.
    pub fn push_history(&mut self, update: super::super::AcpSessionUpdate) {
        if self.history.len() >= super::super::MAX_ACP_HISTORY_UPDATES {
            self.history.remove(0);
        }
        self.history.push(update);
    }

    /// Build the ACP `modes` object for `session/new` / `session/load`.
    #[must_use]
    pub fn modes_payload(&self) -> serde_json::Value {
        let available: alloc::vec::Vec<serde_json::Value> = super::super::AcpMode::ALL
            .iter()
            .map(|mode| {
                serde_json::json!({
                    "id": mode.as_str(),
                    "name": mode.name(),
                    "description": mode.description(),
                })
            })
            .collect();
        serde_json::json!({
            "currentModeId": self.mode.as_str(),
            "availableModes": available,
        })
    }

    /// Evaluate whether `spec` may execute in this session.
    #[must_use]
    pub fn authorize_rpc(
        &self,
        spec: &crate::rpc_registry::FleetRpcSpec,
        tool_name: &str,
        require_write_permission: bool,
    ) -> super::super::AcpPermissionDecision {
        if spec.access == crate::rpc_registry::AccessTier::PublicRead {
            return super::super::AcpPermissionDecision::Allow;
        }
        if self.mode == super::super::AcpMode::ReadOnly {
            return super::super::AcpPermissionDecision::Refuse {
                reason: alloc::format!(
                    "session is in `read-only` mode; write RPC `{tool_name}` ({} {}) is refused. Switch modes with `/mode fleet-ops`.",
                    spec.method.as_str(),
                    spec.path
                ),
            };
        }
        if self.always_rejected_tools.contains(tool_name) {
            return super::super::AcpPermissionDecision::Refuse {
                reason: alloc::format!(
                    "tool `{tool_name}` was permanently rejected for this ACP session"
                ),
            };
        }
        if self.always_allowed_tools.contains(tool_name) || !require_write_permission {
            return super::super::AcpPermissionDecision::Allow;
        }
        super::super::AcpPermissionDecision::RequestPermission {
            tool_name: tool_name.to_string(),
            title: alloc::format!("{} {} ({tool_name})", spec.method.as_str(), spec.path),
            kind: super::super::tool_kind_for_rpc(spec),
            access: spec.access,
        }
    }

    /// Record a user/client permission outcome for `tool_name`.
    pub fn record_permission_choice(
        &mut self,
        tool_name: &str,
        kind: super::super::AcpPermissionOptionKind,
    ) {
        match kind {
            super::super::AcpPermissionOptionKind::AllowAlways => {
                self.always_rejected_tools.remove(tool_name);
                self.always_allowed_tools.insert(tool_name.to_string());
            }
            super::super::AcpPermissionOptionKind::RejectAlways => {
                self.always_allowed_tools.remove(tool_name);
                self.always_rejected_tools.insert(tool_name.to_string());
            }
            super::super::AcpPermissionOptionKind::AllowOnce
            | super::super::AcpPermissionOptionKind::RejectOnce => {}
        }
    }
}

/// Validate that `requested` is an absolute path strictly confined inside `workspace_root`
/// with no `..` traversal segments or control characters.
///
/// # Errors
/// Returns a diagnostic when the path escapes `workspace_root` or is malformed.
pub fn validate_confined_path(
    workspace_root: &str,
    requested: &str,
) -> Result<(), alloc::string::String> {
    super::super::validate_abs_path(requested, "path")?;
    let root = workspace_root.trim_end_matches('/');
    if root.is_empty() || requested == root {
        return Ok(());
    }
    let Some(rest) = requested.strip_prefix(root) else {
        return Err(alloc::format!(
            "path `{requested}` escapes workspace root `{root}`"
        ));
    };
    if !rest.starts_with('/') {
        return Err(alloc::format!(
            "path `{requested}` escapes workspace root `{root}`"
        ));
    }
    Ok(())
}

pub(super) fn extract_session_id<'a>(
    params: &'a serde_json::Value,
    method: &str,
) -> Result<&'a str, (i64, alloc::string::String)> {
    let id = params
        .get("sessionId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| {
            (
                super::super::ACP_ERR_INVALID_PARAMS,
                alloc::format!("{method} requires string sessionId"),
            )
        })?;
    if id.is_empty()
        || id.len() > super::super::MAX_ACP_SESSION_ID_BYTES
        || id.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err((
            super::super::ACP_ERR_INVALID_PARAMS,
            alloc::format!("{method} sessionId is malformed"),
        ));
    }
    Ok(id)
}

pub(super) fn deterministic_session_id(cwd: &str, seq: u64) -> alloc::string::String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln-acp-session-v1\0");
    hasher.update(&seq.to_be_bytes());
    hasher.update(cwd.as_bytes());
    let hex = hasher.finalize().to_hex();
    let short = hex.as_str().get(..16).unwrap_or(hex.as_str());
    alloc::format!("acp-sess-{short}")
}
