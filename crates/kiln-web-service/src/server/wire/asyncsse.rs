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
        crate::pulse::EVENTS_ROUTE => Some(AsyncSseRoute::CockpitEvents),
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
    route: AsyncSseRouteKind,
    channels: [bool; 4],
    after: Option<String>,
}

#[derive(Clone, Copy)]
enum AsyncSseRouteKind {
    Events,
    FleetEvents,
    FleetWatch,
    CockpitEvents,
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

// r[impl kiln.web.multiplexed_sse_events]
pub(crate) async fn handle_async_sse_route(
    input: SseDispatchInput,
) -> kiln_http_shell::async_server::AsyncHttpResponse {
    let request = match super::asyncnet::convert::shell_request_to_internal(input.http_req) {
        Ok(request) => request,
        Err(response) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                super::asyncnet::convert::api_response_to_shell(response),
            );
        }
    };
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

    let (ready, hub_subscription, initial_snapshot) = match admitted {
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
    let stream_handle =
        stream_handle.with_headers(super::asyncnet::convert::web_security_headers(true));
    let mut tasks = input.sse_tasks.lock().await;
    while tasks.try_join_next().is_some() {}
    if is_cockpit_stream {
        let _abort_handle = tasks.spawn(pump_cockpit_sse_stream(
            sender,
            input.context,
            subscription,
            hub_subscription,
            input.sse_shutdown,
        ));
    } else {
        let _abort_handle = tasks.spawn(pump_async_sse_stream(
            sender,
            ready,
            initial_snapshot,
            subscription,
            hub_subscription,
            input.sse_shutdown,
        ));
    }

    kiln_http_shell::async_server::AsyncHttpResponse::SseStream(stream_handle)
}

// r[impl kiln.transport.async_sse_offload]
async fn run_cockpit_snapshot_offloaded<F, T>(collect: F) -> Option<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(collect).await.ok()
}

async fn collect_cockpit_snapshot(
    context: std::sync::Arc<super::state::ServiceContext>,
) -> Option<(crate::server::bus::sse::CockpitEventFrames, String)> {
    run_cockpit_snapshot_offloaded(move || {
        let observed_at_ms = crate::host::wall_ms();
        let mantle = context.mantle.status_snapshot(context.fleet.as_ref());
        let pulse = crate::pulse::collect_pulse_snapshot(
            context.fleet.as_ref(),
            &mantle,
            observed_at_ms,
        );
        let pulse_payload = crate::server::bus::sse::encode_fleet_pulse_payload(&pulse);
        let (ci_ver, fleet_ver) = context.events.versions_snapshot();
        let frames = crate::server::bus::sse::build_cockpit_event_frames(
            &mantle,
            context.fleet.is_some(),
            ci_ver,
            fleet_ver.as_deref(),
            observed_at_ms,
        );
        (frames, pulse_payload)
    })
    .await
}

async fn pump_cockpit_sse_stream(
    sender: kiln_http_shell::async_server::SseStreamSender,
    context: std::sync::Arc<super::state::ServiceContext>,
    mut subscription: kiln_http_shell::watch_hub::WatchSubscription<String>,
    mut hub_subscription: kiln_http_shell::watch_hub::WatchSubscription<
        crate::server::bus::model::BroadcastEvent,
    >,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let Some((initial, initial_pulse)) =
        collect_cockpit_snapshot(std::sync::Arc::clone(&context)).await
    else {
        return;
    };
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
                        let Some((frames, pulse_payload)) =
                            collect_cockpit_snapshot(std::sync::Arc::clone(&context)).await
                        else {
                            break;
                        };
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
            ev = hub_subscription.recv() => {
                match ev {
                    Some(_) => {
                        let Some((frames, pulse_payload)) =
                            collect_cockpit_snapshot(std::sync::Arc::clone(&context)).await
                        else {
                            break;
                        };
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
                let Some((frames, pulse_payload)) =
                    collect_cockpit_snapshot(std::sync::Arc::clone(&context)).await
                else {
                    break;
                };
                if sender.send_event(Some(crate::pulse::PULSE_SSE_EVENT), &pulse_payload).await.is_err()
                    || sender.send_event(Some("heartbeat"), &frames.heartbeat).await.is_err()
                {
                    break;
                }
            }
        }
    }
}

