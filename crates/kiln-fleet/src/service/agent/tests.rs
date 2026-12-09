//! Unit tests for ACP v1 server handshake, mode enforcement, and client round-trip.

use std::io::Write;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn parse_first_frame(frames: &[String]) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let raw = frames.first().map_or("", String::as_str);
    Ok(serde_json::from_str(raw)?)
}

fn init_test_server() -> Result<(super::AcpServer, String), Box<dyn std::error::Error>> {
    let client = crate::client::ApiClient::new("http://127.0.0.1:1")?;
    let mut server = super::AcpServer::new(client, kiln_fleet_core::acp::AcpMode::FleetOps, false);

    let pre = server
        .handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"session/new","params":{"cwd":"/tmp"}}"#);
    let pre_val = parse_first_frame(&pre)?;
    assert_eq!(
        pre_val.pointer("/error/code"),
        Some(&serde_json::json!(
            kiln_fleet_core::acp::ACP_ERR_INVALID_REQUEST
        ))
    );

    let init_frames = server.handle_line(
        r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":1,"clientInfo":{"name":"zed"}}}"#,
    );
    assert_eq!(init_frames.len(), 1);
    let init = parse_first_frame(&init_frames)?;
    assert_eq!(
        init.pointer("/result/protocolVersion"),
        Some(&serde_json::json!(1))
    );
    assert_eq!(
        init.pointer("/result/agentCapabilities/loadSession"),
        Some(&serde_json::json!(true))
    );

    let new_frames = server.handle_line(
        r#"{"jsonrpc":"2.0","id":3,"method":"session/new","params":{"cwd":"/tmp","mcpServers":[]}}"#,
    );
    assert_eq!(new_frames.len(), 2);
    let notif = parse_first_frame(&new_frames)?;
    assert_eq!(
        notif.get("method"),
        Some(&serde_json::json!("session/update"))
    );
    assert_eq!(
        notif.pointer("/params/update/sessionUpdate"),
        Some(&serde_json::json!("available_commands_update"))
    );
    let resp: serde_json::Value =
        serde_json::from_str(new_frames.get(1).map_or("", String::as_str))?;
    let sid = resp
        .pointer("/result/sessionId")
        .and_then(serde_json::Value::as_str)
        .ok_or("missing sessionId")?
        .to_owned();
    Ok((server, sid))
}

#[test]
fn server_full_handshake_session_modes_and_read_only_refusal() -> TestResult {
    let (mut server, sid) = init_test_server()?;

    let tools_frames = server.handle_line(
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": [{ "type": "text", "text": "/tools slurm" }],
            }
        })
        .to_string(),
    );
    assert_eq!(tools_frames.len(), 2);
    let chunk = parse_first_frame(&tools_frames)?;
    let text = chunk
        .pointer("/params/update/content/text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    assert!(text.contains("kiln_slurm_cairn_dag_launch"));
    assert!(text.contains("5 / 121"));

    let mode_frames = server.handle_line(
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "session/set_mode",
            "params": { "sessionId": sid, "modeId": "read-only" }
        })
        .to_string(),
    );
    assert_eq!(mode_frames.len(), 2);

    let refused_frames = server.handle_line(
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "session/prompt",
            "params": {
                "sessionId": sid,
                "prompt": [{ "type": "text", "text": "/call kiln_projects_sync_cairns {}" }],
            }
        })
        .to_string(),
    );
    let final_resp: serde_json::Value =
        serde_json::from_str(refused_frames.last().map_or("", String::as_str))?;
    assert_eq!(
        final_resp.pointer("/result/stopReason"),
        Some(&serde_json::json!("refusal"))
    );

    let load_frames = server.handle_line(
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session/load",
            "params": { "sessionId": sid }
        })
        .to_string(),
    );
    assert!(
        load_frames.len() >= 4,
        "expected history replay + commands + response"
    );
    Ok(())
}

#[test]
fn client_and_server_round_trip_over_in_memory_streams() -> TestResult {
    let client = crate::client::ApiClient::new("http://127.0.0.1:1")?;
    let mut server = super::AcpServer::new(client, kiln_fleet_core::acp::AcpMode::FleetOps, false);

    let mut server_out = Vec::<u8>::new();
    let init_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": { "protocolVersion": 1 }
    });
    let new_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session/new",
        "params": { "cwd": "/tmp", "mcpServers": [] }
    });
    for line in server.handle_line(&init_req.to_string()) {
        writeln!(server_out, "{line}")?;
    }
    let mut sid = String::new();
    for line in server.handle_line(&new_req.to_string()) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line)
            && let Some(s) = v
                .pointer("/result/sessionId")
                .and_then(serde_json::Value::as_str)
        {
            sid = s.to_owned();
        }
        writeln!(server_out, "{line}")?;
    }
    let prompt_req = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "session/prompt",
        "params": {
            "sessionId": sid,
            "prompt": [{ "type": "text", "text": "/help" }]
        }
    });
    for line in server.handle_line(&prompt_req.to_string()) {
        writeln!(server_out, "{line}")?;
    }

    let mut sink = Vec::<u8>::new();
    let mut acp_client =
        super::AcpClient::from_io(std::io::Cursor::new(server_out), &mut sink, "/tmp", false)?;
    assert_eq!(acp_client.initialize()?, 1);
    let session_id = acp_client.new_session(vec![])?;
    assert!(session_id.starts_with("acp-sess-"));
    let transcript = acp_client.prompt("/help")?;
    assert_eq!(transcript.stop_reason, "end_turn");
    assert!(transcript.agent_text.contains("117"));
    assert!(!transcript.updates.is_empty());
    Ok(())
}
