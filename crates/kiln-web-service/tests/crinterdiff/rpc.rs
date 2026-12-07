const MAX_CHANGED_ROWS: usize = 256;

pub(super) fn context(actor: &str) -> kiln_web_service::code_review::RequestContext<'_> {
    kiln_web_service::code_review::RequestContext {
        role: kiln_web_service::engine::Role::Viewer,
        principal: actor,
        now_ms: 1000,
        ci: &[] as &[kiln_review_core::change_review::CiFact],
    }
}

pub(super) fn get(
    workspace: &kiln_web_service::code_review::Workspace,
    path: &str,
    actor: &str,
) -> kiln_web_service::engine::ApiResponse {
    workspace.response("GET", path, &[], context(actor))
}

pub(super) fn ok(
    response: kiln_web_service::engine::ApiResponse,
) -> super::env::TestResult<serde_json::Value> {
    assert_eq!(
        response.status,
        200,
        "{}",
        String::from_utf8_lossy(&response.body)
    );
    Ok(serde_json::from_slice(&response.body)?)
}

pub(super) fn status(response: &kiln_web_service::engine::ApiResponse) -> (u16, serde_json::Value) {
    let body = match serde_json::from_slice(&response.body) {
        Ok(val) => val,
        Err(_) => serde_json::Value::Null,
    };
    (response.status, body)
}

pub(super) fn post(
    workspace: &kiln_web_service::code_review::Workspace,
    request: &serde_json::Value,
    actor: &str,
) -> super::env::TestResult<kiln_web_service::engine::ApiResponse> {
    Ok(workspace.response(
        "POST",
        "/api/code-review/commands",
        &serde_json::to_vec(request)?,
        context(actor),
    ))
}

pub(super) fn detail(
    workspace: &kiln_web_service::code_review::Workspace,
    id: &str,
    actor: &str,
) -> super::env::TestResult<serde_json::Value> {
    ok(get(
        workspace,
        &format!("/api/code-review/changes/{id}"),
        actor,
    ))
}

pub(super) fn act(
    workspace: &kiln_web_service::code_review::Workspace,
    id: &str,
    request: &str,
    actor: &str,
    action: serde_json::Value,
) -> super::env::TestResult<kiln_web_service::engine::ApiResponse> {
    let change = detail(workspace, id, actor)?;
    post(
        workspace,
        &serde_json::json!({
            "request_id": request,
            "change_id": id,
            "expected_version": at(&change, "/change/version"),
            "action": action
        }),
        actor,
    )
}

pub(super) fn diff(
    workspace: &kiln_web_service::code_review::Workspace,
    id: &str,
    actor: &str,
    query: &str,
) -> kiln_web_service::engine::ApiResponse {
    get(
        workspace,
        &format!("/api/code-review/changes/{id}/diff?{query}"),
        actor,
    )
}

pub(super) fn changed(diff_value: &serde_json::Value) -> Vec<String> {
    let mut rows = Vec::with_capacity(MAX_CHANGED_ROWS);
    let files = diff_value
        .get("files")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten();
    for file in files {
        let path = file
            .get("new_path")
            .and_then(serde_json::Value::as_str)
            .or_else(|| file.get("old_path").and_then(serde_json::Value::as_str))
            .map_or("", |s| s);
        let hunks = file
            .get("hunks")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten();
        for hunk in hunks {
            let lines = hunk
                .get("lines")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten();
            for line in lines {
                let kind = line
                    .get("kind")
                    .and_then(serde_json::Value::as_str)
                    .map_or("", |s| s);
                if kind != "context" && rows.len() < MAX_CHANGED_ROWS {
                    let body = line
                        .get("text")
                        .and_then(serde_json::Value::as_str)
                        .map_or("", str::trim_end);
                    rows.push(format!("{path}:{kind}:{body}"));
                }
            }
        }
    }
    rows
}

/// The JSON value at `pointer`, or null when absent.
pub(super) fn at(value: &serde_json::Value, pointer: &str) -> serde_json::Value {
    match value.pointer(pointer) {
        Some(found) => found.clone(),
        None => serde_json::Value::Null,
    }
}

pub(super) fn str_at(value: &serde_json::Value, pointer: &str) -> super::env::TestResult<String> {
    value
        .pointer(pointer)
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("missing string at {pointer}: {value}").into())
}

pub(super) fn file_progress<'a>(
    diff_value: &'a serde_json::Value,
    path: &str,
) -> super::env::TestResult<&'a serde_json::Value> {
    diff_value
        .pointer("/review_hunks/files")
        .and_then(serde_json::Value::as_array)
        .and_then(|files| {
            files
                .iter()
                .find(|f| f.get("path") == Some(&serde_json::json!(path)))
        })
        .ok_or_else(|| format!("no progress for {path}: {diff_value}").into())
}
