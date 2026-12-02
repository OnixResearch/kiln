pub(super) fn route_engine_api(
    path: &str,
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let is_rollup_read = request.method == "GET"
        && (path == "/api/runbooks/dispatches"
            || (path.starts_with("/api/runbooks/dispatches/") && path.ends_with("/rollup"))
            || (path.starts_with("/api/runbooks/fanouts/") && path.ends_with("/rollup")));
    let impl_work = if is_rollup_read {
        context
            .implementation_work
            .map(crate::rollups::load_implementation_work_index)
            .unwrap_or(crate::rollups::ImplementationWorkIndex::Unconfigured)
    } else {
        crate::rollups::ImplementationWorkIndex::Unconfigured
    };
    let fleet_snapshot = if request.method == "POST"
        && path.starts_with("/api/runbooks/")
        && (path.ends_with("/fanout")
            || path.ends_with("/preview")
            || (path.starts_with("/api/runbooks/fanouts/") && path.ends_with("/continue")))
    {
        context.fleet.map(|client| match client.live_claims() {
            Ok(claims) => crate::engine::FleetClaimsSnapshot::Available(claims),
            Err(()) => crate::engine::FleetClaimsSnapshot::Unavailable,
        })
    } else {
        None
    };
    match context.engine.lock() {
        Ok(mut engine) => {
            if let Some(snapshot) = fleet_snapshot {
                engine.set_fleet_claims_snapshot(snapshot);
            }
            let mut response = engine
                .api_as_with_work(
                    &request.method,
                    &request.target,
                    &request.body,
                    principal,
                    &impl_work,
                )
                .unwrap_or_else(|_| {
                    crate::server::wire::framing::error_response(503, "service_unavailable")
                });
            enrich_session_capabilities(request, context, &engine, &mut response);
            response
        }
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}

fn enrich_session_capabilities(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    engine: &crate::engine::Engine,
    response: &mut crate::engine::ApiResponse,
) {
    if request.method == "GET"
        && request.target == "/api/session"
        && request.body.is_empty()
        && response.status == 200
        && let Ok(mut session) = serde_json::from_slice::<serde_json::Value>(&response.body)
        && let Some(object) = session.as_object_mut()
    {
        let has_feeds = context.profile.feeds.is_some();
        let has_runbooks = engine.has_runbooks();
        let has_automation = engine.has_active_automation();
        object.insert(
            "feeds_configured".to_owned(),
            serde_json::Value::Bool(has_feeds),
        );
        object.insert(
            "capabilities".to_owned(),
            serde_json::json!({
                "feeds": has_feeds,
                "runbooks": has_runbooks,
                "inventory": context.inventory.is_some(),
                "campaign_controls": context.campaign_controls.is_some(),
                "automation": has_automation,
                "cairn_authoring": context.cairn_authoring.is_some(),
            }),
        );
        response.body = session.to_string().into_bytes();
    }
}
