mod views;

pub(crate) fn swarm_html_response(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
) -> crate::engine::ApiResponse {
    views::swarm_html_response(request, context, principal)
}

pub(crate) fn fleet_response(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    match fleet_bridge_call(
        request,
        context.profile.restricted_projection,
        context.fleet,
        principal,
    ) {
        Ok(response) => response,
        Err((status, code)) => denied(request, context, Some(principal), status, code),
    }
}

pub(crate) fn fleet_bridge_call(
    request: &crate::server::wire::framing::Request,
    is_restricted_projection: bool,
    fleet: Option<&crate::fleet::Client>,
    principal: &crate::access::Principal,
) -> Result<crate::engine::ApiResponse, (u16, &'static str)> {
    if crate::guest_move::is_guest_move_route(&request.target) {
        crate::guest_move::authorize_guest_move(
            is_restricted_projection,
            principal.role == crate::engine::Role::Operator,
        )?;
    }
    let is_placement = request.target.starts_with("/api/fleet/placement/");
    let is_windows = request.target == "/api/fleet/windows"
        || request.target.starts_with("/api/fleet/windows?")
        || request
            .target
            .strip_prefix("/api/fleet/machines/")
            .is_some_and(|rest| {
                let mut segments = rest.split('?').next().unwrap_or_default().split('/');
                segments.next().is_some() && segments.next() == Some("windows")
            });
    if is_restricted_projection && (is_placement || is_windows) {
        return Err((403, "fleet_projection_forbidden"));
    }
    if (request.method == "POST" || is_placement) && principal.role != crate::engine::Role::Operator
    {
        return Err((403, "fleet_operator"));
    }
    let Some(client) = fleet else {
        return Ok(crate::server::wire::framing::error_response(
            503,
            "fleet_unavailable",
        ));
    };
    let Some(path) = crate::fleet::upstream_path(&request.method, &request.target) else {
        return Ok(crate::server::wire::framing::error_response(
            404,
            "fleet_route_denied",
        ));
    };
    if request.body.len() > crate::fleet::MAX_FLEET_REQUEST_BYTES {
        return Ok(crate::server::wire::framing::error_response(
            413,
            "fleet_request_too_large",
        ));
    }
    let body = (!request.body.is_empty()).then_some(request.body.as_slice());
    let forward_headers = crate::fleet::ForwardHeaders {
        if_none_match: crate::server::wire::framing::header(request, "if-none-match"),
        // Never leak kiln-web-service operator/worker bearer tokens to kiln-fleet;
        // only forward explicit `kiln_*` fleet API tokens upstream.
        authorization: crate::server::wire::framing::header(request, "authorization")
            .filter(|value| is_fleet_api_bearer(value)),
    };
    Ok(
        match client.call_with_headers(&request.method, &path, body, forward_headers) {
            Ok(reply) => {
                let mut headers = vec![("Cache-Control", "no-store".to_owned())];
                if let Some(etag) = reply.etag {
                    headers.push(("ETag", etag));
                }
                crate::engine::ApiResponse {
                    status: reply.status,
                    content_type: reply.content_type,
                    body: reply.body,
                    download_name: None,
                    headers,
                }
            }
            Err(()) => crate::server::wire::framing::error_response(503, "fleet_unavailable"),
        },
    )
}

pub(crate) fn is_fleet_api_bearer(value: &str) -> bool {
    let Some((scheme, token)) = value.trim().split_once(' ') else {
        return false;
    };
    scheme.eq_ignore_ascii_case("bearer") && token.trim_start().starts_with("kiln_")
}

pub(crate) fn api_admission(
    request: &crate::server::wire::framing::Request,
    origin: &str,
    principal: Option<&crate::access::Principal>,
) -> Result<(), (u16, &'static str)> {
    if principal.is_none() {
        return Err((401, "unauthorized"));
    }
    if request.method == "POST" {
        if crate::server::wire::framing::header(request, "origin") != Some(origin) {
            return Err((403, "origin_required"));
        }
        if !crate::server::wire::framing::json_content(request) {
            return Err((415, "json_required"));
        }
        if principal.is_some_and(|principal| principal.role == crate::engine::Role::Viewer)
            && request.target != "/api/work/commands"
            && request.target != "/api/code-review/commands"
        {
            return Err((403, "operator_required"));
        }
    }
    Ok(())
}

pub(crate) fn denied(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
    status: u16,
    code: &str,
) -> crate::engine::ApiResponse {
    match context.engine.lock() {
        Ok(mut engine) => {
            match engine.record_denial(&request.method, &request.target, principal, code) {
                Ok(()) => crate::server::wire::framing::error_response(status, code),
                Err(_) => crate::server::wire::framing::error_response(503, "audit_unavailable"),
            }
        }
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}

// r[impl kiln.implementation.campaign.controls.scenario.roles]
/// Campaign start previews, inbox and commands. Authority refusals join the
/// existing denial audit; nothing reaches the campaign owner without a grant.
pub(crate) fn campaign_control_response(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let Some(controls) = context.campaign_controls else {
        return crate::server::wire::framing::error_response(
            503,
            "campaign_controls_not_configured",
        );
    };
    let Ok(now_ms) = crate::engine::host_time_ms() else {
        return crate::server::wire::framing::error_response(503, "clock_unavailable");
    };
    let result = controls.response(&crate::campaign_controls::ControlRequest {
        method: &request.method,
        target: &request.target,
        body: &request.body,
        principal: &principal.id,
        role: principal.role,
        now_ms,
    });
    let Some(code) = result.denial else {
        return result.response;
    };
    match context.engine.lock() {
        Ok(mut engine) => {
            match engine.record_denial(&request.method, &request.target, Some(principal), code) {
                Ok(()) => result.response,
                Err(_) => crate::server::wire::framing::error_response(503, "audit_unavailable"),
            }
        }
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}
