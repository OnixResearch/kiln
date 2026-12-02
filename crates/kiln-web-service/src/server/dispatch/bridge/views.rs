// r[impl kiln.fleet.swarm.console]
pub(super) fn swarm_html_response(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
) -> crate::engine::ApiResponse {
    let Some(principal) = principal else {
        return crate::server::wire::framing::error_response(401, "unauthorized");
    };
    if principal.role == crate::engine::Role::Worker {
        return super::denied(request, context, Some(principal), 403, "fleet_read_only");
    }
    let Some(client) = context.fleet else {
        return crate::server::wire::framing::error_response(503, "fleet_unavailable");
    };
    let (path, query) = match request.target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (request.target.as_str(), None),
    };
    if path == "/fleet/swarms" {
        return swarm_list_html_response(client, query);
    }
    swarm_detail_html_response(client, path, query)
}

fn swarm_list_html_response(
    client: &crate::fleet::Client,
    query: Option<&str>,
) -> crate::engine::ApiResponse {
    if query.is_some() {
        return crate::server::wire::framing::error_response(400, "swarm_query_invalid");
    }
    let Ok(reply) = client.call("GET", "/v1/swarms", None) else {
        return crate::server::wire::framing::error_response(503, "fleet_unavailable");
    };
    if !(200..300).contains(&reply.status) {
        return crate::server::wire::framing::error_response(
            reply.status,
            "fleet_swarm_unavailable",
        );
    }
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&reply.body) else {
        return crate::server::wire::framing::error_response(502, "fleet_swarm_malformed");
    };
    let Ok(runs) = serde_json::from_value::<Vec<kiln_core::fleet::SwarmRun>>(
        payload
            .get("swarms")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    ) else {
        return crate::server::wire::framing::error_response(502, "fleet_swarm_malformed");
    };
    let document = crate::swarm_view::render_swarm_list_html(&runs);
    crate::engine::ApiResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: document.into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", "no-store".to_owned())],
    }
}

fn swarm_detail_html_response(
    client: &crate::fleet::Client,
    path: &str,
    query: Option<&str>,
) -> crate::engine::ApiResponse {
    let Some(id) = path.strip_prefix("/fleet/swarms/") else {
        return crate::server::wire::framing::error_response(404, "not_found");
    };
    if id.len() != 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return crate::server::wire::framing::error_response(404, "not_found");
    }
    let up_to_seq = match query {
        None | Some("") => None,
        Some(raw) => {
            let Some((key, value)) = raw.split_once('=') else {
                return crate::server::wire::framing::error_response(400, "swarm_query_invalid");
            };
            if key != "up_to_seq" || value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit())
            {
                return crate::server::wire::framing::error_response(400, "swarm_query_invalid");
            }
            let Ok(parsed) = value.parse::<u64>() else {
                return crate::server::wire::framing::error_response(400, "swarm_query_invalid");
            };
            Some(parsed)
        }
    };
    let Ok(reply) = client.call("GET", &format!("/v1/swarms/{id}"), None) else {
        return crate::server::wire::framing::error_response(503, "fleet_unavailable");
    };
    if reply.status == 404 {
        return crate::server::wire::framing::error_response(404, "fleet_swarm_unknown");
    }
    if !(200..300).contains(&reply.status) {
        return crate::server::wire::framing::error_response(
            reply.status,
            "fleet_swarm_unavailable",
        );
    }
    let Ok(payload) = serde_json::from_slice::<serde_json::Value>(&reply.body) else {
        return crate::server::wire::framing::error_response(502, "fleet_swarm_malformed");
    };
    let Ok(run) = serde_json::from_value::<kiln_core::fleet::SwarmRun>(
        payload
            .get("swarm")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
    ) else {
        return crate::server::wire::framing::error_response(502, "fleet_swarm_malformed");
    };
    let document = crate::swarm_view::render_swarm_detail_html(&run, up_to_seq);
    crate::engine::ApiResponse {
        status: 200,
        content_type: "text/html; charset=utf-8",
        body: document.into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", "no-store".to_owned())],
    }
}
