#[derive(Clone)]
pub(super) struct AsyncDispatchState {
    pub(super) context: std::sync::Arc<crate::server::wire::state::ServiceContext>,
    pub(super) pool: kiln_http_shell::blocking_pool::BlockingPool,
    pub(super) watch_hub: kiln_http_shell::watch_hub::WatchHub<String>,
    pub(super) sse_shutdown: tokio::sync::watch::Receiver<bool>,
    pub(super) sse_tasks: std::sync::Arc<tokio::sync::Mutex<tokio::task::JoinSet<()>>>,
}

pub(crate) fn shell_request_to_internal(
    http_req: kiln_http_shell::HttpRequest,
    context: &crate::server::wire::state::ServiceContext,
) -> crate::server::wire::framing::Request {
    let target = match http_req.query {
        Some(query) => format!("{}?{query}", http_req.path),
        None => http_req.path,
    };
    let mut headers = std::collections::BTreeMap::new();
    headers.insert("host".to_owned(), context.expected_host().to_owned());
    if let Some(auth) = http_req.authorization {
        headers.insert("authorization".to_owned(), auth);
    }
    if let Some(if_none_match) = http_req.if_none_match {
        headers.insert("if-none-match".to_owned(), if_none_match);
    }
    if http_req.method == "POST" {
        headers.insert("origin".to_owned(), context.profile.origin.clone());
        headers.insert("content-type".to_owned(), "application/json".to_owned());
    }
    crate::server::wire::framing::Request {
        method: http_req.method,
        target,
        body: http_req.body,
        headers,
    }
}

pub(crate) fn api_response_to_shell(
    response: crate::engine::ApiResponse,
) -> kiln_http_shell::HttpResponse {
    let location = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("location"))
        .map(|(_, value)| value.clone());
    let etag = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("etag"))
        .map(|(_, value)| value.clone());
    if response.status == 304 {
        return kiln_http_shell::HttpResponse {
            status: 304,
            body: serde_json::Value::Null,
            html: None,
            text: None,
            sse: None,
            location,
            etag,
        };
    }
    if response.content_type.starts_with("application/json")
        && let Ok(value) = serde_json::from_slice(&response.body)
    {
        return kiln_http_shell::HttpResponse {
            status: response.status,
            body: value,
            html: None,
            text: None,
            sse: None,
            location,
            etag,
        };
    }
    let body_text = String::from_utf8_lossy(&response.body).into_owned();
    let (html, sse, text) = if response.content_type.starts_with("text/html") {
        (Some(body_text), None, None)
    } else if response.content_type.starts_with("text/event-stream") {
        (None, Some(body_text), None)
    } else {
        (None, None, Some(body_text))
    };
    kiln_http_shell::HttpResponse {
        status: response.status,
        body: serde_json::Value::Null,
        html,
        text,
        sse,
        location,
        etag,
    }
}

pub(super) async fn dispatch_async_web_request(
    state: AsyncDispatchState,
    http_req: kiln_http_shell::HttpRequest,
) -> kiln_http_shell::async_server::AsyncHttpResponse {
    if let Some(sse_route) = crate::server::wire::asyncsse::classify_async_sse_route(
        &http_req,
        state.context.fleet.is_some(),
    ) {
        return crate::server::wire::asyncsse::handle_async_sse_route(
            crate::server::wire::asyncsse::SseDispatchInput {
                context: state.context,
                pool: state.pool,
                watch_hub: state.watch_hub,
                sse_shutdown: state.sse_shutdown,
                sse_tasks: state.sse_tasks,
                http_req,
                sse_route,
            },
        )
        .await;
    }

    let is_read = matches!(http_req.method.as_str(), "GET" | "HEAD");
    let method_label = http_req.method.clone();
    let path_label = http_req.path.clone();
    let is_repo_mutation = !is_read
        && (path_label == "/api/repositories" || path_label.starts_with("/api/repositories/"));
    let request = shell_request_to_internal(http_req, &state.context);
    let ctx_for_work = std::sync::Arc::clone(&state.context);

    let outcome = run_pooled_route(
        &state.pool,
        ctx_for_work,
        request,
        is_read,
        is_repo_mutation,
    )
    .await;

    match outcome {
        Ok(response) => {
            if !is_read
                && (200..300).contains(&response.status)
                && state.watch_hub.active_subscribers() > 0
            {
                let payload = serde_json::json!({
                    "method": method_label,
                    "path": path_label,
                    "status": response.status,
                })
                .to_string();
                let _published = state.watch_hub.publish(payload);
            }
            kiln_http_shell::async_server::AsyncHttpResponse::Buffered(api_response_to_shell(
                response,
            ))
        }
        Err(pool_error) => kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
            pool_error.into_http_response(),
        ),
    }
}

async fn run_pooled_route(
    pool: &kiln_http_shell::blocking_pool::BlockingPool,
    ctx_for_work: std::sync::Arc<crate::server::wire::state::ServiceContext>,
    request: crate::server::wire::framing::Request,
    is_read: bool,
    is_repo_mutation: bool,
) -> Result<crate::engine::ApiResponse, kiln_http_shell::blocking_pool::PoolError> {
    if is_read {
        pool.read(move || {
            crate::server::dispatch::entry::route(
                request,
                &ctx_for_work.as_context(),
                &ctx_for_work.repository_catalog,
            )
        })
        .await
    } else {
        pool.write(move || {
            let response = crate::server::dispatch::entry::route(
                request,
                &ctx_for_work.as_context(),
                &ctx_for_work.repository_catalog,
            );
            if (200..300).contains(&response.status) {
                if is_repo_mutation {
                    let version = ctx_for_work.repository_catalog.catalog_digest();
                    let payload = serde_json::json!({
                        "invalidated": true,
                        "version": version,
                    })
                    .to_string()
                    .into_bytes();
                    ctx_for_work.events.publish_repositories(version, payload);
                }
                ctx_for_work.events.wake_watcher();
            }
            response
        })
        .await
    }
}
