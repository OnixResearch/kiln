fn create_mcp_swarm_and_members(
    server: &mut kiln_fleet::mcp::McpServer,
) -> crate::support::harness::TestResult<String> {
    let create = crate::support::harness::mcp_call(
        server,
        1,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_create",
            "arguments": {
                "title": "MCP Swarm",
                "allowed_scopes": ["OnixResearch/kiln crates/kiln-fleet"]
            }
        }),
    )?;
    assert_eq!(
        create.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    let create_payload: serde_json::Value = serde_json::from_str(crate::support::harness::text(
        &create,
        "/result/content/0/text",
    ))?;
    let swarm_id =
        crate::support::harness::text(&create_payload, "/response/swarm/identity").to_owned();

    let spawn_author = crate::support::harness::mcp_call(
        server,
        2,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_spawn",
            "arguments": {
                "swarm": swarm_id,
                "name": "author",
                "role": "author",
                "model": "gemini-3.1-pro",
                "scope": "OnixResearch/kiln crates/kiln-fleet/src",
                "brief": "Implement API"
            }
        }),
    )?;
    assert_eq!(
        spawn_author.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );

    let spawn_verifier = crate::support::harness::mcp_call(
        server,
        3,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_spawn",
            "arguments": {
                "swarm": swarm_id,
                "name": "verifier",
                "role": "verifier",
                "model": "claude-opus-4-6",
                "brief": "Review API"
            }
        }),
    )?;
    assert_eq!(
        spawn_verifier.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    Ok(swarm_id)
}

fn assert_mcp_swarm_board(
    server: &mut kiln_fleet::mcp::McpServer,
    swarm_id: &str,
) -> crate::support::harness::TestResult {
    let post = crate::support::harness::mcp_call(
        server,
        4,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_post",
            "arguments": {
                "swarm": swarm_id,
                "sender": "author",
                "kind": "handoff",
                "mentions": [{ "kind": "member", "target": "verifier" }],
                "body": "Please audit"
            }
        }),
    )?;
    assert_eq!(
        post.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );

    let read = crate::support::harness::mcp_call(
        server,
        5,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_read",
            "arguments": { "swarm": swarm_id, "since": 0, "member": "verifier" }
        }),
    )?;
    assert_eq!(
        read.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    assert!(
        crate::support::harness::text(&read, "/result/content/0/text").contains("Please audit")
    );

    let bad_member = crate::support::harness::mcp_call(
        server,
        55,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_read",
            "arguments": { "swarm": swarm_id, "member": "verifier&since=99\r\n" }
        }),
    )?;
    assert!(bad_member.get("error").is_some());
    Ok(())
}

fn assert_mcp_swarm_verdict_and_status(
    server: &mut kiln_fleet::mcp::McpServer,
    swarm_id: &str,
) -> crate::support::harness::TestResult {
    let wd = crate::support::harness::mcp_call(
        server,
        6,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_watchdog",
            "arguments": { "swarm": swarm_id, "apply": false }
        }),
    )?;
    assert_eq!(
        wd.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );

    let verdict = crate::support::harness::mcp_call(
        server,
        7,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_verdict",
            "arguments": {
                "swarm": swarm_id,
                "verifier": "verifier",
                "author": "author",
                "commit": "b".repeat(40),
                "verdict": "approve"
            }
        }),
    )?;
    assert_eq!(
        verdict.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );

    let status = crate::support::harness::mcp_call(
        server,
        8,
        "tools/call",
        serde_json::json!({
            "name": "kiln_swarm_status",
            "arguments": { "swarm": swarm_id }
        }),
    )?;
    assert_eq!(
        status.pointer("/result/isError"),
        Some(&serde_json::json!(false))
    );
    assert!(
        crate::support::harness::text(&status, "/result/content/0/text")
            .contains("ready_for_publication")
    );

    let resource = crate::support::harness::mcp_call(
        server,
        9,
        "resources/read",
        serde_json::json!({ "uri": "kiln-fleet://swarms" }),
    )?;
    assert!(
        crate::support::harness::text(&resource, "/result/contents/0/text").contains("MCP Swarm")
    );
    Ok(())
}

#[test]
// r[verify kiln.fleet.swarm.surface.scenario.http_and_mcp]
fn mcp_swarm_tools_round_trip() -> crate::support::harness::TestResult {
    let fixture = crate::support::harness::fixture()?;
    let url = crate::support::harness::serve(&fixture)?;
    let mut server = kiln_fleet::mcp::McpServer::new(
        kiln_fleet::client::ApiClient::new(&url)?,
        Some("antigravity".into()),
    );
    let swarm_id = create_mcp_swarm_and_members(&mut server)?;
    assert_mcp_swarm_board(&mut server, &swarm_id)?;
    assert_mcp_swarm_verdict_and_status(&mut server, &swarm_id)
}
