//! Implementation projections, repository catalog, and domain store route dispatchers.

fn handle_repositories(
    req: &crate::app::net::http::Request,
    path: &str,
) -> crate::app::routes::DispatchResult {
    if path == "/api/repositories" {
        if let Some(err) = crate::app::routes::require_exact_get(
            req,
            path,
            "Repository catalog list requires GET",
            "Repository list takes no query",
        ) {
            return Ok(Some(err));
        }
        return Ok(Some(crate::app::json(
            200,
            crate::data::repos::catalog_json(crate::app::now_ms()?),
        )));
    }
    if path == "/api/repositories/refresh" {
        if req.method != "POST" {
            return Ok(Some(crate::app::error(
                405,
                "Repository refresh requires POST",
            )));
        }
        return Ok(Some(crate::app::json(
            200,
            crate::data::repos::catalog_json(crate::app::now_ms()?),
        )));
    }
    Ok(None)
}

pub(crate) fn handle_implementation(
    ws: &mut crate::app::runtime::Workspace,
    req: &crate::app::net::http::Request,
    path: &str,
    principal: &kiln_web_service::access::Principal,
) -> crate::app::routes::DispatchResult {
    // r[impl kiln.inventory.consumers]
    if path == "/api/inventory" {
        return Ok(Some(crate::state::inv::response(&req.method, &req.target)?));
    }
    if path == "/api/implementation/attention" {
        if let Some(err) = crate::app::routes::require_exact_get(
            req,
            path,
            "Attention projection is read-only",
            "Invalid attention query",
        ) {
            return Ok(Some(err));
        }
        return Ok(Some(crate::app::json(
            200,
            crate::data::inbox::payload_json(ws, crate::app::now_ms()?, principal)?,
        )));
    }
    if path == "/api/implementation/admission" {
        if let Some(err) = crate::app::routes::require_exact_get(
            req,
            path,
            "Admission projection is read-only",
            "Invalid admission query",
        ) {
            return Ok(Some(err));
        }
        return Ok(Some(crate::app::json(
            200,
            crate::data::admission::payload_json(crate::app::now_ms()?),
        )));
    }
    if path == "/api/implementation/campaigns" {
        if req.method != "GET" {
            return Ok(Some(crate::app::error(
                405,
                "Campaign projections are read-only",
            )));
        }
        if req.target == "/api/implementation/campaigns" {
            return Ok(Some(crate::app::json(
                200,
                crate::data::index::campaign_summaries(&ws.campaign)?,
            )));
        }
        return Ok(Some(crate::state::camp::controls::response(
            &ws.campaign,
            &req.method,
            &req.target,
        )?));
    }
    handle_repositories(req, path)
}

fn handle_review_and_browse(
    ws: &mut crate::app::runtime::Workspace,
    req: &crate::app::net::http::Request,
    path: &str,
) -> crate::app::routes::DispatchResult {
    if path == "/api/code-review" || path.starts_with("/api/code-review/") {
        let ci = crate::state::critique::facts::read(&mut ws.ci.engine)?;
        return Ok(Some(ws.review.workspace.response(
            &req.method,
            &req.target,
            &req.body,
            kiln_web_service::code_review::RequestContext {
                role: kiln_web_service::engine::Role::Operator,
                principal: crate::app::ACTOR,
                now_ms: i64::try_from(crate::app::now_ms()?)?,
                ci: &ci,
            },
        )));
    }
    if path == "/api/sources" || path.starts_with("/api/sources/") {
        return Ok(Some(ws.review.sources.response(
            &req.method,
            &req.target,
            &req.body,
            kiln_web_service::engine::Role::Operator,
        )));
    }
    if path == "/api/reviews" || path.starts_with("/api/reviews/") {
        return Ok(Some(ws.review.receipts.response(
            &req.method,
            &req.target,
            &req.body,
            kiln_web_service::engine::Role::Operator,
        )));
    }
    if path == "/api/cobs" || path.starts_with("/api/cobs/") {
        return Ok(Some(ws.review.cobs.response(
            &req.method,
            &req.target,
            &req.body,
            kiln_web_service::engine::Role::Operator,
        )));
    }
    Ok(None)
}

pub(crate) fn handle_domains(
    ws: &mut crate::app::runtime::Workspace,
    req: &crate::app::net::http::Request,
    path: &str,
) -> crate::app::routes::DispatchResult {
    if kiln_web_service::campaign_controls::ROUTES.contains(&path) {
        return Ok(Some(
            ws.campaign_controls
                .response(&kiln_web_service::campaign_controls::ControlRequest {
                    method: &req.method,
                    target: &req.target,
                    body: &req.body,
                    principal: crate::app::ACTOR,
                    role: kiln_web_service::engine::Role::Operator,
                    now_ms: crate::app::now_ms()?,
                })
                .response,
        ));
    }
    // r[impl kiln.cairn.workspace.scenario.example] The real Cairn workspace shell over the synthetic stores.
    // r[impl kiln.cairn.workspace.agents.scenario.source] Its agents section reads the synthetic inventory.
    if kiln_web_service::cairn_workspace::http::ROUTES.contains(&path) {
        return Ok(Some(kiln_web_service::cairn_workspace::http::response(
            Some(&ws.campaign),
            &req.method,
            &req.target,
            kiln_web_service::engine::Role::Operator,
            &crate::state::inv::cairn_observation,
        )));
    }
    if path.starts_with("/api/feeds") || path.starts_with("/feeds") {
        return Ok(Some(ws.feeds.response(
            &req.method,
            &req.target,
            &req.body,
            &mut ws.ci.engine,
        )?));
    }
    if path == "/api/work" || path.starts_with("/api/work/") {
        return Ok(Some(ws.work.workspace.response_with_ci(
            &req.method,
            &req.target,
            &req.body,
            kiln_web_service::engine::Role::Operator,
            crate::app::ACTOR,
            i64::try_from(crate::app::now_ms()?)?,
            &ws.ci.engine.work_ci_facts(),
        )));
    }
    handle_review_and_browse(ws, req, path)
}