async fn emit_hub_event(
    sender: &kiln_http_shell::async_server::SseStreamSender,
    route: AsyncSseRouteKind,
    channels: [bool; 4],
    after: &mut Option<String>,
    event: crate::server::bus::model::BroadcastEvent,
) -> bool {
    let ch = event.channel_index();
    if !channels.get(ch).copied().unwrap_or(false) {
        return true;
    }
    match route {
        AsyncSseRouteKind::Events => {
            let Ok(text) = std::str::from_utf8(event.payload()) else {
                return true;
            };
            sender
                .send_event(Some(event.event_name()), text)
                .await
                .is_ok()
        }
        AsyncSseRouteKind::FleetEvents => match event {
            crate::server::bus::model::BroadcastEvent::Fleet { version, data } => {
                if after.as_deref() == Some(version.as_str()) {
                    return true;
                }
                *after = Some(version);
                let Ok(text) = std::str::from_utf8(&data) else {
                    return true;
                };
                sender.send_event(Some("snapshot"), text).await.is_ok()
            }
            crate::server::bus::model::BroadcastEvent::FleetUnavailable { .. } => {
                let _ = sender.send_comment("unavailable").await;
                false
            }
            _ => true,
        },
        AsyncSseRouteKind::FleetWatch => match event {
            crate::server::bus::model::BroadcastEvent::Fleet { data, .. } => {
                let Ok(text) = std::str::from_utf8(&data) else {
                    return true;
                };
                sender.send_event(Some("watch"), text).await.is_ok()
            }
            crate::server::bus::model::BroadcastEvent::FleetUnavailable { data } => {
                let Ok(text) = std::str::from_utf8(&data) else {
                    return true;
                };
                sender.send_event(Some("watch"), text).await.is_ok()
            }
            _ => true,
        },
        AsyncSseRouteKind::CockpitEvents => true,
    }
}

