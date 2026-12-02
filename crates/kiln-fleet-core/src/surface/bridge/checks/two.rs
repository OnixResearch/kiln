use alloc::string::ToString;

type Outcome = Result<(), alloc::string::String>;

#[test]
fn prompt_parser_routes_all_117_registered_rpcs() -> Outcome {
    let cfg = super::super::AcpSessionConfig::initial();
    for spec in crate::rpc_registry::FLEET_RPC_REGISTRY {
        let tool = spec
            .mcp_tool
            .ok_or_else(|| alloc::format!("missing mcp_tool on {}", spec.id))?;
        let action = super::super::parse_acp_prompt(&alloc::format!("/call {tool} {{}}"), &cfg);
        assert!(
            matches!(
                action,
                super::super::AcpPromptAction::InvokeRpc { ref tool_name, .. } if tool_name == tool
            ),
            "ACP /call failed to route {tool}"
        );
    }

    let dag = super::super::parse_acp_prompt(
        "/dag onixresearch/kiln --live --agent claude --root change-1",
        &cfg,
    );
    assert_eq!(
        dag,
        super::super::AcpPromptAction::InvokeRpc {
            tool_name: "kiln_slurm_cairn_dag_launch".to_string(),
            arguments: serde_json::json!({
                "repository": "onixresearch/kiln",
                "agent_kind": "claude",
                "partition": "batch",
                "dry_run": false,
                "root_change_id": "change-1",
            }),
            title: "POST /v1/slurm/cairn-dag/launch".to_string(),
        }
    );
    Ok(())
}

#[test]
fn client_machine_enforces_workspace_confinement_and_write_policy() -> Outcome {
    let mut client =
        super::super::AcpClientMachine::new("/home/brittonr/git/OnixResearch/kiln", false)?;
    assert!(client.build_session_new(alloc::vec![]).is_err());

    let (_, _) = client.build_initialize("0.1.0");
    assert_eq!(
        client.handle_initialize_result(&serde_json::json!({ "protocolVersion": 1 }))?,
        1
    );
    let (_, _) = client.build_session_new(alloc::vec![])?;
    let sid = client.handle_session_new_result(&serde_json::json!({ "sessionId": "s1" }))?;
    assert_eq!(sid, "s1");

    assert_confined_read_and_rejections(&client);
    Ok(())
}

fn assert_confined_read_and_rejections(client: &super::super::AcpClientMachine) {
    assert!(matches!(
        client.handle_agent_request(
            "fs/read_text_file",
            &serde_json::json!({ "path": "/home/brittonr/git/OnixResearch/kiln/Cargo.toml" })
        ),
        super::super::AcpClientCallbackEffect::ReadTextFile { .. }
    ));
    assert!(matches!(
        client.handle_agent_request(
            "fs/read_text_file",
            &serde_json::json!({ "path": "/home/brittonr/git/OnixResearch/kiln/../secret" })
        ),
        super::super::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_PARAMS,
            ..
        }
    ));
    assert!(matches!(
        client.handle_agent_request(
            "fs/read_text_file",
            &serde_json::json!({
                "path": "/home/brittonr/git/OnixResearch/kiln-cockpit-gui/Cargo.toml"
            })
        ),
        super::super::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_PARAMS,
            ..
        }
    ));
    assert!(matches!(
        client.handle_agent_request(
            "fs/write_text_file",
            &serde_json::json!({
                "path": "/home/brittonr/git/OnixResearch/kiln/README.md",
                "content": "hi"
            })
        ),
        super::super::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_REQUEST,
            ..
        }
    ));
}
