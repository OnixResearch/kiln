pub(super) fn assert_acp_round_trip(url: &str) -> crate::support::harness::TestResult {
    let mut acp = kiln_fleet::acp::AcpServer::new(
        kiln_fleet::client::ApiClient::new(url)?,
        kiln_fleet_core::acp::AcpMode::FleetOps,
        false,
    );
    let init_acp = acp.handle_line(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"test-client"}}}"#,
    );
    let init_val: serde_json::Value = serde_json::from_str(init_acp.first().ok_or("no acp init")?)?;
    assert_eq!(
        init_val.pointer("/result/protocolVersion"),
        Some(&serde_json::json!(1))
    );
    let new_acp = acp.handle_line(
        r#"{"jsonrpc":"2.0","id":2,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#,
    );
    let new_val: serde_json::Value = serde_json::from_str(new_acp.last().ok_or("no acp new")?)?;
    let acp_sid = crate::support::harness::text(&new_val, "/result/sessionId").to_owned();
    let health_acp = acp.handle_line(
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "session/prompt",
            "params": {
                "sessionId": acp_sid,
                "prompt": [{ "type": "text", "text": "/call kiln_health {}" }]
            }
        })
        .to_string(),
    );
    let last_acp: serde_json::Value =
        serde_json::from_str(health_acp.last().ok_or("no acp prompt")?)?;
    assert_eq!(
        last_acp.pointer("/result/stopReason"),
        Some(&serde_json::json!("end_turn"))
    );
    assert!(
        health_acp
            .iter()
            .any(|frame| frame.contains("\"tool_call_update\"") && frame.contains("\"completed\"")),
        "expected completed ACP tool_call_update in {health_acp:?}"
    );
    Ok(())
}

pub(super) fn assert_mcp_claims_and_errors(
    server: &mut kiln_fleet::mcp::McpServer,
    url: &str,
) -> crate::support::harness::TestResult {
    let claimed = crate::support::harness::mcp_call(
        server,
        4,
        "tools/call",
        serde_json::json!({
            "name": "kiln_claim",
            "arguments": { "scope": "OnixResearch/kiln docs", "purpose": "docs", "session": "/home/x/kiln" }
        }),
    )?;
    assert_eq!(
        claimed.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let payload: serde_json::Value = serde_json::from_str(crate::support::harness::text(
        &claimed,
        "/result/content/0/text",
    ))?;
    assert_eq!(payload.pointer("/status"), Some(&serde_json::json!(201)));
    assert_eq!(
        crate::support::harness::text(&payload, "/response/claim/holder/tool"),
        "claude-code"
    );
    assert_eq!(
        crate::support::harness::text(&payload, "/response/claim/holder/host"),
        crate::support::harness::COORDINATOR
    );
    let conflict = crate::support::harness::mcp_call(
        server,
        5,
        "tools/call",
        serde_json::json!({
            "name": "kiln_claim",
            "arguments": { "scope": "OnixResearch/kiln docs/a", "purpose": "docs", "session": "other" }
        }),
    )?;
    assert_eq!(
        conflict.pointer("/result/isError"),
        Some(&serde_json::json!(true))
    );
    let listed = crate::support::harness::mcp_call(
        server,
        6,
        "tools/call",
        serde_json::json!({ "name": "kiln_claims", "arguments": {} }),
    )?;
    assert!(crate::support::harness::text(&listed, "/result/content/0/text").contains("docs"));
    assert_mcp_reconcile_and_errors(server, url)
}

fn assert_mcp_reconcile_and_errors(
    server: &mut kiln_fleet::mcp::McpServer,
    url: &str,
) -> crate::support::harness::TestResult {
    let reconcile_plan = crate::support::harness::mcp_call(
        server,
        12,
        "tools/call",
        serde_json::json!({ "name": "kiln_reconcile_plan", "arguments": {} }),
    )?;
    assert_eq!(
        reconcile_plan.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let reconcile_payload: serde_json::Value = serde_json::from_str(
        crate::support::harness::text(&reconcile_plan, "/result/content/0/text"),
    )?;
    assert_eq!(
        reconcile_payload.pointer("/status"),
        Some(&serde_json::json!(200))
    );
    assert_eq!(
        reconcile_payload.pointer("/response/dry_run"),
        Some(&serde_json::json!(true))
    );
    let missing = crate::support::harness::mcp_call(
        server,
        7,
        "tools/call",
        serde_json::json!({ "name": "kiln_claim", "arguments": { "scope": "x y" } }),
    )?;
    assert!(missing.get("error").is_some());
    assert!(
        crate::support::harness::mcp_call(server, 8, "nope", serde_json::json!({}))?
            .get("error")
            .is_some()
    );
    let parse_error: serde_json::Value =
        serde_json::from_str(&server.handle_line("{").ok_or("no reply")?)?;
    assert_eq!(
        parse_error.pointer("/error/code"),
        Some(&serde_json::json!(-32_700))
    );
    let explicit = kiln_fleet::mcp::McpServer::new(
        kiln_fleet::client::ApiClient::new(url)?,
        Some("codex".into()),
    );
    assert_eq!(explicit.tool(), "codex");
    Ok(())
}
