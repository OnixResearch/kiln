//! Background threads, signal reload, and listener lifecycle loops.

const DISPATCH_READY_CHANNEL_CAPACITY: usize = 1;

pub(super) fn spawn_sighup_reloader(service: std::sync::Arc<crate::api::Service>) {
    let signals = match signal_hook::iterator::Signals::new([signal_hook::consts::SIGHUP]) {
        Ok(signals) => signals,
        Err(error) => {
            crate::log::warn(
                "service.sighup_unavailable",
                serde_json::json!({ "error": error.to_string() }),
            );
            return;
        }
    };
    if std::thread::Builder::new()
        .name("kiln-fleet-sighup".into())
        .spawn(move || {
            let mut signals = signals;
            for _ in signals.forever() {
                let now_ms = (service.clock)();
                match service.reload_config_from_disk(now_ms) {
                    Ok(state) => crate::log::info(
                        "service.config_reloaded",
                        serde_json::json!({
                            "trigger": "sighup",
                            "generation": state.generation,
                            "autonomous_reconcile": state.autonomous_reconcile,
                            "auto_remediate": state.auto_remediate,
                            "autonomous_rollout_enabled": state.autonomous_rollout_enabled,
                            "autonomous_rollout_checkout": state.autonomous_rollout_checkout,
                            "speculative_admission_mode": state.speculative_admission_mode,
                        }),
                    ),
                    Err(error) => crate::log::warn(
                        "service.config_reload_failed",
                        serde_json::json!({
                            "trigger": "sighup",
                            "error": error,
                        }),
                    ),
                }
            }
        })
        .is_err()
    {
        crate::log::warn("service.sighup_thread_unavailable", serde_json::json!({}));
    }
}

pub(super) fn spawn_dispatch_thread(
    service: &std::sync::Arc<crate::api::Service>,
) -> Result<std::thread::JoinHandle<()>, String> {
    // The dispatcher owns a non-Send store connection, so it is built on its
    // own thread and reports start-up through a bounded channel.
    let (ready, started) =
        std::sync::mpsc::sync_channel::<Result<(), String>>(DISPATCH_READY_CHANNEL_CAPACITY);
    let dispatch_service = std::sync::Arc::clone(service);
    let dispatch = std::thread::Builder::new()
        .name("kiln-fleet-dispatch".into())
        .spawn(
            move || match crate::dispatch::Dispatcher::new(dispatch_service) {
                Ok(dispatcher) => {
                    if ready.send(Ok(())).is_err() {
                        crate::log::warn("dispatch.startup_signal_dropped", serde_json::json!({}));
                    }
                    dispatcher.run();
                }
                Err(error) => {
                    if ready.send(Err(error)).is_err() {
                        crate::log::warn("dispatch.startup_error_dropped", serde_json::json!({}));
                    }
                }
            },
        )
        .map_err(|error| format!("cannot start the dispatch thread: {error}"))?;
    started
        .recv()
        .map_err(|_| "the dispatch thread stopped during start-up".to_owned())??;
    Ok(dispatch)
}

pub(super) fn spawn_observer_thread(service: &std::sync::Arc<crate::api::Service>) {
    if service.config.herdr_core.is_some() {
        let observer = std::sync::Arc::clone(service);
        if std::thread::Builder::new()
            .name("kiln-herdr-core-observer".into())
            .spawn(move || observer.observe_core())
            .is_err()
        {
            crate::log::warn("core.observer_thread_unavailable", serde_json::json!({}));
        }
    }
}

fn log_started_and_join_dispatch(
    service: &crate::api::Service,
    transport: &str,
    bound: Option<Vec<String>>,
    has_wal: bool,
    dispatch: std::thread::JoinHandle<()>,
) {
    let mut fields = serde_json::json!({
        "machine": service.config.machine,
        "listen": service.config.listen,
        "dispatch": service.config.dispatch.enabled,
        "transport": transport,
        "wal": has_wal,
    });
    if let (Some(addrs), Some(obj)) = (bound, fields.as_object_mut()) {
        obj.insert("bound".to_owned(), serde_json::json!(addrs));
    }
    crate::log::info("service.started", fields);
    if dispatch.join().is_err() {
        crate::log::warn("dispatch.thread_panicked", serde_json::json!({}));
    }
}

pub(super) fn run_legacy_listeners(
    listeners: Vec<std::net::TcpListener>,
    service: &std::sync::Arc<crate::api::Service>,
    dispatch: std::thread::JoinHandle<()>,
    has_wal: bool,
) -> Result<(), String> {
    let api = crate::server::spawn(listeners, service)?;
    log_started_and_join_dispatch(service, "legacy_sync", None, has_wal, dispatch);
    for handle in api {
        if handle.join().is_err() {
            crate::log::warn("api.thread_panicked", serde_json::json!({}));
        }
    }
    Ok(())
}

pub(super) fn run_async_listeners(
    addresses: &[std::net::SocketAddr],
    service: &std::sync::Arc<crate::api::Service>,
    dispatch: std::thread::JoinHandle<()>,
    has_wal: bool,
) -> Result<(), String> {
    let limits = crate::base::default_async_limits();
    let runtime_handle =
        crate::server::spawn_async_listeners(addresses, std::sync::Arc::clone(service), limits)?;
    let bound = runtime_handle
        .local_addrs()
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>();
    log_started_and_join_dispatch(service, "async", Some(bound), has_wal, dispatch);
    if let Err(shutdown_error) = runtime_handle.shutdown() {
        crate::log::warn(
            "server.shutdown_failed",
            serde_json::json!({ "error": shutdown_error }),
        );
    }
    Ok(())
}
