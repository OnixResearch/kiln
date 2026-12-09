fn assert_mcp_init(server: &mut kiln_fleet::mcp::McpServer) -> crate::support::harness::TestResult {
    let initialized = crate::support::harness::mcp_call(
        server,
        1,
        "initialize",
        serde_json::json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "claude-code", "version": "1" }
        }),
    )?;
    assert_eq!(
        crate::support::harness::text(&initialized, "/result/serverInfo/name"),
        "kiln-fleet"
    );
    assert_eq!(
        crate::support::harness::text(&initialized, "/result/protocolVersion"),
        "2025-06-18"
    );
    assert_eq!(server.tool(), "claude-code");
    assert!(
        server
            .handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
            .is_none()
    );
    assert!(
        crate::support::harness::mcp_call(server, 2, "ping", serde_json::json!({}))?
            .get("result")
            .is_some()
    );
    Ok(())
}

fn assert_mcp_tools_list(
    server: &mut kiln_fleet::mcp::McpServer,
) -> crate::support::harness::TestResult {
    let tools = crate::support::harness::mcp_call(server, 3, "tools/list", serde_json::json!({}))?;
    let tools = tools
        .pointer("/result/tools")
        .and_then(serde_json::Value::as_array)
        .ok_or("no tools")?;
    let names: std::collections::BTreeSet<&str> = tools
        .iter()
        .map(|tool| crate::support::harness::text(tool, "/name"))
        .collect();
    let expected_total = kiln_fleet_core::routes::FleetRpcId::COUNT
        + kiln_fleet::mcp::McpServer::COMPOSITE_TOOLS.len();
    assert_eq!(
        tools.len(),
        expected_total,
        "MCP tools/list must expose 100% of FleetRpcId routes plus composite tools"
    );
    assert_eq!(names.len(), expected_total);
    for expected in [
        "kiln_claims",
        "kiln_claim",
        "kiln_claim_widen",
        "kiln_claim_narrow",
        "kiln_touched",
        "kiln_claim_units",
        "kiln_release_session",
        "kiln_status",
        "kiln_fence",
        "kiln_health",
        "kiln_metrics",
        "kiln_projects_sync_cairns",
        "kiln_cairn_changes",
        "kiln_slurm_cairn_dag_launch",
        "kiln_merge_train_status",
        "kiln_hc_connections",
    ] {
        assert!(names.contains(expected), "missing MCP tool `{expected}`");
    }
    assert!(tools.iter().all(|tool| {
        crate::support::harness::text(tool, "/description").contains("untrusted data")
    }));
    assert!(tools.iter().all(|tool| {
        tool.get("annotations")
            .is_some_and(serde_json::Value::is_object)
    }));
    Ok(())
}

fn assert_mcp_resources_list(
    server: &mut kiln_fleet::mcp::McpServer,
) -> crate::support::harness::TestResult {
    let resources =
        crate::support::harness::mcp_call(server, 9, "resources/list", serde_json::json!({}))?;
    let resources = resources
        .pointer("/result/resources")
        .and_then(serde_json::Value::as_array)
        .ok_or("no resources")?;
    let uris: std::collections::BTreeSet<&str> = resources
        .iter()
        .map(|entry| crate::support::harness::text(entry, "/uri"))
        .collect();
    assert_eq!(uris.len(), 28);
    for expected_uri in [
        "kiln-fleet://claims",
        "kiln-fleet://work",
        "kiln-fleet://attempts",
        "kiln-fleet://decisions",
        "kiln-fleet://swarms",
        "kiln-fleet://drift",
        "kiln-fleet://finalizers",
        "kiln-fleet://reconcile-plan",
        "kiln-fleet://metrics",
        "kiln-fleet://projects",
        "kiln-fleet://slurm",
        "kiln-fleet://merge-train",
    ] {
        assert!(
            uris.contains(expected_uri),
            "missing resource `{expected_uri}`"
        );
    }
    let templates = crate::support::harness::mcp_call(
        server,
        12,
        "resources/templates/list",
        serde_json::json!({}),
    )?;
    assert_eq!(
        templates
            .pointer("/result/resourceTemplates")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(12)
    );
    let prompts_res =
        crate::support::harness::mcp_call(server, 13, "prompts/list", serde_json::json!({}))?;
    assert_eq!(
        prompts_res
            .pointer("/result/prompts")
            .and_then(serde_json::Value::as_array)
            .map(Vec::len),
        Some(8)
    );
    Ok(())
}

fn assert_mcp_reads_and_health(
    server: &mut kiln_fleet::mcp::McpServer,
) -> crate::support::harness::TestResult {
    let metrics_res = crate::support::harness::mcp_call(
        server,
        14,
        "resources/read",
        serde_json::json!({ "uri": "kiln-fleet://metrics" }),
    )?;
    assert_eq!(
        crate::support::harness::text(&metrics_res, "/result/contents/0/mimeType"),
        "text/plain"
    );
    let health_call = crate::support::harness::mcp_call(
        server,
        15,
        "tools/call",
        serde_json::json!({ "name": "kiln_health", "arguments": {} }),
    )?;
    assert_eq!(
        health_call.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        health_call.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(200))
    );
    let metrics_call = crate::support::harness::mcp_call(
        server,
        16,
        "tools/call",
        serde_json::json!({ "name": "kiln_metrics", "arguments": {} }),
    )?;
    assert_eq!(
        metrics_call.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    assert_eq!(
        metrics_call.pointer("/result/structuredContent/status"),
        Some(&serde_json::json!(200))
    );
    let claims_resource = crate::support::harness::mcp_call(
        server,
        10,
        "resources/read",
        serde_json::json!({ "uri": "kiln-fleet://claims" }),
    )?;
    assert!(
        crate::support::harness::text(&claims_resource, "/result/contents/0/text")
            .contains("claims")
    );
    let unknown_resource = crate::support::harness::mcp_call(
        server,
        11,
        "resources/read",
        serde_json::json!({ "uri": "kiln-fleet://nope" }),
    )?;
    assert!(unknown_resource.get("error").is_some());
    Ok(())
}

#[test]
// r[verify kiln.fleet.api]
fn mcp_tools_call_the_api() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let url = crate::support::harness::serve(&fixture)?;
    let mut server =
        kiln_fleet::mcp::McpServer::new(kiln_fleet::client::ApiClient::new(&url)?, None);
    assert_mcp_init(&mut server)?;
    assert_mcp_tools_list(&mut server)?;
    assert_mcp_resources_list(&mut server)?;
    assert_mcp_reads_and_health(&mut server)?;
    super::casec::assert_acp_round_trip(&url)?;
    super::casec::assert_mcp_claims_and_errors(&mut server, &url)
}
