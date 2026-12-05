/// Bounded per-client SSE frame buffer for async `/api/events` and
/// `/api/fleet/watch` streams.
pub const ASYNC_SSE_STREAM_CHANNEL_CAPACITY: usize = 64;

pub(crate) enum AsyncSseRoute {
    Events,
    FleetEvents,
    FleetWatch,
    CockpitEvents,
}

pub(crate) fn classify_async_sse_route(
    http_req: &kiln_http_shell::HttpRequest,
    is_fleet_configured: bool,
) -> Option<AsyncSseRoute> {
    if http_req.method != "GET" {
        return None;
    }
    match http_req.path.as_str() {
        "/api/events" => Some(AsyncSseRoute::Events),
        "/api/fleet/events" => Some(AsyncSseRoute::FleetEvents),
        crate::cockpit::EVENTS_ROUTE => Some(AsyncSseRoute::CockpitEvents),
        "/api/fleet/watch" => {
            let is_sse_requested = http_req.query.as_deref().is_some_and(|raw| {
                raw.split('&')
                    .any(|pair| pair.split_once('=') == Some(("format", "sse")))
            });
            let is_json_requested = http_req.query.as_deref().is_some_and(|raw| {
                raw.split('&')
                    .any(|pair| pair.split_once('=') == Some(("format", "json")))
            });
            if is_sse_requested || (!is_json_requested && !is_fleet_configured) {
                Some(AsyncSseRoute::FleetWatch)
            } else {
                None
            }
        }
        _ => None,
    }
}

pub(crate) struct AsyncSseReady {
    ready_payload: String,
    event_name: &'static str,
}

pub(crate) struct SseDispatchInput {
    pub(crate) context: std::sync::Arc<super::state::ServiceContext>,
    pub(crate) pool: kiln_http_shell::blocking_pool::BlockingPool,
    pub(crate) watch_hub: kiln_http_shell::watch_hub::WatchHub<String>,
    pub(crate) sse_shutdown: tokio::sync::watch::Receiver<bool>,
    pub(crate) sse_tasks: std::sync::Arc<tokio::sync::Mutex<tokio::task::JoinSet<()>>>,
    pub(crate) http_req: kiln_http_shell::HttpRequest,
    pub(crate) sse_route: AsyncSseRoute,
}

pub(crate) async fn handle_async_sse_route(
    input: SseDispatchInput,
) -> kiln_http_shell::async_server::AsyncHttpResponse {
    let request =
        super::asyncnet::convert::shell_request_to_internal(input.http_req, &input.context);
    let is_cockpit_stream = matches!(input.sse_route, AsyncSseRoute::CockpitEvents);
    let ctx_for_auth = std::sync::Arc::clone(&input.context);

    let admitted = match input
        .pool
        .read(move || admit_async_sse(&request, &ctx_for_auth, input.sse_route))
        .await
    {
        Ok(result) => result,
        Err(pool_error) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                pool_error.into_http_response(),
            );
        }
    };

    let ready = match admitted {
        Ok(ready) => ready,
        Err(response) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                super::asyncnet::convert::api_response_to_shell(response),
            );
        }
    };

    let subscription = match input.watch_hub.subscribe() {
        Ok(subscription) => subscription,
        Err(error) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                error.into_http_response(),
            );
        }
    };

    let (sender, stream_handle) =
        kiln_http_shell::async_server::SseStreamHandle::channel(ASYNC_SSE_STREAM_CHANNEL_CAPACITY);
    let mut tasks = input.sse_tasks.lock().await;
    while tasks.try_join_next().is_some() {}
    if is_cockpit_stream {
        let _abort_handle = tasks.spawn(pump_cockpit_sse_stream(
            sender,
            input.context,
            subscription,
            input.sse_shutdown,
        ));
    } else {
        let _abort_handle = tasks.spawn(pump_async_sse_stream(
            sender,
            ready,
            subscription,
            input.sse_shutdown,
        ));
    }

    kiln_http_shell::async_server::AsyncHttpResponse::SseStream(stream_handle)
}

