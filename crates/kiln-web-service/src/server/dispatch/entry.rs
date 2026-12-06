pub(crate) fn route(
    request: crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    repository_catalog: &crate::repository_catalog::CatalogService,
) -> crate::engine::ApiResponse {
    let principal = match crate::server::wire::syncio::authenticate_http(&request, context) {
        Ok(principal) => principal,
        Err(response) => return response,
    };
    if let Some(oidc_path) = super::oidc::match_oidc_well_known_path(&request.target) {
        return super::oidc::proxy_oidc_well_known(&request, context.fleet, oidc_path);
    }
    let is_read_method = request.method == "GET" || request.method == "HEAD";
    if is_read_method && (request.target == "/badges" || request.target.starts_with("/badges/")) {
        return super::api::badge_response_for_target(&request, context, principal.as_ref());
    }
    // Canonical badges admit anonymous readers of public repositories, so
    // they are decided before the authenticated `/api/` admission.
    if is_read_method && request.target.starts_with(crate::badges::CANONICAL_BADGE_PREFIX) {
        return super::api::canonical_badge_response_for_target(
            &request,
            context,
            principal.as_ref(),
        );
    }
    if is_read_method
        && (request.target.starts_with("/feeds.xml")
            || request.target.starts_with("/feeds.rss")
            || request.target.starts_with("/feeds.opml")
            || request.target.starts_with("/feeds/"))
    {
        return super::syndication::feed_publication(&request, context);
    }
    if let Some(id) = crate::server::wire::framing::trigger_id(&request) {
        return route_signed_trigger(&request, context, principal.as_ref(), id);
    }
    if is_read_method
        && (request.target == "/fleet/swarms" || request.target.starts_with("/fleet/swarms/"))
    {
        return super::bridge::swarm_html_response(&request, context, principal.as_ref());
    }
    if is_read_method {
        let (cockpit_path, cockpit_query) = request
            .target
            .split_once('?')
            .map_or((request.target.as_str(), None), |(path, query)| {
                (path, Some(query))
            });
        if cockpit_path == crate::cockpit::ROUTE {
            return super::panel::ops::route_cockpit_get(
                &request,
                context,
                principal.as_ref(),
                cockpit_query,
            );
        }
    }
    if request.method == "POST" && request.target == crate::cockpit::ACTION_ROUTE {
        return super::panel::ops::route_cockpit_post(&request, context, principal.as_ref());
    }
    if request.target.starts_with("/api/") {
        return route_api(&request, context, repository_catalog, principal.as_ref());
    }
    if is_read_method {
        return route_static_or_health(&request);
    }
    crate::server::wire::framing::error_response(405, "method_denied")
}

