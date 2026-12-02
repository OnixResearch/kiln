//! Live pane SSE streaming task for the async HTTP transport.

pub(super) struct TerminalTarget {
    pub(super) machine: String,
    pub(super) pane_id: String,
}

enum StreamTick {
    Shutdown,
    Keepalive,
    Event(Option<crate::pane_hub::PaneStreamEvent>),
}

pub(super) async fn handle_live_stream(
    ctx: super::dispatch::DispatchContext,
    request: crate::http::Request,
    peer: std::net::SocketAddr,
    target: TerminalTarget,
) -> kiln_http_shell::async_server::AsyncHttpResponse {
    let peer_ip = peer.ip();
    let svc_for_auth = std::sync::Arc::clone(&ctx.service);
    let machine_for_auth = target.machine.clone();
    let pane_for_auth = target.pane_id.clone();

    let authorized = match ctx
        .pool
        .read(move || {
            svc_for_auth
                .authorize_pane_stream(peer_ip, &request, &machine_for_auth, &pane_for_auth)
                .map_err(Box::new)
        })
        .await
    {
        Ok(Ok(auth)) => auth,
        Ok(Err(err_resp)) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                super::query::into_shell_response(*err_resp),
            );
        }
        Err(pool_error) => {
            return kiln_http_shell::async_server::AsyncHttpResponse::Buffered(
                pool_error.into_http_response(),
            );
        }
    };

    let (sender, stream_handle) =
        kiln_http_shell::async_server::SseStreamHandle::channel(super::SSE_STREAM_CHANNEL_CAPACITY);
    let task = tokio::spawn(run_pane_sse_task(
        ctx.service,
        authorized,
        sender,
        ctx.sse_shutdown,
    ));
    ctx.sse_tasks.track(task);

    kiln_http_shell::async_server::AsyncHttpResponse::SseStream(stream_handle)
}

async fn run_pane_sse_task(
    service: std::sync::Arc<crate::api::Service>,
    authorized: crate::api::AuthorizedPaneStream,
    sender: kiln_http_shell::async_server::SseStreamSender,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let spec = match &authorized.attach_spec {
        Ok(spec) => spec,
        Err(reason) => {
            send_fallback_event(&sender, reason).await;
            return;
        }
    };
    let broker = service.pane_stream_broker();
    let mut subscription = match broker.subscribe_for(
        &authorized.connection_id,
        &authorized.machine,
        &authorized.pane_id,
        spec,
    ) {
        Ok(sub) => sub,
        Err(reason) => {
            send_fallback_event(&sender, &reason).await;
            return;
        }
    };

    let mut keepalive = tokio::time::interval(std::time::Duration::from_secs(
        crate::pane_hub::PANE_STREAM_KEEPALIVE_SECS,
    ));
    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let _initial_tick = keepalive.tick().await;

    loop {
        let step = tokio::select! {
            biased;
            _ = shutdown.wait_for(|is_shutting_down| *is_shutting_down) => StreamTick::Shutdown,
            _ = keepalive.tick() => StreamTick::Keepalive,
            event = subscription.next_event() => StreamTick::Event(event),
        };
        if !handle_stream_tick(&service, &authorized, &sender, step).await {
            break;
        }
    }
}

async fn handle_stream_tick(
    service: &crate::api::Service,
    authorized: &crate::api::AuthorizedPaneStream,
    sender: &kiln_http_shell::async_server::SseStreamSender,
    step: StreamTick,
) -> bool {
    match step {
        StreamTick::Shutdown => false,
        StreamTick::Keepalive => {
            service.record_pane_observer(
                &authorized.machine,
                &authorized.pane_id,
                &authorized.principal,
            );
            sender.send_event(Some("keepalive"), "{}").await.is_ok()
        }
        StreamTick::Event(Some(crate::pane_hub::PaneStreamEvent::Chunk { seq, data })) => {
            let payload = crate::pane_hub::format_chunk_sse_data(seq, &data);
            sender.send_event(Some("chunk"), &payload).await.is_ok()
        }
        StreamTick::Event(Some(crate::pane_hub::PaneStreamEvent::Fallback { reason })) => {
            send_fallback_event(sender, &reason).await;
            false
        }
        StreamTick::Event(Some(crate::pane_hub::PaneStreamEvent::Closed) | None) => false,
    }
}

async fn send_fallback_event(
    sender: &kiln_http_shell::async_server::SseStreamSender,
    reason: &str,
) {
    let data = crate::pane_hub::format_fallback_sse_data(reason);
    if sender.send_event(Some("fallback"), &data).await.is_err() {
        // Subscriber disconnected before receiving the fallback event.
    }
}
