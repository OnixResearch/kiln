use alloc::string::ToString;

type Outcome = Result<(), alloc::string::String>;

fn initialized_machine(
    mode: super::super::AcpMode,
) -> Result<super::super::AcpServerMachine, alloc::string::String> {
    let mut machine = super::super::AcpServerMachine::new(mode, false);
    let init = machine
        .initialize(&serde_json::json!({ "protocolVersion": 1 }), "0.1.0")
        .map_err(|(_, msg)| msg)?;
    assert!(init.is_object());
    Ok(machine)
}

#[test]
fn initialize_negotiates_version_and_blocks_pre_init_sessions() -> Outcome {
    let mut machine = super::super::AcpServerMachine::new(super::super::AcpMode::FleetOps, false);
    let pre = machine.new_session(&serde_json::json!({ "cwd": "/tmp" }));
    assert_eq!(
        pre.err().map(|(code, _)| code),
        Some(super::super::ACP_ERR_INVALID_REQUEST)
    );

    let bad_ver = machine.initialize(&serde_json::json!({ "protocolVersion": 0 }), "0.1.0");
    assert_eq!(
        bad_ver.err().map(|(code, _)| code),
        Some(super::super::ACP_ERR_INVALID_PARAMS)
    );

    let payload = machine
        .initialize(
            &serde_json::json!({
                "protocolVersion": 2,
                "clientCapabilities": { "fs": { "readTextFile": true }, "terminal": false },
                "clientInfo": { "name": "zed" }
            }),
            "0.1.0",
        )
        .map_err(|(_, msg)| msg)?;
    assert_eq!(payload.get("protocolVersion"), Some(&serde_json::json!(1)));
    assert_eq!(machine.negotiated_version, Some(1));
    assert_eq!(machine.client_name.as_deref(), Some("zed"));
    assert!(machine.client_capabilities.fs.read_text_file);
    Ok(())
}

#[test]
fn session_lifecycle_modes_config_and_load_replay() -> Outcome {
    let mut machine = initialized_machine(super::super::AcpMode::FleetOps)?;
    let (sid, created) = machine
        .new_session(&serde_json::json!({
            "cwd": "/home/brittonr/git/OnixResearch/kiln",
            "mcpServers": []
        }))
        .map_err(|(_, msg)| msg)?;
    assert!(sid.starts_with("acp-sess-"));
    assert_eq!(
        created.pointer("/modes/currentModeId"),
        Some(&serde_json::json!("fleet-ops"))
    );

    let (sid2, mode) = machine
        .set_mode(&serde_json::json!({ "sessionId": sid, "modeId": "read-only" }))
        .map_err(|(_, msg)| msg)?;
    assert_eq!(sid2, sid);
    assert_eq!(mode, super::super::AcpMode::ReadOnly);

    let (_, cfg) = machine
        .set_config_option(&serde_json::json!({
            "sessionId": sid,
            "configId": "agent_kind",
            "value": "claude"
        }))
        .map_err(|(_, msg)| msg)?;
    assert_eq!(
        cfg.pointer("/configOptions/0/currentValue"),
        Some(&serde_json::json!("claude"))
    );
    assert_config_rejection_and_replay(&machine, &sid)
}

fn assert_config_rejection_and_replay(
    machine: &super::super::AcpServerMachine,
    sid: &str,
) -> Outcome {
    let mut cloned = machine.clone();
    let bad_cfg = cloned.set_config_option(&serde_json::json!({
        "sessionId": sid,
        "configId": "agent_kind",
        "value": "evil-shell"
    }));
    assert_eq!(
        bad_cfg.err().map(|(code, _)| code),
        Some(super::super::ACP_ERR_INVALID_PARAMS)
    );

    let (_, replay, loaded) = machine
        .load_session(&serde_json::json!({ "sessionId": sid }))
        .map_err(|(_, msg)| msg)?;
    assert_eq!(replay.len(), 2);
    assert_eq!(
        loaded.pointer("/modes/currentModeId"),
        Some(&serde_json::json!("read-only"))
    );

    let listed = machine
        .list_sessions(&serde_json::json!({}))
        .map_err(|(_, msg)| msg)?;
    assert_eq!(
        listed
            .get("sessions")
            .and_then(serde_json::Value::as_array)
            .map(alloc::vec::Vec::len),
        Some(1)
    );
    Ok(())
}

#[test]
fn read_only_mode_refuses_writes_and_allows_reads() -> Outcome {
    let mut machine = initialized_machine(super::super::AcpMode::ReadOnly)?;
    let (sid, _) = machine
        .new_session(&serde_json::json!({ "cwd": "/tmp" }))
        .map_err(|(_, msg)| msg)?;
    let session = machine
        .sessions
        .get(&sid)
        .ok_or_else(|| "missing session".to_string())?;

    let read_spec = crate::rpc_registry::lookup_mcp_tool("kiln_claims")
        .ok_or_else(|| "missing kiln_claims".to_string())?;
    assert_eq!(
        session.authorize_rpc(read_spec, "kiln_claims", false),
        super::super::AcpPermissionDecision::Allow
    );

    let write_spec = crate::rpc_registry::lookup_mcp_tool("kiln_slurm_cairn_dag_launch")
        .ok_or_else(|| "missing kiln_slurm_cairn_dag_launch".to_string())?;
    assert!(matches!(
        session.authorize_rpc(write_spec, "kiln_slurm_cairn_dag_launch", false),
        super::super::AcpPermissionDecision::Refuse { .. }
    ));
    Ok(())
}
