use alloc::string::ToString;

impl super::one::AcpClientMachine {
    /// Evaluate an inbound agent-to-client JSON-RPC request under workspace-root confinement.
    #[must_use]
    pub fn handle_agent_request(
        &self,
        method: &str,
        params: &serde_json::Value,
    ) -> super::one::AcpClientCallbackEffect {
        match method {
            "fs/read_text_file" => handle_read_text_file(&self.workspace_root, params),
            "fs/write_text_file" => {
                handle_write_text_file(&self.workspace_root, self.allow_writes, params)
            }
            "session/request_permission" => handle_request_permission(params),
            _ => super::one::AcpClientCallbackEffect::Reject {
                code: super::super::ACP_ERR_METHOD_NOT_FOUND,
                message: alloc::format!("unsupported client callback `{method}`"),
            },
        }
    }
}

fn handle_read_text_file(
    workspace_root: &str,
    params: &serde_json::Value,
) -> super::one::AcpClientCallbackEffect {
    let Some(path) = params.get("path").and_then(serde_json::Value::as_str) else {
        return super::one::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_PARAMS,
            message: "fs/read_text_file requires string path".to_string(),
        };
    };
    if let Err(msg) = super::super::validate_confined_path(workspace_root, path) {
        return super::one::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_PARAMS,
            message: msg,
        };
    }
    let line = params
        .get("line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|val| u32::try_from(val).ok());
    let limit = params
        .get("limit")
        .and_then(serde_json::Value::as_u64)
        .and_then(|val| u32::try_from(val).ok());
    super::one::AcpClientCallbackEffect::ReadTextFile {
        path: path.to_string(),
        line,
        limit,
    }
}

fn handle_write_text_file(
    workspace_root: &str,
    allow_writes: bool,
    params: &serde_json::Value,
) -> super::one::AcpClientCallbackEffect {
    if !allow_writes {
        return super::one::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_REQUEST,
            message: "fs/write_text_file is disabled by Kiln ACP client policy".to_string(),
        };
    }
    let Some(path) = params.get("path").and_then(serde_json::Value::as_str) else {
        return super::one::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_PARAMS,
            message: "fs/write_text_file requires string path".to_string(),
        };
    };
    if let Err(msg) = super::super::validate_confined_path(workspace_root, path) {
        return super::one::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_PARAMS,
            message: msg,
        };
    }
    let Some(content) = params.get("content").and_then(serde_json::Value::as_str) else {
        return super::one::AcpClientCallbackEffect::Reject {
            code: super::super::ACP_ERR_INVALID_PARAMS,
            message: "fs/write_text_file requires string content".to_string(),
        };
    };
    super::one::AcpClientCallbackEffect::WriteTextFile {
        path: path.to_string(),
        content: content.to_string(),
    }
}

fn handle_request_permission(params: &serde_json::Value) -> super::one::AcpClientCallbackEffect {
    let session_id = match params.get("sessionId").and_then(serde_json::Value::as_str) {
        Some(value) => value.to_string(),
        None => alloc::string::String::new(),
    };
    let tool_call_id = match params
        .pointer("/toolCall/toolCallId")
        .and_then(serde_json::Value::as_str)
    {
        Some(value) => value.to_string(),
        None => alloc::string::String::new(),
    };
    let title = match params
        .pointer("/toolCall/title")
        .and_then(serde_json::Value::as_str)
    {
        Some(value) => value.to_string(),
        None => "tool call".to_string(),
    };
    let options = params
        .get("options")
        .and_then(|val| {
            serde_json::from_value::<alloc::vec::Vec<super::super::AcpPermissionOption>>(
                val.clone(),
            )
            .ok()
        })
        .unwrap_or_else(crate::support::vec);
    super::one::AcpClientCallbackEffect::RequestPermission {
        session_id,
        tool_call_id,
        title,
        options,
    }
}