async fn pump_cockpit_sse_stream(
    sender: kiln_http_shell::async_server::SseStreamSender,
    context: std::sync::Arc<super::state::ServiceContext>,
    mut subscription: kiln_http_shell::watch_hub::WatchSubscription<String>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let emit_snapshot = |ctx: &super::state::ServiceContext| {
        let observed_at_ms = crate::host::wall_ms();
        let mantle = ctx.mantle.status_snapshot(ctx.fleet.as_ref());
        let pulse =
            crate::pulse::collect_pulse_snapshot(ctx.fleet.as_ref(), &mantle, observed_at_ms);
        let pulse_payload = crate::server::bus::sse::encode_fleet_pulse_payload(&pulse);
        let (ci_ver, fleet_ver) = ctx.events.versions_snapshot();
        let frames = crate::server::bus::sse::build_cockpit_event_frames(
            &mantle,
            ctx.fleet.is_some(),
            ci_ver,
            fleet_ver.as_deref(),
            observed_at_ms,
        );
        (frames, pulse_payload)
    };
    let (initial, initial_pulse) = emit_snapshot(&context);
    if sender
        .send_event(Some("mantle_status"), &initial.mantle_status)
        .await
        .is_err()
        || sender
            .send_event(Some("fleet_summary"), &initial.fleet_summary)
            .await
            .is_err()
        || sender
            .send_event(Some(crate::pulse::PULSE_SSE_EVENT), &initial_pulse)
            .await
            .is_err()
        || sender
            .send_event(Some("heartbeat"), &initial.heartbeat)
            .await
            .is_err()
    {
        return;
    }
    let mut heartbeat = tokio::time::interval(std::time::Duration::from_millis(
        crate::server::bus::sse::COCKPIT_SSE_HEARTBEAT_INTERVAL_MS,
    ));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let _first_tick = heartbeat.tick().await;
    loop {
        tokio::select! {
            biased;
            _ = wait_for_sse_shutdown(&mut shutdown) => break,
            item = subscription.recv() => {
                match item {
                    Some(_) => {
                        let (frames, pulse_payload) = emit_snapshot(&context);
                        if sender.send_event(Some("mantle_status"), &frames.mantle_status).await.is_err()
                            || sender.send_event(Some("fleet_summary"), &frames.fleet_summary).await.is_err()
                            || sender.send_event(Some(crate::pulse::PULSE_SSE_EVENT), &pulse_payload).await.is_err()
                        {
                            break;
                        }
                    }
                    None => break,
                }
            }
            _ = heartbeat.tick() => {
                let (frames, pulse_payload) = emit_snapshot(&context);
                if sender.send_event(Some(crate::pulse::PULSE_SSE_EVENT), &pulse_payload).await.is_err()
                    || sender.send_event(Some("heartbeat"), &frames.heartbeat).await.is_err()
                {
                    break;
                }
            }
        }
    }
}

