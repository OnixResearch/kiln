fn classify_feed_prepare_error(message: &str, default_code: &'static str) -> (u16, &'static str) {
    if message.contains("not configured") {
        (404, "feeds_disabled")
    } else if message.contains("bound") {
        (409, "feed_retention")
    } else {
        (400, default_code)
    }
}

pub(super) fn feed_api_import(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
) -> crate::engine::ApiResponse {
    let admitted = match context.engine.lock() {
        Ok(engine) => engine.prepare_feed_import(&request.body),
        Err(_) => {
            return crate::server::wire::framing::error_response(503, "service_unavailable");
        }
    };
    let admitted = match admitted {
        Ok(admitted) => admitted,
        Err(message) => {
            let (status, code) = classify_feed_prepare_error(&message, "feed_import_invalid");
            return crate::server::wire::framing::error_response(status, code);
        }
    };
    match context.engine.lock() {
        Ok(mut engine) => engine
            .finish_feed_import(admitted, &request.method, &request.target, principal)
            .unwrap_or_else(|_| {
                crate::server::wire::framing::error_response(503, "feed_state_unavailable")
            }),
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}

pub(super) fn feed_api_add(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
    profile: &crate::profile::FeedsProfile,
    now: u64,
) -> crate::engine::ApiResponse {
    let admitted = match context.engine.lock() {
        Ok(engine) => engine.prepare_feed_add(&request.body),
        Err(_) => {
            return crate::server::wire::framing::error_response(503, "service_unavailable");
        }
    };
    let admitted = match admitted {
        Ok(admitted) => admitted,
        Err(message) => {
            let (status, code) = classify_feed_prepare_error(&message, "feed_invalid");
            return crate::server::wire::framing::error_response(status, code);
        }
    };
    let url = admitted.url.clone();
    let fetched = crate::feeds::fetch(
        &url,
        crate::feeds::FetchOptions {
            max_bytes: profile.max_feed_bytes,
            max_entries: profile.max_entries_per_feed,
            max_redirects: profile.max_redirects,
            timeout_seconds: profile.timeout_seconds,
            allow_private: profile.allow_private_destinations,
            etag: None,
            last_modified: None,
        },
    );
    match context.engine.lock() {
        Ok(mut engine) => engine
            .finish_feed_add(
                admitted,
                fetched,
                now,
                &crate::engine::api::synd::schema::AuditCall {
                    method: &request.method,
                    target: &request.target,
                    principal,
                },
            )
            .unwrap_or_else(|_| {
                crate::server::wire::framing::error_response(503, "feed_state_unavailable")
            }),
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}

pub(super) fn feed_api_item_action(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
    path: &str,
    now: u64,
) -> crate::engine::ApiResponse {
    let Some(rest) = path.strip_prefix("/api/feeds/") else {
        return crate::server::wire::framing::error_response(404, "feed_route_invalid");
    };
    let mut parts = rest.split('/');
    let id = parts.next().unwrap_or_default();
    let action = parts.next();
    if id.is_empty() || parts.next().is_some() || request.method != "POST" {
        return crate::server::wire::framing::error_response(404, "feed_route_invalid");
    }
    match action {
        Some("enabled") => match context.engine.lock() {
            Ok(mut engine) => engine
                .set_feed_enabled(
                    id,
                    &request.body,
                    &request.method,
                    &request.target,
                    principal,
                )
                .unwrap_or_else(|_| {
                    crate::server::wire::framing::error_response(503, "feed_state_unavailable")
                }),
            Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
        },
        Some("label") => match context.engine.lock() {
            Ok(mut engine) => engine
                .rename_feed(
                    id,
                    &request.body,
                    &request.method,
                    &request.target,
                    principal,
                )
                .unwrap_or_else(|_| {
                    crate::server::wire::framing::error_response(503, "feed_state_unavailable")
                }),
            Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
        },
        Some("remove") => match context.engine.lock() {
            Ok(mut engine) => engine
                .remove_feed(id, &request.method, &request.target, principal)
                .unwrap_or_else(|_| {
                    crate::server::wire::framing::error_response(503, "feed_state_unavailable")
                }),
            Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
        },
        Some("refresh") => feed_api_refresh(request, context, principal, id, now),
        _ => crate::server::wire::framing::error_response(404, "feed_route_invalid"),
    }
}

fn feed_api_refresh(
    request: &crate::server::wire::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
    principal: &crate::access::Principal,
    id: &str,
    now: u64,
) -> crate::engine::ApiResponse {
    let Some(profile) = &context.profile.feeds else {
        return crate::server::wire::framing::error_response(404, "feeds_disabled");
    };
    let target = match context.engine.lock() {
        Ok(engine) => engine.feed_refresh_target(id),
        Err(_) => {
            return crate::server::wire::framing::error_response(503, "service_unavailable");
        }
    };
    let Some((url, etag, last_modified)) = target else {
        return crate::server::wire::framing::error_response(404, "feed_missing");
    };
    let fetched = crate::feeds::fetch(
        &url,
        crate::feeds::FetchOptions {
            max_bytes: profile.max_feed_bytes,
            max_entries: profile.max_entries_per_feed,
            max_redirects: profile.max_redirects,
            timeout_seconds: profile.timeout_seconds,
            allow_private: profile.allow_private_destinations,
            etag: etag.as_deref(),
            last_modified: last_modified.as_deref(),
        },
    );
    match context.engine.lock() {
        Ok(mut engine) => engine
            .finish_feed_refresh(
                id,
                fetched,
                now,
                &crate::engine::api::synd::schema::AuditCall {
                    method: &request.method,
                    target: &request.target,
                    principal,
                },
            )
            .unwrap_or_else(|_| {
                crate::server::wire::framing::error_response(503, "feed_state_unavailable")
            }),
        Err(_) => crate::server::wire::framing::error_response(503, "service_unavailable"),
    }
}
