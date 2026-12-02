//! Workspace-confined callback execution for [`super::driver::AcpClient`].

const MAX_FILE_BYTES: usize = 512 * 1_024;

pub(super) fn execute(
    machine: &kiln_fleet_core::acp::AcpClientMachine,
    should_auto_approve: bool,
    id: &serde_json::Value,
    method: &str,
    params: &serde_json::Value,
) -> serde_json::Value {
    match machine.handle_agent_request(method, params) {
        kiln_fleet_core::acp::AcpClientCallbackEffect::ReadTextFile { path, line, limit } => {
            match read_confined_text_file(std::path::Path::new(&path), line, limit) {
                Ok(content) => kiln_fleet_core::acp::jsonrpc_result(
                    id,
                    serde_json::json!({ "content": content }),
                ),
                Err(msg) => kiln_fleet_core::acp::jsonrpc_error(
                    id,
                    kiln_fleet_core::acp::ACP_ERR_INVALID_PARAMS,
                    &msg,
                ),
            }
        }
        kiln_fleet_core::acp::AcpClientCallbackEffect::WriteTextFile { path, content } => {
            write_confined_text_file(id, &path, &content)
        }
        kiln_fleet_core::acp::AcpClientCallbackEffect::RequestPermission { options, .. } => {
            select_permission_outcome(id, &options, should_auto_approve)
        }
        kiln_fleet_core::acp::AcpClientCallbackEffect::Reject { code, message } => {
            kiln_fleet_core::acp::jsonrpc_error(id, code, &message)
        }
    }
}

fn write_confined_text_file(
    id: &serde_json::Value,
    path: &str,
    content: &str,
) -> serde_json::Value {
    if content.len() > MAX_FILE_BYTES {
        return kiln_fleet_core::acp::jsonrpc_error(
            id,
            kiln_fleet_core::acp::ACP_ERR_INVALID_PARAMS,
            "write content exceeds callback byte bound",
        );
    }
    match std::fs::write(path, content.as_bytes()) {
        Ok(()) => kiln_fleet_core::acp::jsonrpc_result(id, serde_json::json!({})),
        Err(err) => kiln_fleet_core::acp::jsonrpc_error(
            id,
            kiln_fleet_core::acp::ACP_ERR_INVALID_PARAMS,
            &format!("write failed: {err}"),
        ),
    }
}

fn select_permission_outcome(
    id: &serde_json::Value,
    options: &[kiln_fleet_core::acp::AcpPermissionOption],
    should_auto_approve: bool,
) -> serde_json::Value {
    let chosen = if should_auto_approve {
        options
            .iter()
            .find(|o| o.option_id == "allow_once")
            .or_else(|| options.first())
            .map(|o| o.option_id.clone())
    } else {
        options
            .iter()
            .find(|o| o.option_id == "reject_once")
            .map(|o| o.option_id.clone())
    };
    match chosen {
        Some(option_id) => kiln_fleet_core::acp::jsonrpc_result(
            id,
            serde_json::json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": option_id,
                }
            }),
        ),
        None => kiln_fleet_core::acp::jsonrpc_result(
            id,
            serde_json::json!({ "outcome": { "outcome": "cancelled" } }),
        ),
    }
}

fn read_confined_text_file(
    path: &std::path::Path,
    line: Option<u32>,
    limit: Option<u32>,
) -> Result<String, String> {
    let raw = std::fs::read(path).map_err(|err| format!("read failed: {err}"))?;
    if raw.len() > MAX_FILE_BYTES {
        return Err(format!(
            "file exceeds {MAX_FILE_BYTES} byte ACP callback limit"
        ));
    }
    let text = String::from_utf8(raw).map_err(|_| "file is not valid UTF-8".to_owned())?;
    if line.is_none() && limit.is_none() {
        return Ok(text);
    }
    let start_line = line.unwrap_or(1).saturating_sub(1);
    let start = usize::try_from(start_line)
        .map_err(|_| format!("line offset {start_line} exceeds addressable range"))?;
    let sliced: Vec<&str> = match limit {
        Some(count) => {
            let max_lines = usize::try_from(count)
                .map_err(|_| format!("line limit {count} exceeds addressable range"))?;
            text.lines().skip(start).take(max_lines).collect()
        }
        None => text.lines().skip(start).collect(),
    };
    Ok(sliced.join("\n"))
}