async fn pump_async_sse_stream(
    sender: kiln_http_shell::async_server::SseStreamSender,
    ready: AsyncSseReady,
    mut subscription: kiln_http_shell::watch_hub::WatchSubscription<String>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    if sender
        .send_event(Some("ready"), &ready.ready_payload)
        .await
        .is_err()
    {
        return;
    }
    let mut keepalive = tokio::time::interval(crate::server::bus::model::SSE_KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let _first_tick = keepalive.tick().await;
    loop {
        tokio::select! {
            biased;
            _ = wait_for_sse_shutdown(&mut shutdown) => break,
            item = subscription.recv() => {
                if !forward_watch_item(&sender, ready.event_name, item).await {
                    break;
                }
            }
            _ = keepalive.tick() => {
                if sender.send_event(Some("keepalive"), "{}").await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn wait_for_sse_shutdown(shutdown: &mut tokio::sync::watch::Receiver<bool>) {
    if shutdown
        .wait_for(|is_shutting_down| *is_shutting_down)
        .await
        .is_err()
    {
        // Shutdown sender dropped; treat as shutdown signal.
    }
}

async fn forward_watch_item(
    sender: &kiln_http_shell::async_server::SseStreamSender,
    event_name: &'static str,
    item: Option<kiln_http_shell::watch_hub::WatchItem<String>>,
) -> bool {
    match item {
        Some(kiln_http_shell::watch_hub::WatchItem::Event(payload)) => {
            sender.send_event(Some(event_name), &payload).await.is_ok()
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
                // Client already disconnected before resync frame.
            }
            false
        }
        None => false,
    }
}

fn admit_async_sse(
    request: &super::framing::Request,
    context: &super::state::ServiceContext,
    sse_route: AsyncSseRoute,
) -> Result<AsyncSseReady, crate::engine::ApiResponse> {
    let ctx = context.as_context();
    let principal = match super::syncio::authenticate_http(request, &ctx) {
        Ok(Some(principal)) => principal,
        Ok(None) => return Err(super::framing::error_response(401, "unauthorized")),
        Err(response) => return Err(response),
    };
    if principal.role == crate::engine::Role::Worker {
        let code = match sse_route {
            AsyncSseRoute::Events => "events_forbidden",
            AsyncSseRoute::FleetEvents | AsyncSseRoute::FleetWatch => "fleet_read_only",
            AsyncSseRoute::CockpitEvents => "cockpit_events_forbidden",
        };
        return Err(crate::server::dispatch::bridge::denied(
            request,
            &ctx,
            Some(&principal),
            403,
            code,
        ));
    }
    if let Err((status, code)) = crate::server::dispatch::bridge::api_admission(
        request,
        &ctx.profile.origin,
        Some(&principal),
    ) {
        return Err(crate::server::dispatch::bridge::denied(
            request,
            &ctx,
            Some(&principal),
            status,
            code,
        ));
    }
    let (ci_version, fleet_version) = context.events.versions_snapshot();
    build_sse_ready_payload(request, context, sse_route, ci_version, fleet_version)
}

fn build_sse_ready_payload(
    request: &super::framing::Request,
    context: &super::state::ServiceContext,
    sse_route: AsyncSseRoute,
    ci_version: u64,
    fleet_version: Option<String>,
) -> Result<AsyncSseReady, crate::engine::ApiResponse> {
    match sse_route {
        AsyncSseRoute::Events => {
            let Ok([is_ci, is_fleet, is_cairn, is_attention]) =
                crate::server::bus::sse::parse_channels(&request.target)
            else {
                return Err(super::framing::error_response(400, "events_query_invalid"));
            };
            let channel_names: Vec<&'static str> = [
                is_ci.then_some("ci"),
                is_fleet.then_some("fleet"),
                is_cairn.then_some("cairn"),
                is_attention.then_some("attention"),
            ]
            .into_iter()
            .flatten()
            .collect();
            let ready_payload = serde_json::json!({
                "schema": crate::server::bus::model::EVENT_HUB_SCHEMA,
                "channels": channel_names,
                "fleet_configured": context.fleet.is_some(),
                "cairn_configured": context.implementation_work.is_some(),
                "ci_version": ci_version,
                "fleet_version": fleet_version,
            })
            .to_string();
            Ok(AsyncSseReady {
                ready_payload,
                event_name: "event",
            })
        }
        AsyncSseRoute::FleetEvents => {
            let Ok(after) = crate::server::bus::sse::event_after(&request.target) else {
                return Err(super::framing::error_response(400, "fleet_after_invalid"));
            };
            let ready_payload = serde_json::json!({
                "schema": crate::server::bus::model::EVENT_HUB_SCHEMA,
                "channels": ["fleet"],
                "after": after,
                "fleet_configured": context.fleet.is_some(),
                "fleet_version": fleet_version,
            })
            .to_string();
            Ok(AsyncSseReady {
                ready_payload,
                event_name: "snapshot",
            })
        }
        AsyncSseRoute::FleetWatch => {
            let Some(upstream) = crate::fleet::upstream_path(&request.method, &request.target)
            else {
                return Err(super::framing::error_response(404, "fleet_route_denied"));
            };
            let ready_payload = serde_json::json!({
                "schema": crate::server::bus::model::EVENT_HUB_SCHEMA,
                "route": upstream,
                "fleet_configured": context.fleet.is_some(),
                "fleet_version": fleet_version,
            })
            .to_string();
            Ok(AsyncSseReady {
                ready_payload,
                event_name: "watch",
            })
        }
        AsyncSseRoute::CockpitEvents => Ok(AsyncSseReady {
            ready_payload: String::new(),
            event_name: "mantle_status",
        }),
    }
}
