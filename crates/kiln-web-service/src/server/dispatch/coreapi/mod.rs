mod engine;

pub(crate) fn route_engine_api(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    engine::route_engine_api(path, request, context, principal)
}

pub(crate) fn try_route_implementation(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if path == "/api/events" || path == "/api/fleet/events" {
        return Some(crate::server::wire::framing::error_response(
            405,
            "events_method_denied",
        ));
    }
    if path == "/api/delivery/environments" {
        return Some(super::api::delivery_environments_response(
            request, context, principal,
        ));
    }
    if path == "/api/inventory" {
        return Some(crate::server::inv::response(request, context, principal));
    }
    if path == "/api/implementation/attention" {
        return Some(crate::server::inv::attention_response(
            request, context, principal,
        ));
    }
    if path == "/api/implementation/reconcile-termination" {
        return Some(crate::server::inv::reconcile_termination_response(
            request, context, principal,
        ));
    }
    if path == "/api/implementation/plan-review" {
        return Some(crate::server::inv::plan_review_response(
            request, context, principal,
        ));
    }
    if path == "/api/implementation/plan-feedback" {
        return Some(crate::server::inv::plan_feedback_response(
            request, context, principal,
        ));
    }
    if path == "/api/implementation/admission" {
        return Some(crate::server::inv::admission_response(
            request, context, principal,
        ));
    }
    if path == "/api/implementation/admission/policy"
        || path == "/api/implementation/admission/shares"
    {
        return Some(crate::server::inv::admission_policy_response(
            request, context, principal,
        ));
    }
    if path.starts_with("/api/implementation/lifecycle/") {
        return Some(crate::server::inv::lifecycle_action_response(
            request, context, principal,
        ));
    }
    if path.starts_with("/api/implementation/campaigns/") && path.ends_with("/wake") {
        return Some(crate::server::inv::campaign_wake_response(
            request, context, principal,
        ));
    }
    if path == "/api/implementation/campaigns" {
        return Some(crate::server::inv::campaign_response(
            request, context, principal,
        ));
    }
    None
}

pub(crate) fn try_route_fleet_and_repos(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    repository_catalog: &crate::repository_catalog::CatalogService,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if path == "/api/fleet" || path.starts_with("/api/fleet/") {
        if principal.role == crate::engine::Role::Worker {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "fleet_read_only",
            ));
        }
        return Some(super::bridge::fleet_response(request, context, principal));
    }
    // r[impl kiln.web.repository_import_api]
    if path == "/api/repositories" || path.starts_with("/api/repositories/") {
        if principal.role == crate::engine::Role::Worker {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "repositories_forbidden",
            ));
        }
        return Some(repository_catalog.response(
            &request.method,
            &request.target,
            &request.body,
            principal.role,
            context.fleet,
        ));
    }
    None
}

pub(crate) fn try_route_cairn_and_controls(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if let Some(resp) = try_route_cairn_paths(path, request, context, principal) {
        return Some(resp);
    }
    if path == crate::dispatch_recovery::ROUTE {
        return Some(crate::dispatch_recovery::handle(
            &crate::dispatch_recovery::ResponseRequest {
                database: context.implementation_work,
                config: context.dispatch_recovery,
                method: &request.method,
                target: &request.target,
                role: principal.role,
                principal: &principal.id,
                post_body: &request.body,
            },
        ));
    }
    if path == "/api/implementation/runtime-evidence" {
        return Some(super::api::native_runtime_response(
            request,
            context.native_runtime_evidence,
            principal,
        ));
    }
    if path == crate::execution_artifacts::ROUTE {
        return Some(crate::execution_artifacts::handle(
            &crate::execution_artifacts::ArtifactHttpRequest {
                database: context.implementation_work,
                profile: context.execution_artifacts,
                method: &request.method,
                target: &request.target,
                role: principal.role,
                is_restricted_projection: context.profile.restricted_projection,
                body: &request.body,
            },
        ));
    }
    if crate::campaign_controls::ROUTES.contains(&path) {
        return Some(super::bridge::campaign_control_response(
            request, context, principal,
        ));
    }
    if path == "/api/feeds" || path.starts_with("/api/feeds/") {
        if principal.role == crate::engine::Role::Worker {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "feeds_forbidden",
            ));
        }
        return Some(super::syndication::feed_api(
            request, context, principal, path,
        ));
    }
    None
}

fn try_route_cairn_paths(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> Option<crate::engine::ApiResponse> {
    if matches!(
        path,
        crate::cairn_authoring::ROUTE | crate::cairn_authoring::ARTIFACT_ROUTE
    ) {
        if context.profile.restricted_projection || principal.role != crate::engine::Role::Operator
        {
            return Some(super::bridge::denied(
                request,
                context,
                Some(principal),
                403,
                "cairn_authoring_forbidden",
            ));
        }
        return Some(crate::cairn_authoring::response(
            context.cairn_authoring,
            &request.method,
            &request.target,
            &request.body,
            principal.role,
            context.profile.restricted_projection,
        ));
    }
    if crate::cairn_workspace::http::ROUTES.contains(&path) {
        if context.profile.restricted_projection {
            return Some(crate::cairn_workspace::http::restricted_response(
                context.implementation_work,
                &request.method,
                &request.target,
                principal.role,
                &|| crate::server::inv::cairn_observation(context, principal),
                None,
            ));
        }
        return Some(crate::cairn_workspace::http::response(
            context.implementation_work,
            &request.method,
            &request.target,
            principal.role,
            &|| crate::server::inv::cairn_observation(context, principal),
        ));
    }
    None
}