async fn pump_async_sse_stream(
    sender: kiln_http_shell::async_server::SseStreamSender,
    mut ready: AsyncSseReady,
    initial_snapshot: crate::server::bus::model::InitialSnapshot,
    mut subscription: kiln_http_shell::watch_hub::WatchSubscription<String>,
    mut hub_subscription: kiln_http_shell::watch_hub::WatchSubscription<
        crate::server::bus::model::BroadcastEvent,
    >,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    if sender
        .send_event(Some("ready"), &ready.ready_payload)
        .await
        .is_err()
    {
        return;
    }
    for initial_event in initial_snapshot.events {
        if !emit_hub_event(
            &sender,
            ready.route,
            ready.channels,
            &mut ready.after,
            initial_event,
        )
        .await
        {
            return;
        }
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
            hub_item = hub_subscription.recv() => {
                match hub_item {
                    Some(kiln_http_shell::watch_hub::WatchItem::Event(event)) => {
                        if !emit_hub_event(
                            &sender,
                            ready.route,
                            ready.channels,
                            &mut ready.after,
                            event,
                        )
                        .await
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
                        let _ = sender.send_event(Some("resync_required"), &resync).await;
                        break;
                    }
                    None => break,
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

type AdmittedAsyncSse = (
    AsyncSseReady,
    kiln_http_shell::watch_hub::WatchSubscription<crate::server::bus::model::BroadcastEvent>,
    crate::server::bus::model::InitialSnapshot,
);

fn admit_async_sse(
    request: &super::framing::Request,
    context: &super::state::ServiceContext,
    sse_route: AsyncSseRoute,
) -> Result<AdmittedAsyncSse, crate::engine::ApiResponse> {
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
    let channels = match sse_route {
        AsyncSseRoute::Events => {
            let Ok(parsed) = crate::server::bus::sse::parse_channels(&request.target) else {
                return Err(super::framing::error_response(400, "events_query_invalid"));
            };
            parsed
        }
        AsyncSseRoute::FleetEvents | AsyncSseRoute::FleetWatch => [false, true, false, false],
        AsyncSseRoute::CockpitEvents => [true, true, true, true],
    };
    let (hub_sub, initial) = context
        .events
        .subscribe_async(channels)
        .map_err(|_| super::framing::error_response(503, "events_capacity_exceeded"))?;
    let ready = build_sse_ready_payload(
        request,
        context,
        sse_route,
        channels,
        initial.ci_version,
        initial.fleet_version.clone(),
    )?;
    Ok((ready, hub_sub, initial))
}

fn build_sse_ready_payload(
    request: &super::framing::Request,
    context: &super::state::ServiceContext,
    sse_route: AsyncSseRoute,
    channels: [bool; 4],
    ci_version: u64,
    fleet_version: Option<String>,
) -> Result<AsyncSseReady, crate::engine::ApiResponse> {
    match sse_route {
        AsyncSseRoute::Events => {
            let [is_ci, is_fleet, is_cairn, is_attention] = channels;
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
                route: AsyncSseRouteKind::Events,
                channels,
                after: None,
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
                route: AsyncSseRouteKind::FleetEvents,
                channels,
                after,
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
                route: AsyncSseRouteKind::FleetWatch,
                channels,
                after: None,
            })
        }
        AsyncSseRoute::CockpitEvents => Ok(AsyncSseReady {
            ready_payload: String::new(),
            event_name: "mantle_status",
            route: AsyncSseRouteKind::CockpitEvents,
            channels,
            after: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    // r[verify kiln.transport.async_sse_offload]
    // r[verify kiln.transport.async_sse_offload.scenario]
    #[test]
    fn slow_cockpit_snapshot_offload_does_not_block_async_reactor() -> Result<(), String> {
        // Use a single-threaded Tokio reactor so any synchronous sleep on the reactor thread
        // would stall concurrent async HTTP work for the entire 300ms snapshot window.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("build runtime: {err}"))?;
        rt.block_on(async {
            let reactor_thread = std::thread::current().id();
            let (started_tx, started_rx) = tokio::sync::oneshot::channel();
            let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();

            let snapshot_task = tokio::spawn(super::run_cockpit_snapshot_offloaded(move || {
                let worker_thread = std::thread::current().id();
                let _ = started_tx.send(worker_thread);
                // Block synchronously on the blocking thread pool until released (bounded 5s safety cap).
                let _ = release_rx.recv_timeout(std::time::Duration::from_secs(5));
                "cockpit_snapshot_ready"
            }));

            let worker_thread = tokio::time::timeout(std::time::Duration::from_secs(2), started_rx)
                .await
                .map_err(|_| "snapshot offload never started".to_owned())?
                .map_err(|_| "snapshot offload dropped startup channel".to_owned())?;
            assert_ne!(
                worker_thread, reactor_thread,
                "cockpit snapshot must execute off the Tokio reactor thread"
            );

            // While the blocking snapshot is parked indefinitely, concurrent async reactor work
            // (simulating /api/health & /api/runs requests) must complete immediately.
            let t0 = std::time::Instant::now();
            let mut completed = 0_usize;
            for idx in 0..8_usize {
                let val = tokio::spawn(async move {
                    tokio::task::yield_now().await;
                    idx
                })
                .await
                .map_err(|err| format!("reactor task join: {err}"))?;
                assert_eq!(val, idx);
                completed += 1;
            }
            assert_eq!(completed, 8);
            assert!(
                t0.elapsed() < std::time::Duration::from_millis(150),
                "reactor tasks stalled behind blocked snapshot: {:?}",
                t0.elapsed()
            );

            // Release the blocked snapshot and confirm clean completion.
            release_tx
                .send(())
                .map_err(|_| "failed to release snapshot".to_owned())?;
            let result = tokio::time::timeout(std::time::Duration::from_secs(2), snapshot_task)
                .await
                .map_err(|_| "snapshot did not finish after release".to_owned())?
                .map_err(|err| format!("snapshot join: {err}"))?;
            assert_eq!(result, Some("cockpit_snapshot_ready"));
            Ok(())
        })
    }
}
