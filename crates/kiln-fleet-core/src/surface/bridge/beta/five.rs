use alloc::string::ToString;

pub(super) fn parse_slash_command(
    cmd: &str,
    tail: &str,
    config: &super::super::AcpSessionConfig,
) -> super::four::AcpPromptAction {
    if let Some(action) = route_shortcut_command(cmd) {
        return action;
    }
    match cmd {
        "help" => super::four::AcpPromptAction::Help,
        "tools" => super::four::AcpPromptAction::ListTools {
            filter: if tail.is_empty() {
                None
            } else {
                Some(tail.to_string())
            },
        },
        "mode" => match super::super::AcpMode::parse(tail) {
            Some(mode) => super::four::AcpPromptAction::SetMode(mode),
            None => super::four::AcpPromptAction::Unrecognized {
                input: alloc::format!("/mode {tail}"),
            },
        },
        "call" | "rpc" => parse_call_command(tail),
        "sync-cairns" => {
            let body = if tail.is_empty() {
                serde_json::json!({})
            } else {
                serde_json::json!({ "repository": tail })
            };
            super::four::invoke_spec("kiln_projects_sync_cairns", body)
        }
        "cairn" => {
            let repo = if tail.is_empty() {
                config.repository.as_str()
            } else {
                tail
            };
            super::four::invoke_spec(
                "kiln_cairn_changes",
                serde_json::json!({ "repository": repo }),
            )
        }
        "dag" => parse_dag_slash_command(tail, config),
        other => invoke_known_tool(
            other,
            tail,
            alloc::format!("/{other} {tail}").trim().to_string(),
        ),
    }
}

fn route_shortcut_command(cmd: &str) -> Option<super::four::AcpPromptAction> {
    let tool = match cmd {
        "status" | "snapshot" => "kiln_snapshot",
        "health" => "kiln_health",
        "claims" => "kiln_claims",
        "work" => "kiln_work",
        "attempts" => "kiln_attempts",
        "decisions" => "kiln_decisions",
        "machines" => "kiln_machines",
        "drift" => "kiln_drift",
        "swarms" => "kiln_swarms",
        "projects" => "kiln_projects",
        "slurm" => "kiln_slurm_status",
        "merge-train" => "kiln_merge_train_status",
        "windows" => "kiln_windows",
        "fairness" => "kiln_fairness",
        "presence" => "kiln_presence",
        "hc" => "kiln_hc_connections",
        "whoami" => "kiln_whoami",
        _ => return None,
    };
    Some(super::four::invoke_spec(tool, serde_json::json!({})))
}

fn parse_call_command(tail: &str) -> super::four::AcpPromptAction {
    let (tool, raw_args) = match tail.split_once(char::is_whitespace) {
        Some((head, body)) => (head.trim(), body.trim()),
        None => (tail.trim(), ""),
    };
    invoke_known_tool(
        tool,
        raw_args,
        alloc::format!("unknown Kiln RPC tool `{tool}` (use `/tools` to list all 120)"),
    )
}

fn invoke_known_tool(
    tool: &str,
    raw_args: &str,
    unknown_input: alloc::string::String,
) -> super::four::AcpPromptAction {
    let Some(spec) = crate::rpc_registry::lookup_mcp_tool(tool) else {
        return super::four::AcpPromptAction::Unrecognized {
            input: unknown_input,
        };
    };
    let arguments = match parse_tool_arguments(tool, raw_args) {
        Ok(value) => value,
        Err(action) => return action,
    };
    super::four::AcpPromptAction::InvokeRpc {
        tool_name: tool.to_string(),
        arguments,
        title: alloc::format!("{} {}", spec.method.as_str(), spec.path),
    }
}

fn parse_tool_arguments(
    tool: &str,
    raw_args: &str,
) -> Result<serde_json::Value, super::four::AcpPromptAction> {
    if raw_args.is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_str::<serde_json::Value>(raw_args).map_err(|_| {
        super::four::AcpPromptAction::Unrecognized {
            input: alloc::format!("invalid JSON arguments for `{tool}`: {raw_args}"),
        }
    })
}

fn parse_dag_slash_command(
    tail: &str,
    config: &super::super::AcpSessionConfig,
) -> super::four::AcpPromptAction {
    let mut repository = config.repository.clone();
    let mut agent_kind = config.agent_kind.clone();
    let mut partition = config.partition.clone();
    let mut is_dry_run = config.dry_run;
    let mut root_change_id: Option<alloc::string::String> = None;

    let mut tokens = tail.split_whitespace();
    for _ in 0..super::super::MAX_ACP_PROMPT_TEXT_BYTES {
        let Some(token) = tokens.next() else {
            break;
        };
        match token {
            "--live" => is_dry_run = false,
            "--dry-run" => is_dry_run = true,
            "--agent" => {
                if let Some(val) = tokens.next() {
                    agent_kind = val.to_string();
                }
            }
            "--partition" => {
                if let Some(val) = tokens.next() {
                    partition = val.to_string();
                }
            }
            "--root" => {
                if let Some(val) = tokens.next() {
                    root_change_id = Some(val.to_string());
                }
            }
            pos if !pos.starts_with("--") => {
                repository = pos.to_string();
            }
            _ => {}
        }
    }

    let mut body = serde_json::json!({
        "repository": repository,
        "agent_kind": agent_kind,
        "partition": partition,
        "dry_run": is_dry_run,
    });
    if let (Some(root), Some(obj)) = (root_change_id, body.as_object_mut()) {
        obj.insert("root_change_id".to_string(), serde_json::json!(root));
    }
    super::four::invoke_spec("kiln_slurm_cairn_dag_launch", body)
}
