//! Async HTTP request dispatch and live SSE watch fanout.

#[derive(Clone)]
pub(super) struct DispatchContext {
    pub(super) service: std::sync::Arc<crate::api::Service>,
    pub(super) pool: kiln_http_shell::blocking_pool::BlockingPool,
    pub(super) watch_hub: kiln_http_shell::watch_hub::WatchHub<String>,
    pub(super) sse_shutdown: tokio::sync::watch::Receiver<bool>,
    pub(super) sse_tasks: super::tasks::SseTaskTracker,
}

pub(super) async fn route_async_request(
    ctx: DispatchContext,
    http_req: kiln_http_shell::HttpRequest,
    peer: std::net::SocketAddr,
) -> kiln_http_shell::async_server::AsyncHttpResponse {
    let request = crate::http::Request::from(http_req);
    if super::query::is_live_sse_watch(&request) {
        return handle_live_sse_watch(ctx, request, peer).await;
    }
    if let Some((machine, pane_id)) = super::query::parse_pane_stream_target(&request) {
        let target = super::pane::TerminalTarget { machine, pane_id };
        return super::pane::handle_live_stream(ctx, request, peer, target).await;
    }

    let is_read = super::query::is_read_method(&request.method);
    let use_read_pool = is_read
        || ctx
            .service
            .cluster()
            .is_some_and(|cluster| !cluster.is_leader());
    let peer_ip = peer.ip();
    let service = std::sync::Arc::clone(&ctx.service);

    // Note: `service.handle` invokes `service.notify_watch()` on non-GET 2xx
    // responses, publishing real typed `WatchEvent` deltas from `fleet_watch_log`
    // onto the shared `WatchHub`. Followers never mutate SQLite inside HTTP
    // handlers (replicated mutations forward to the leader and apply on Raft's
    // dedicated apply thread), so running follower requests on the concurrent
    // reader pool avoids writer-permit head-of-line blocking during forwarding.
    let outcome = if use_read_pool {
        ctx.pool
            .read(move || service.handle(peer_ip, &request))
            .await
    } else {
        ctx.pool
            .write(move || service.handle(peer_ip, &request))
            .await
    };

    match outcome {
        Ok(response) => kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
            super::query::into_shell_response(response),
        ),
        Err(pool_error) => kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
            pool_error.into_http_response(),
        ),
    }
}

async fn handle_live_sse_watch(
    ctx: DispatchContext,
    request: crate::http::Request,
    peer: std::net::SocketAddr,
) -> kiln_http_shell::async_server::AsyncHttpResponse {
    let subscription = match ctx.watch_hub.subscribe() {
        Ok(subscription) => subscription,
        Err(error) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                error.into_http_response(),
            );
        }
    };

    let repo_filter = super::query::extract_watch_repo_filter(request.query.as_deref());
    let replay_request = crate::http::Request {
        method: request.method,
        path: request.path,
        query: request
            .query
            .as_deref()
            .map(super::query::rewrite_watch_replay_params),
        body: request.body,
        headers: request.headers,
        authorization: request.authorization,
        if_none_match: request.if_none_match,
    };
    let peer_ip = peer.ip();
    let service = std::sync::Arc::clone(&ctx.service);

    let replay_response = match ctx
        .pool
        .read(move || service.handle(peer_ip, &replay_request))
        .await
    {
        Ok(response) => response,
        Err(pool_error) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                pool_error.into_http_response(),
            );
        }
    };

    if replay_response.status != 200 {
        return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
            super::query::into_shell_response(replay_response),
        );
    }

    let replay_events = extract_replay_events(&replay_response.body);
    let head_rv = replay_response
        .body
        .get("head_rv")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let bookmark_json = replay_response
        .body
        .get("bookmark")
        .and_then(|value| serde_json::to_string(value).ok());

    let (sender, stream_handle) =
        kiln_http_shell::async_server::SseStreamHandle::channel(super::SSE_STREAM_CHANNEL_CAPACITY);
    let task = tokio::spawn(run_watch_sse_task(
        sender,
        subscription,
        ctx.sse_shutdown,
        replay_events,
        bookmark_json,
        head_rv,
        repo_filter,
    ));
    ctx.sse_tasks.track(task);

    kiln_http_shell::async_server::AsyncHttpResponse::SseStream(stream_handle)
}

fn extract_replay_events(body: &serde_json::Value) -> Vec<String> {
    body.get("events")
        .and_then(serde_json::Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::to_string(item).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn should_forward_live_event(
    payload: &str,
    last_sent_rv: &mut u64,
    repo_filter: Option<&str>,
) -> bool {
    let Ok(event) = serde_json::from_str::<kiln_fleet_core::watch::WatchEvent>(payload) else {
        return true;
    };
    if event.rv <= *last_sent_rv {
        return false;
    }
    *last_sent_rv = event.rv;
    match repo_filter {
        Some(needle) => {
            event.key.to_ascii_lowercase().contains(needle)
                || event
                    .payload_json
                    .as_deref()
                    .is_some_and(|json| json.to_ascii_lowercase().contains(needle))
        }
        None => true,
    }
}

// r[impl kiln.fleet.watch_log_delta_stream]
async fn run_watch_sse_task(
    sender: kiln_http_shell::async_server::SseStreamSender,
    mut subscription: kiln_http_shell::watch_hub::WatchSubscription<String>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    replay_events: Vec<String>,
    bookmark_json: Option<String>,
    mut last_sent_rv: u64,
    repo_filter: Option<String>,
) {
    for event_json in replay_events {
        if sender.send_event(Some("watch"), &event_json).await.is_err() {
            return;
        }
    }
    if let Some(bookmark) = bookmark_json
        && sender
            .send_event(Some("bookmark"), &bookmark)
            .await
            .is_err()
    {
        return;
    }
    let mut keepalive = tokio::time::interval(std::time::Duration::from_millis(
        kiln_fleet_core::watch::DEFAULT_WATCH_BOOKMARK_INTERVAL_MS,
    ));
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let _first_tick = keepalive.tick().await;
    loop {
        let tick = tokio::select! {
            biased;
            _ = shutdown.wait_for(|is_shutting_down| *is_shutting_down) => break,
            item = subscription.recv() => Some(item),
            _ = keepalive.tick() => None,
        };
        let Some(next_item) = tick else {
            if sender.send_comment("keepalive").await.is_err() {
                break;
            }
            continue;
        };
        match next_item {
            Some(kiln_http_shell::watch_hub::WatchItem::Event(payload)) => {
                if should_forward_live_event(&payload, &mut last_sent_rv, repo_filter.as_deref())
                    && sender.send_event(Some("watch"), &payload).await.is_err()
                {
                    break;
                }
            }
            Some(kiln_http_shell::watch_hub::WatchItem::ResyncRequired { lagged_count }) => {
                let resync = serde_json::json!({
                    "code": "resync_required",
                    "lagged_count": lagged_count,
                })
                .to_string();
                if sender
                    .send_event(Some("resync_required"), &resync)
                    .await
                    .is_err()
                {
                    // Subscriber closed before receiving the resync notice.
                }
                break;
            }
            None => break,
        }
    }
}
