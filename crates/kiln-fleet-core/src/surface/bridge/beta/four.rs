use alloc::string::ToString;

/// Parsed intent produced by [`parse_acp_prompt`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcpPromptAction {
    Help,
    ListTools {
        filter: Option<alloc::string::String>,
    },
    SetMode(super::super::AcpMode),
    InvokeRpc {
        tool_name: alloc::string::String,
        arguments: serde_json::Value,
        title: alloc::string::String,
    },
    Unrecognized {
        input: alloc::string::String,
    },
}

/// Parse an ACP prompt string into a deterministic [`AcpPromptAction`].
#[must_use]
pub fn parse_acp_prompt(input: &str, config: &super::super::AcpSessionConfig) -> AcpPromptAction {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "/help" || trimmed.eq_ignore_ascii_case("help") {
        return AcpPromptAction::Help;
    }

    if let Some(action) = try_parse_json_prompt(trimmed) {
        return action;
    }

    if let Some(rest) = trimmed.strip_prefix('/') {
        let (cmd, tail) = match rest.split_once(char::is_whitespace) {
            Some((head, body)) => (head.trim(), body.trim()),
            None => (rest.trim(), ""),
        };
        return super::five::parse_slash_command(cmd, tail, config);
    }

    route_natural_prompt(trimmed, config)
}

fn try_parse_json_prompt(trimmed: &str) -> Option<AcpPromptAction> {
    if !trimmed.starts_with('{') {
        return None;
    }
    let serde_json::Value::Object(map) = serde_json::from_str::<serde_json::Value>(trimmed).ok()?
    else {
        return None;
    };
    let tool = map
        .get("tool")
        .or_else(|| map.get("name"))
        .and_then(serde_json::Value::as_str)?;
    let spec = crate::rpc_registry::lookup_mcp_tool(tool)?;
    let arguments = match map.get("arguments") {
        Some(value) => value.clone(),
        None => serde_json::json!({}),
    };
    Some(AcpPromptAction::InvokeRpc {
        tool_name: tool.to_string(),
        arguments,
        title: alloc::format!("{} {}", spec.method.as_str(), spec.path),
    })
}

fn route_natural_prompt(trimmed: &str, config: &super::super::AcpSessionConfig) -> AcpPromptAction {
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("sync") && lower.contains("cairn") {
        return invoke_spec("kiln_projects_sync_cairns", serde_json::json!({}));
    }
    if lower.contains("slurm") && (lower.contains("dag") || lower.contains("cairn")) {
        return invoke_spec(
            "kiln_slurm_cairn_dag_launch",
            serde_json::json!({
                "repository": config.repository,
                "agent_kind": config.agent_kind,
                "partition": config.partition,
                "dry_run": config.dry_run,
            }),
        );
    }
    if lower.contains("merge train") || lower.contains("merge queue") {
        return invoke_spec("kiln_merge_train_status", serde_json::json!({}));
    }
    if lower.contains("slurm") {
        return invoke_spec("kiln_slurm_status", serde_json::json!({}));
    }
    if lower.contains("claim") {
        return invoke_spec("kiln_claims", serde_json::json!({}));
    }
    if lower.contains("cairn") {
        return invoke_spec(
            "kiln_cairn_changes",
            serde_json::json!({ "repository": config.repository }),
        );
    }
    if lower.contains("swarm") {
        return invoke_spec("kiln_swarms", serde_json::json!({}));
    }
    if lower.contains("machine") || lower.contains("host") || lower.contains("drift") {
        return invoke_spec("kiln_drift", serde_json::json!({}));
    }
    if lower.contains("project") {
        return invoke_spec("kiln_projects", serde_json::json!({}));
    }
    if lower.contains("work") || lower.contains("queue") {
        return invoke_spec("kiln_work", serde_json::json!({}));
    }
    if lower.contains("status") || lower.contains("snapshot") || lower.contains("health") {
        return invoke_spec("kiln_snapshot", serde_json::json!({}));
    }

    AcpPromptAction::Unrecognized {
        input: trimmed.to_string(),
    }
}

pub(super) fn invoke_spec(tool_name: &str, arguments: serde_json::Value) -> AcpPromptAction {
    let title = crate::rpc_registry::lookup_mcp_tool(tool_name).map_or_else(
        || tool_name.to_string(),
        |spec| alloc::format!("{} {}", spec.method.as_str(), spec.path),
    );
    AcpPromptAction::InvokeRpc {
        tool_name: tool_name.to_string(),
        arguments,
        title,
    }
}

/// Format a human-readable filtered listing of all registered Kiln MCP/ACP tools.
#[must_use]
pub fn format_tools_catalog(filter: Option<&str>) -> alloc::string::String {
    let needle = filter.map(str::to_ascii_lowercase);
    let lines: alloc::vec::Vec<alloc::string::String> = crate::rpc_registry::FLEET_RPC_REGISTRY
        .iter()
        .filter_map(|spec| format_catalog_entry(spec, needle.as_deref()))
        .collect();
    alloc::format!(
        "Kiln ACP/MCP RPC catalog ({} / {} tools):\n{}",
        lines.len(),
        crate::rpc_registry::FLEET_RPC_REGISTRY.len(),
        lines.join("\n")
    )
}

fn format_catalog_entry(
    spec: &crate::rpc_registry::FleetRpcSpec,
    needle: Option<&str>,
) -> Option<alloc::string::String> {
    let tool = spec.mcp_tool?;
    if let Some(query) = needle
        && !tool.to_ascii_lowercase().contains(query)
        && !spec.path.to_ascii_lowercase().contains(query)
    {
        return None;
    }
    Some(alloc::format!(
        "- `{tool}` ({} {}, {:?})",
        spec.method.as_str(),
        spec.path,
        spec.access
    ))
}

/// Build a JSON-RPC 2.0 `session/update` notification value.
#[must_use]
pub fn session_update_notification(
    session_id: &str,
    update: &super::super::AcpSessionUpdate,
) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": update,
        }
    })
}

/// Build a JSON-RPC 2.0 success response.
#[must_use]
pub fn jsonrpc_result(id: &serde_json::Value, result: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Build a JSON-RPC 2.0 error response.
#[must_use]
pub fn jsonrpc_error(id: &serde_json::Value, code: i64, message: &str) -> serde_json::Value {
    serde_json::json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}