fn route_signed_trigger(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: Option<&crate::access::Principal>,
    id: &str,
) -> crate::engine::ApiResponse {
    if crate::server::wire::framing::header(request, "authorization").is_some()
        || crate::server::wire::framing::header(request, "x-kiln-proxy-key").is_some()
        || crate::server::wire::framing::header(request, "x-kiln-principal").is_some()
    {
        return super::bridge::denied(request, context, principal, 403, "trigger_identity_denied");
    }
    if !crate::server::wire::framing::json_content(request) {
        return super::bridge::denied(request, context, None, 415, "json_required");
    }
    let (Some(delivery), Some(event), Some(signature)) = (
        crate::server::wire::framing::header(request, "x-github-delivery"),
        crate::server::wire::framing::header(request, "x-github-event"),
        crate::server::wire::framing::header(request, "x-hub-signature-256"),
    ) else {
        return super::bridge::denied(request, context, None, 401, "signature_required");
    };
    let headers = kiln_adapter_github::events::DeliveryHeaders {
        delivery: delivery.to_owned(),
        event: event.to_owned(),
        signature: signature.to_owned(),
    };
    match context.engine.lock() {
        Ok(mut engine) => engine
            .automation_trigger(id, &headers, &request.body)
            .unwrap_or_else(|_| {
                crate::server::wire::framing::error_response(503, "service_unavailable")
            }),
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}

fn route_api(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    repository_catalog: &crate::repository_catalog::CatalogService,
    principal: Option<&crate::access::Principal>,
) -> crate::engine::ApiResponse {
    if let Err((status, code)) =
        super::bridge::api_admission(request, &context.profile.origin, principal)
    {
        return super::bridge::denied(request, context, principal, status, code);
    }
    let Some(principal) = principal else {
        return crate::server::wire::framing::error_response(401, "unauthorized");
    };
    let path = request
        .target
        .split_once('?')
        .map_or(request.target.as_str(), |(path, _)| path);
    if let Some(resp) = super::coreapi::try_route_implementation(path, request, context, principal)
    {
        return resp;
    }
    if let Some(resp) = super::coreapi::try_route_fleet_and_repos(
        path,
        request,
        context,
        repository_catalog,
        principal,
    ) {
        return resp;
    }
    if let Some(resp) =
        super::coreapi::try_route_cairn_and_controls(path, request, context, principal)
    {
        return resp;
    }
    if let Some(resp) = super::api::try_route_review_and_work(path, request, context, principal) {
        return resp;
    }
    if let Some(resp) = try_route_authoring_and_eval(path, request, context, principal) {
        return resp;
    }
    if path == crate::mantle::STATUS_ROUTE {
        return crate::mantle::status_response(request, context.mantle, context.fleet, principal);
    }
    if path == crate::mantle::CANARY_ROUTE {
        return crate::mantle::canary_response(request, context.mantle, context.fleet, principal);
    }
    if path == crate::mantle::BUILD_ROUTE {
        return crate::mantle::build_response(request, context.mantle, context.fleet, principal);
    }
    if path == crate::mantle::DIFF_ROUTE {
        return crate::mantle::diff_response(request, context.mantle, principal);
    }
    if path == crate::cockpit::EVENTS_ROUTE {
        return crate::server::bus::sse::cockpit_events_response(request, context, principal);
    }
    if path == crate::pulse::PULSE_ROUTE {
        return crate::pulse::pulse_response(request, context, principal);
    }
    if path == crate::ci_projection::MATRIX_ROUTE {
        return super::api::matrix_response_for_request(request, context, principal);
    }
    super::coreapi::route_engine_api(path, request, context, principal)
}

fn try_route_authoring_and_eval(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if let Some(resp) = try_route_lattice(path, request, context, principal) {
        return Some(resp);
    }
    if path == crate::egglog_verify::ROUTE {
        if principal.role != crate::engine::Role::Operator {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "operator_required",
            ));
        }
        return Some(crate::egglog_verify::response(
            &request.method,
            &request.body,
        ));
    }
    if path == crate::cockpit::EVALUATE_ROUTE {
        if principal.role == crate::engine::Role::Worker {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "cockpit_forbidden",
            ));
        }
        return Some(crate::cockpit::evaluate_response(
            &request.method,
            &request.body,
        ));
    }
    None
}

fn try_route_lattice(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if path == crate::lattice_drafts::ROUTE {
        if context.profile.restricted_projection || principal.role != crate::engine::Role::Operator
        {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "lattice_draft_forbidden",
            ));
        }
        if request.target != path {
            return Some(crate::server::wire::framing::error_response(
                400,
                "lattice_draft_query_denied",
            ));
        }
        let Some(owner) = context.lattice_drafts else {
            return Some(crate::server::wire::framing::error_response(
                503,
                "lattice_draft_not_configured",
            ));
        };
        return Some(owner.response(&request.method, &request.body, principal.role));
    }
    if path == crate::lattice_authoring::ROUTE {
        if context.profile.restricted_projection || principal.role != crate::engine::Role::Operator
        {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "lattice_source_forbidden",
            ));
        }
        return Some(crate::lattice_authoring::response(
            context.lattice_sources,
            &request.method,
            &request.target,
            &request.body,
            principal.role,
        ));
    }
    None
}

fn route_static_or_health(
    request: &crate::server::wire::framing::Request,
) -> crate::engine::ApiResponse {
    let path = request
        .target
        .split_once('?')
        .map_or(request.target.as_str(), |(path, _)| path);
    // r[impl kiln.web.deploy.runtime] Minimal health exposes no private state.
    if path == "/healthz" {
        return crate::engine::ApiResponse {
            status: 200,
            content_type: "application/json",
            body: b"{\"status\":\"ok\"}".to_vec(),
            download_name: None,
            headers: Vec::new(),
        };
    }
    // r[impl kiln.web.static_asset_caching_and_compression]
    // r[impl kiln.dashboard.cobs.view]
    // r[impl kiln.dashboard.cobs.view.scenario.restore]
    // r[impl kiln.dashboard.cobs.view.scenario.cleared]
    crate::server::wire::bundle::serve(
        path,
        crate::server::wire::framing::header(request, "accept-encoding"),
        crate::server::wire::framing::header(request, "if-none-match"),
    )
    .unwrap_or_else(|| crate::server::wire::framing::error_response(404, "not_found"))
}
