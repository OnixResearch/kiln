//! HTTP path dispatchers for example catalog, synthetic fleet, implementation, and domain stores.

pub(crate) mod nodes;
pub(crate) mod stores;

pub(crate) type DispatchResult = crate::app::Result<Option<kiln_web_service::engine::ApiResponse>>;

pub(crate) fn require_exact_get(
    req: &crate::app::net::http::Request,
    path: &str,
    method_msg: &str,
    query_msg: &str,
) -> Option<kiln_web_service::engine::ApiResponse> {
    if req.method != "GET" {
        return Some(crate::app::error(405, method_msg));
    }
    if req.target != path {
        return Some(crate::app::error(400, query_msg));
    }
    None
}

fn parse_case_query(target: &str) -> (String, String) {
    let query = target.split('?').nth(1).unwrap_or("");
    let mut recipe = String::new();
    let mut workspace = String::new();
    for pair in query.split('&') {
        let mut parts = pair.splitn(2, '=');
        let key = parts.next().unwrap_or("");
        let value = parts.next().unwrap_or("");
        match key {
            "recipe" => recipe = value.to_string(),
            "workspace" => workspace = value.to_string(),
            _ => {}
        }
    }
    (recipe, workspace)
}

pub(crate) fn handle_examples(
    ws: &mut crate::app::runtime::Workspace,
    req: &crate::app::net::http::Request,
    path: &str,
    principal: &kiln_web_service::access::Principal,
) -> DispatchResult {
    if path == "/examples.json" && req.method == "GET" {
        return Ok(Some(crate::app::json(
            200,
            // r[impl kiln.web.exploration.cases.synthetic] Every catalog response is marked synthetic.
            serde_json::json!({
                "synthetic": true,
                "workspace": ws.workspace_id,
                "examples": ws.examples,
            }),
        )));
    }
    if let Some(rest) = path.strip_prefix("/examples/cases/") {
        if req.method != "GET" {
            return Ok(Some(crate::app::error(405, "This resource is read-only")));
        }
        let case_id = rest.trim_matches('/');
        let (recipe, workspace) = parse_case_query(&req.target);
        let query = crate::app::cases::ResolutionQuery {
            case_id,
            recipe: &recipe,
            workspace: &workspace,
        };
        return match crate::app::cases::resolve_entry(&ws.examples, &ws.workspace_id, &query) {
            Ok(value) => Ok(Some(crate::app::json(200, value))),
            Err((status, message)) => Ok(Some(crate::app::error(status, message))),
        };
    }
    if path == "/api/events" {
        if req.method != "GET" {
            return Ok(Some(crate::app::error(405, "Events stream is read-only")));
        }
        let Ok(channels) = crate::app::net::query::parse_events_channels(&req.target) else {
            return Ok(Some(crate::app::error(400, "Invalid events channel query")));
        };
        let frames = crate::app::net::sse::build_events_initial_frames(ws, channels, principal)?;
        return Ok(Some(kiln_web_service::engine::ApiResponse {
            status: 200,
            content_type: "text/event-stream",
            body: crate::app::net::sse::format_frames(&frames),
            download_name: None,
            headers: Vec::new(),
        }));
    }
    Ok(None)
}

fn rewrite_session_response(response: &mut kiln_web_service::engine::ApiResponse) {
    let Ok(mut parsed) = serde_json::from_slice::<serde_json::Value>(&response.body) else {
        return;
    };
    let Some(object) = parsed.as_object_mut() else {
        return;
    };
    object.insert(
        "feeds_configured".to_owned(),
        serde_json::Value::Bool(false),
    );
    object.insert(
        "capabilities".to_owned(),
        serde_json::json!({
            "feeds": false,
            "runbooks": false,
            "inventory": false,
            "campaign_controls": false,
            "automation": false,
            "cairn_authoring": false,
        }),
    );
    response.body = parsed.to_string().into_bytes();
}

fn rewrite_projects_response(response: &mut kiln_web_service::engine::ApiResponse) {
    if let Ok(mut parsed) = serde_json::from_slice::<serde_json::Value>(&response.body) {
        crate::data::repos::rewrite_project_labels(&mut parsed);
        response.body = parsed.to_string().into_bytes();
    }
}

pub(crate) fn handle_ci_api(
    ws: &mut crate::app::runtime::Workspace,
    req: &crate::app::net::http::Request,
    path: &str,
    principal: &kiln_web_service::access::Principal,
) -> crate::app::Result<kiln_web_service::engine::ApiResponse> {
    // Poll only the in-process simulator, never an execution transport.
    ws.ci.poll()?;
    let mut response = ws
        .ci
        .engine
        .api_as(&req.method, &req.target, &req.body, principal)?;
    let is_ok = (200..300).contains(&response.status);
    if path == "/api/session" && req.method == "GET" && req.body.is_empty() && is_ok {
        rewrite_session_response(&mut response);
    }
    if path == "/api/projects" && is_ok {
        rewrite_projects_response(&mut response);
    }
    Ok(response)
}
