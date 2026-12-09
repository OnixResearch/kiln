//! Protocol handshake, catalog parity, resources, prompts, logging, and completion tests.

#[test]
fn client_names_map_to_holder_labels() {
    for (name, holder) in [
        ("claude-code", "claude-code"),
        ("Claude Desktop", "claude-code"),
        ("codex-mcp-client", "codex"),
        ("omp", "omp"),
        ("pi", "omp"),
        ("oh-my-pi", "omp"),
        ("Antigravity", "antigravity"),
        ("agy", "antigravity"),
        ("gemini-cli", "antigravity"),
        ("Zed Editor!", "zed-editor"),
        ("compiler", "compiler"),
        ("///", super::super::FALLBACK_TOOL),
    ] {
        assert_eq!(super::super::tool_for_client(name), holder, "{name}");
    }
}

#[test]
fn catalog_matches_rpc_registry_and_marks_untrusted_data() {
    let listed = super::super::McpServer::list_tools();
    let Some(entries) = listed.as_array() else {
        assert!(listed.is_array(), "list_tools() must return a JSON array");
        return;
    };
    let names: std::collections::BTreeSet<&str> = entries
        .iter()
        .filter_map(|entry| entry.get("name").and_then(serde_json::Value::as_str))
        .collect();
    let expected_total =
        kiln_fleet_core::routes::FleetRpcId::COUNT + super::super::McpServer::COMPOSITE_TOOLS.len();
    assert_eq!(
        entries.len(),
        expected_total,
        "MCP must expose 100% of registered FleetRpcId routes plus composite tools"
    );
    assert_eq!(
        names.len(),
        expected_total,
        "MCP tool names must all be unique"
    );
    for composite in super::super::McpServer::COMPOSITE_TOOLS {
        assert!(
            names.contains(composite),
            "composite MCP tool `{composite}` missing from McpServer::list_tools()"
        );
    }
    for entry in entries {
        let desc = entry
            .get("description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        assert!(
            desc.contains("untrusted data"),
            "missing untrusted data warning on {entry}"
        );
        assert!(
            entry
                .get("annotations")
                .is_some_and(serde_json::Value::is_object),
            "missing MCP 2025-06-18 annotations on {entry}"
        );
    }
    for spec in kiln_fleet_core::rpc_registry::FLEET_RPC_REGISTRY {
        assert!(
            spec.mcp_tool.is_some(),
            "FLEET_RPC_REGISTRY route `{}` is missing mcp_tool",
            spec.id
        );
        if let Some(mcp_name) = spec.mcp_tool {
            assert!(
                names.contains(&mcp_name),
                "FLEET_RPC_REGISTRY mcp tool {mcp_name} missing from mcp::tools()"
            );
        }
    }
}

#[test]
fn mcp_2025_06_18_capabilities_and_batch_rejection() -> Result<(), Box<dyn std::error::Error>> {
    let client = crate::client::ApiClient::new("http://127.0.0.1:1")?;
    let mut server = super::super::McpServer::new(client, None);

    // Batch arrays must be rejected per MCP 2025-06-18.
    let batch = server.handle_line(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#);
    let parsed_batch: serde_json::Value = serde_json::from_str(batch.as_deref().unwrap_or(""))?;
    assert_eq!(
        parsed_batch.pointer("/error/code"),
        Some(&serde_json::json!(super::super::INVALID_REQUEST))
    );

    // Initialize advertises all 5 capabilities.
    let init_reply = server
        .handle_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"antigravity"}}}"#,
        )
        .ok_or("missing init reply")?;
    let init: serde_json::Value = serde_json::from_str(&init_reply)?;
    assert_eq!(
        init.pointer("/result/protocolVersion"),
        Some(&serde_json::json!(super::super::PROTOCOL_VERSION))
    );
    assert!(init.pointer("/result/capabilities/tools").is_some());
    assert!(init.pointer("/result/capabilities/resources").is_some());
    assert!(init.pointer("/result/capabilities/prompts").is_some());
    assert!(init.pointer("/result/capabilities/logging").is_some());
    assert!(init.pointer("/result/capabilities/completions").is_some());

    let res_list: serde_json::Value = serde_json::from_str(
        &server
            .handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"resources/list"}"#)
            .ok_or("missing res list")?,
    )?;
    assert_eq!(
        res_list
            .pointer("/result/resources")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(28)
    );

    let tmpl_list: serde_json::Value = serde_json::from_str(
        &server
            .handle_line(r#"{"jsonrpc":"2.0","id":3,"method":"resources/templates/list"}"#)
            .ok_or("missing tmpl list")?,
    )?;
    assert_eq!(
        tmpl_list
            .pointer("/result/resourceTemplates")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(12)
    );
    Ok(())
}

#[test]
fn mcp_2025_06_18_prompts_logging_and_completion() -> Result<(), Box<dyn std::error::Error>> {
    let client = crate::client::ApiClient::new("http://127.0.0.1:1")?;
    let mut server = super::super::McpServer::new(client, None);

    let prompts_list: serde_json::Value = serde_json::from_str(
        &server
            .handle_line(r#"{"jsonrpc":"2.0","id":4,"method":"prompts/list"}"#)
            .ok_or("missing prompts list")?,
    )?;
    assert_eq!(
        prompts_list
            .pointer("/result/prompts")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(8)
    );

    let prompt_get: serde_json::Value = serde_json::from_str(
        &server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":5,"method":"prompts/get","params":{"name":"kiln_cairn_dag_slurm","arguments":{"repository":"onixresearch/kiln","agent_kind":"claude"}}}"#,
            )
            .ok_or("missing prompt get")?,
    )?;
    let rendered = prompt_get
        .pointer("/result/messages/0/content/text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(rendered.contains("kiln_slurm_cairn_dag_launch"));
    assert!(rendered.contains("claude"));

    let log_ok: serde_json::Value = serde_json::from_str(
        &server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":6,"method":"logging/setLevel","params":{"level":"debug"}}"#,
            )
            .ok_or("missing log ok")?,
    )?;
    assert!(log_ok.get("result").is_some());

    let log_bad: serde_json::Value = serde_json::from_str(
        &server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":7,"method":"logging/setLevel","params":{"level":"verbose"}}"#,
            )
            .ok_or("missing log bad")?,
    )?;
    assert_eq!(
        log_bad.pointer("/error/code"),
        Some(&serde_json::json!(super::super::INVALID_PARAMS))
    );

    let comp: serde_json::Value = serde_json::from_str(
        &server
            .handle_line(
                r#"{"jsonrpc":"2.0","id":8,"method":"completion/complete","params":{"argument":{"name":"agent_kind","value":"c"}}}"#,
            )
            .ok_or("missing complete")?,
    )?;
    assert_eq!(
        comp.pointer("/result/completion/values"),
        Some(&serde_json::json!(["claude", "codex"]))
    );
    Ok(())
}
