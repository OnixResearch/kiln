//! The unified supervisor: one process, one Tokio runtime, one shutdown path.
//!
//! Compared with running the fleet authority, the watch epoch observer and the
//! CI trigger poller as independent loops, the unified plane
//! - hosts the API listeners, the watch observer and the CI pollers as tasks of
//!   one multi-threaded runtime sharing one blocking pool and one `WatchHub`
//!   (the hub, not the observer, fans committed events out to SSE subscribers),
//! - mirrors the in-process watch epoch (a `tokio::sync::watch`) and the live
//!   subscriber count into `/v1/health` instead of polling `/v1/watch` over
//!   localhost,
//! - owns scheduled CI windows through a sleeping actor rather than a ticker,
//!   and exposes that actor to the API (`POST /v1/triggers/*`) and to the
//!   pollers through one handle, with every admitted start becoming an
//!   idempotent fleet work item,
//! - and drains everything in dependency order on SIGTERM/SIGINT or when any
//!   required component dies; an in-flight `git ls-remote` is torn down at
//!   once instead of being waited out.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::status::{ComponentState, ControlPlaneStatus, PlaneComponent};
use crate::orchestrate::triggers::{
    CONFIG_FILE_NAME, GitRefObserver, RefObserver, STATE_FILE_NAME, StateFile, TriggerActor,
    TriggerCoordinator, TriggerRuntimeConfig, run_poller, spawn_actor,
};

const DISPATCH_READY_CHANNEL_CAPACITY: usize = 1;

/// Everything the unified supervisor needs from the composition root.
pub struct UnifiedPlan {
    pub service: Arc<crate::api::Service>,
    pub addresses: Vec<std::net::SocketAddr>,
    pub limits: kiln_http_shell::async_server::AsyncHttpLimits,
    pub has_wal: bool,
    /// Molten Raft voter settings (`--cluster-*`); `None` runs single-node.
    pub cluster: Option<super::cluster::ClusterSettings>,
}

impl std::fmt::Debug for UnifiedPlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UnifiedPlan")
            .field("addresses", &self.addresses)
            .field("has_wal", &self.has_wal)
            .field(
                "cluster",
                &self.cluster.as_ref().map(|settings| &settings.node_id),
            )
            .finish_non_exhaustive()
    }
}

struct DispatchRun {
    thread: std::thread::JoinHandle<()>,
    done: tokio::sync::oneshot::Receiver<()>,
}

struct TriggerSetup {
    actor: TriggerActor,
    config: TriggerRuntimeConfig,
    observer: Option<Arc<dyn RefObserver>>,
}

/// Run the unified control plane until a signal arrives or a component fails.
///
/// # Errors
/// Returns a diagnostic for start-up failures and for an unexpected component
/// exit (after an orderly drain).
pub fn run(plan: UnifiedPlan) -> Result<(), String> {
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let signal_guard = spawn_signal_listener(shutdown_tx)?;
    let outcome = run_with_shutdown(plan, shutdown_rx);
    signal_guard.close();
    outcome
}

/// Run the unified control plane until `shutdown_rx` flips to `true` (or its
/// sender is dropped) or a required component fails.
///
/// # Errors
/// Same as [`run`].
pub(crate) fn run_with_shutdown(
    plan: UnifiedPlan,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let UnifiedPlan {
        service,
        addresses,
        limits,
        has_wal,
        cluster,
    } = plan;
    let clock = service.clock;
    let status = Arc::new(ControlPlaneStatus::new(clock()));
    service.attach_control_plane(Arc::clone(&status));
    let cluster = start_cluster(&service, &status, cluster)?;

    let stop = Arc::new(AtomicBool::new(false));
    let dispatch = match spawn_dispatch(&service, &stop, cluster.clone()) {
        Ok(dispatch) => dispatch,
        Err(error) => {
            stop_cluster(cluster.as_deref(), &status, clock());
            return Err(error);
        }
    };
    status.set_component(PlaneComponent::Dispatcher, ComponentState::Running, clock());

    let triggers = match prepare_triggers(&service, &status) {
        Ok(triggers) => triggers,
        Err(error) => {
            stop_dispatch(&stop, dispatch);
            stop_cluster(cluster.as_deref(), &status, clock());
            return Err(error);
        }
    };

    let runtime = match crate::service::net::build_bounded_plane_runtime("kiln-fleet-plane") {
        Ok(runtime) => runtime,
        Err(error) => {
            stop_dispatch(&stop, dispatch);
            stop_cluster(cluster.as_deref(), &status, clock());
            return Err(format!("cannot start tokio runtime: {error}"));
        }
    };

    let DispatchRun { thread, done } = dispatch;
    let outcome = runtime.block_on(supervise(Supervision {
        service: Arc::clone(&service),
        addresses,
        limits,
        has_wal,
        status: Arc::clone(&status),
        stop: Arc::clone(&stop),
        shutdown: shutdown_rx,
        dispatch_done: done,
        triggers,
    }));

    stop.store(true, Ordering::Release);
    if thread.join().is_err() {
        crate::log::warn("dispatch.thread_panicked", serde_json::json!({}));
    }
    status.set_component(PlaneComponent::Dispatcher, ComponentState::Stopped, clock());
    stop_cluster(cluster.as_deref(), &status, clock());
    status.mark_stopped();
    crate::log::info("service.stopped", serde_json::json!({ "mode": "unified" }));
    outcome
}

/// Start the cluster voter when configured, with this service's store as its
/// replicated state machine, and attach it to the health status and to the
/// API commit gate; otherwise mark the component disabled.
fn start_cluster(
    service: &Arc<crate::api::Service>,
    status: &Arc<ControlPlaneStatus>,
    settings: Option<super::cluster::ClusterSettings>,
) -> Result<Option<Arc<super::cluster::ClusterCoordinator>>, String> {
    let clock = service.clock;
    let Some(mut settings) = settings else {
        status.set_component(PlaneComponent::Cluster, ComponentState::Disabled, clock());
        return Ok(None);
    };
    if settings.state_dir.is_none() {
        let default_state_dir = match service.config.implementer.database.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.join("raft-state"),
            _ => std::path::PathBuf::from("raft-state"),
        };
        settings.state_dir = Some(default_state_dir);
    }
    if settings.iroh_secret_key_path.is_none() {
        settings
            .iroh_secret_key_path
            .clone_from(&service.config.iroh_secret_key_path);
    }
    let node_id = settings.node_id.clone();
    let voters = settings.voters();
    let node = match super::cluster::ClusterCoordinator::start_with_snapshotter(
        settings,
        service.replica_applier(),
        service.replica_snapshotter(),
    ) {
        Ok(node) => Arc::new(node),
        Err(error) => {
            status.set_component(PlaneComponent::Cluster, ComponentState::Failed, clock());
            return Err(format!("cannot start the cluster voter: {error}"));
        }
    };
    status.attach_cluster(Arc::clone(&node));
    service.attach_cluster(Arc::clone(&node));
    status.set_component(PlaneComponent::Cluster, ComponentState::Running, clock());
    crate::log::info(
        "cluster.started",
        serde_json::json!({
            "node_id": node_id,
            "voters": voters,
            "listen": node.local_addr().to_string(),
        }),
    );
    Ok(Some(node))
}

fn stop_cluster(
    node: Option<&super::cluster::ClusterCoordinator>,
    status: &ControlPlaneStatus,
    now_ms: u64,
) {
    let Some(node) = node else {
        return;
    };
    if let Err(error) = node.shutdown() {
        crate::log::warn(
            "cluster.stop_failed",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    status.set_component(PlaneComponent::Cluster, ComponentState::Stopped, now_ms);
}

struct Supervision {
    service: Arc<crate::api::Service>,
    addresses: Vec<std::net::SocketAddr>,
    limits: kiln_http_shell::async_server::AsyncHttpLimits,
    has_wal: bool,
    status: Arc<ControlPlaneStatus>,
    stop: Arc<AtomicBool>,
    shutdown: tokio::sync::watch::Receiver<bool>,
    dispatch_done: tokio::sync::oneshot::Receiver<()>,
    triggers: Option<TriggerSetup>,
}

async fn supervise(supervision: Supervision) -> Result<(), String> {
    let Supervision {
        service,
        addresses,
        limits,
        has_wal,
        status,
        stop,
        mut shutdown,
        mut dispatch_done,
        triggers,
    } = supervision;
    let clock = service.clock;

    let (tcp_server, shared_pool, shared_watch_hub) =
        if addresses.is_empty() && service.config.iroh_listen {
            let pool = kiln_http_shell::blocking_pool::BlockingPool::with_config(
                crate::service::net::default_pool_config(),
            );
            let watch_hub = kiln_http_shell::watch_hub::WatchHub::with_config(
                crate::service::net::default_watch_config(),
            );
            service.set_watch_hub(watch_hub.clone());
            (None, pool, watch_hub)
        } else {
            let server = match crate::service::net::serve_async_many_with_config(
                &addresses,
                Arc::clone(&service),
                limits,
                crate::service::net::default_pool_config(),
                crate::service::net::default_watch_config(),
            )
            .await
            {
                Ok(server) => server,
                Err(error) => {
                    status.set_component(PlaneComponent::Api, ComponentState::Failed, clock());
                    stop.store(true, Ordering::Release);
                    if let Some(setup) = triggers {
                        stop_actor(setup.actor).await;
                    }
                    return Err(error);
                }
            };
            let pool = server.blocking_pool().clone();
            let watch_hub = server.watch_hub().clone();
            (Some(server), pool, watch_hub)
        };

    let iroh_server = if service.config.iroh_listen {
        let iroh_config =
            match crate::service::net::IrohServerConfig::from_fleet_config(&service.config) {
                Ok(config) => config,
                Err(error) => {
                    status.set_component(PlaneComponent::Api, ComponentState::Failed, clock());
                    stop.store(true, Ordering::Release);
                    if let Some(server) = tcp_server {
                        let _ = server.shutdown().await;
                    }
                    if let Some(setup) = triggers {
                        stop_actor(setup.actor).await;
                    }
                    return Err(error);
                }
            };
        match crate::service::net::IrohFleetServer::bind(
            Arc::clone(&service),
            Some(shared_pool.clone()),
            iroh_config,
        )
        .await
        {
            Ok(iroh_server) => Some(iroh_server),
            Err(error) => {
                status.set_component(PlaneComponent::Api, ComponentState::Failed, clock());
                stop.store(true, Ordering::Release);
                if let Some(server) = tcp_server {
                    let _ = server.shutdown().await;
                }
                if let Some(setup) = triggers {
                    stop_actor(setup.actor).await;
                }
                return Err(error);
            }
        }
    } else {
        None
    };

    let mut bound_addrs: Vec<String> = tcp_server
        .as_ref()
        .map(|server| {
            server
                .local_addrs()
                .iter()
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    if let Some(iroh) = &iroh_server {
        bound_addrs.push(format!("iroh://{}", iroh.endpoint_id().to_hex()));
    }
    status.record_bound(bound_addrs.clone());
    status.set_component(PlaneComponent::Api, ComponentState::Running, clock());

    let (task_stop_tx, task_stop_rx) = tokio::sync::watch::channel(false);
    let observer = tokio::spawn(watch_observer(
        Arc::clone(&service),
        shared_watch_hub.clone(),
        Arc::clone(&status),
        task_stop_rx.clone(),
    ));
    status.set_component(
        PlaneComponent::WatchObserver,
        ComponentState::Running,
        clock(),
    );

    let mut pollers = Vec::new();
    let mut trigger_actor = None;
    let mut trigger_done = None;
    match triggers {
        Some(mut setup) => {
            trigger_done = setup.actor.take_done();
            let handle = setup.actor.handle();
            if let Some(observer) = &setup.observer {
                for target in setup.config.pollers.iter().cloned() {
                    pollers.push(tokio::spawn(run_poller(
                        target,
                        Arc::clone(observer),
                        handle.clone(),
                        task_stop_rx.clone(),
                        Arc::clone(&status),
                        clock,
                    )));
                }
            }
            status.set_component(PlaneComponent::CiTriggers, ComponentState::Running, clock());
            trigger_actor = Some(setup.actor);
        }
        None => {
            status.set_component(
                PlaneComponent::CiTriggers,
                ComponentState::Disabled,
                clock(),
            );
        }
    }

    let is_ready = status.mark_ready_if_servable(clock());
    crate::log::info(
        "service.started",
        serde_json::json!({
            "mode": "unified",
            "machine": service.config.machine,
            "listen": service.config.listen,
            "bound": bound_addrs,
            "iroh_endpoint_id": iroh_server.as_ref().map(|iroh| iroh.endpoint_id().to_hex()),
            "dispatch": service.config.dispatch.enabled,
            "transport": "async",
            "wal": has_wal,
            "ready": is_ready,
            "ci_pollers": pollers.len(),
        }),
    );

    let trigger_exit = async move {
        match trigger_done {
            Some(done) => {
                if done.await.is_err() {
                    // The actor dropped its signal while exiting.
                }
            }
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(trigger_exit);
    let failure: Option<String> = tokio::select! {
        changed = shutdown.wait_for(|requested| *requested) => {
            if changed.is_err() {
                // Signal listener ended; treat as an orderly stop request.
            }
            None
        }
        _ = &mut dispatch_done => {
            status.set_component(PlaneComponent::Dispatcher, ComponentState::Failed, clock());
            Some("the dispatch thread stopped".to_owned())
        }
        () = &mut trigger_exit => {
            status.set_component(PlaneComponent::CiTriggers, ComponentState::Failed, clock());
            Some("the CI trigger actor stopped".to_owned())
        }
    };

    status.mark_draining();
    crate::log::info(
        "service.draining",
        serde_json::json!({ "mode": "unified", "failure": failure }),
    );
    stop.store(true, Ordering::Release);
    if task_stop_tx.send(true).is_err() {
        // No task is listening any more.
    }
    // Pollers observe `task_stop_rx` and cancel any in-flight `git ls-remote`
    // child themselves, so they are awaited, never aborted mid-probe.
    for poller in pollers {
        if poller.await.is_err() {
            crate::log::warn("ci_trigger.poller_task_failed", serde_json::json!({}));
        }
    }
    if observer.await.is_err() {
        crate::log::warn("watch.observer_task_failed", serde_json::json!({}));
    }
    status.set_component(
        PlaneComponent::WatchObserver,
        ComponentState::Stopped,
        clock(),
    );
    if let Some(actor) = trigger_actor {
        stop_actor(actor).await;
        if failure.is_none() {
            status.set_component(PlaneComponent::CiTriggers, ComponentState::Stopped, clock());
        }
    }
    if let Some(iroh) = iroh_server {
        iroh.shutdown().await;
    }
    let shutdown_result = match tcp_server {
        Some(server) => server.shutdown().await,
        None => {
            shared_watch_hub.close();
            shared_pool.close();
            Ok(())
        }
    };
    status.set_component(PlaneComponent::Api, ComponentState::Stopped, clock());
    match (failure, shutdown_result) {
        (Some(failure), _) => Err(failure),
        (None, Err(error)) => Err(error),
        (None, Ok(())) => Ok(()),
    }
}

async fn stop_actor(actor: TriggerActor) {
    match tokio::task::spawn_blocking(move || actor.shutdown()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            crate::log::warn(
                "ci_trigger.actor_stop_failed",
                serde_json::json!({ "error": error }),
            );
        }
        Err(error) => {
            crate::log::warn(
                "ci_trigger.actor_stop_failed",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
    }
}

/// Watch observer: mirrors the in-process watch epoch and the live
/// `WatchHub` subscriber count into the health status. It wakes only when the
/// epoch advances (a committed mutation), never on a timer; fanning events out
/// to subscribers is the `WatchHub`'s job, not this task's.
async fn watch_observer(
    service: Arc<crate::api::Service>,
    hub: kiln_http_shell::watch_hub::WatchHub<String>,
    status: Arc<ControlPlaneStatus>,
    mut stop: tokio::sync::watch::Receiver<bool>,
) {
    let mut epochs = service.subscribe_watch_epoch();
    loop {
        status.record_watch(*epochs.borrow_and_update(), hub.active_subscribers());
        status.beat(PlaneComponent::WatchObserver, (service.clock)());
        tokio::select! {
            changed = epochs.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            _ = stop.changed() => break,
        }
    }
}

/// Start the dispatcher thread. In cluster mode every dispatcher lane runs
/// under the voter's leader fence: a follower (or a leader that lost quorum or
/// whose fence went stale) acquires no lease and mutates nothing.
fn spawn_dispatch(
    service: &Arc<crate::api::Service>,
    stop: &Arc<AtomicBool>,
    cluster: Option<Arc<super::cluster::ClusterCoordinator>>,
) -> Result<DispatchRun, String> {
    // The dispatcher owns a non-Send store connection, so it is built on its
    // own thread and reports start-up through a bounded channel.
    let (ready, started) =
        std::sync::mpsc::sync_channel::<Result<(), String>>(DISPATCH_READY_CHANNEL_CAPACITY);
    let (done_tx, done_rx) = tokio::sync::oneshot::channel();
    let dispatch_service = Arc::clone(service);
    let dispatch_stop = Arc::clone(stop);
    let thread = std::thread::Builder::new()
        .name("kiln-fleet-dispatch".into())
        .spawn(move || {
            match crate::dispatch::Dispatcher::new(dispatch_service) {
                Ok(mut dispatcher) => {
                    if let Some(cluster) = cluster {
                        dispatcher.set_leadership_check(move |_lane, _now_ms| {
                            cluster.verify_leader().ok().map(|fence| fence.token())
                        });
                    }
                    if ready.send(Ok(())).is_err() {
                        crate::log::warn("dispatch.startup_signal_dropped", serde_json::json!({}));
                    }
                    dispatcher.run_until(dispatch_stop);
                }
                Err(error) => {
                    if ready.send(Err(error)).is_err() {
                        crate::log::warn("dispatch.startup_error_dropped", serde_json::json!({}));
                    }
                }
            }
            if done_tx.send(()).is_err() {
                // Supervisor already left its wait.
            }
        })
        .map_err(|error| format!("cannot start the dispatch thread: {error}"))?;
    started
        .recv()
        .map_err(|_| "the dispatch thread stopped during start-up".to_owned())??;
    Ok(DispatchRun {
        thread,
        done: done_rx,
    })
}

fn stop_dispatch(stop: &AtomicBool, dispatch: DispatchRun) {
    stop.store(true, Ordering::Release);
    if dispatch.thread.join().is_err() {
        crate::log::warn("dispatch.thread_panicked", serde_json::json!({}));
    }
}

fn prepare_triggers(
    service: &Arc<crate::api::Service>,
    status: &Arc<ControlPlaneStatus>,
) -> Result<Option<TriggerSetup>, String> {
    let directory = match service.config.implementer.database.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => std::path::PathBuf::from("."),
    };
    let Some(config) = TriggerRuntimeConfig::load(&directory.join(CONFIG_FILE_NAME))? else {
        return Ok(None);
    };
    let observer: Option<Arc<dyn RefObserver>> =
        service.config.capture.as_ref().map(|capture| {
            Arc::new(GitRefObserver::new(capture.git.clone())) as Arc<dyn RefObserver>
        });
    if !config.pollers.is_empty() && observer.is_none() {
        return Err(format!(
            "{CONFIG_FILE_NAME} declares pollers but the fleet configuration has no `capture.git`"
        ));
    }
    // Every newly admitted start becomes an idempotent work item before the
    // coordinator acknowledges (and persists) it.
    let coordinator = TriggerCoordinator::open(
        config.schedulers.clone(),
        Some(StateFile::new(directory.join(STATE_FILE_NAME))),
    )
    .map_err(|error| error.to_string())?
    .with_start_sink(service.ci_start_sink(&config.work_targets));
    let actor = spawn_actor(coordinator, service.clock, Some(Arc::clone(status)))?;
    service.attach_trigger_handle(actor.handle());
    Ok(Some(TriggerSetup {
        actor,
        config,
        observer,
    }))
}

struct SignalGuard {
    handle: signal_hook::iterator::Handle,
}

impl SignalGuard {
    fn close(self) {
        self.handle.close();
    }
}

/// SIGTERM/SIGINT request a graceful drain; a second signal forces exit.
fn spawn_signal_listener(
    shutdown: tokio::sync::watch::Sender<bool>,
) -> Result<SignalGuard, String> {
    let mut signals = signal_hook::iterator::Signals::new([
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGINT,
    ])
    .map_err(|error| format!("cannot install shutdown signal handlers: {error}"))?;
    let handle = signals.handle();
    std::thread::Builder::new()
        .name("kiln-fleet-signals".into())
        .spawn(move || {
            let mut requested = false;
            for signal in signals.forever() {
                if requested {
                    crate::log::warn(
                        "service.forced_exit",
                        serde_json::json!({ "signal": signal }),
                    );
                    std::process::exit(crate::cli::EXIT_REFUSED);
                }
                requested = true;
                crate::log::info(
                    "service.shutdown_requested",
                    serde_json::json!({ "signal": signal }),
                );
                if shutdown.send(true).is_err() {
                    // The supervisor already left; nothing to drain.
                }
            }
        })
        .map_err(|error| format!("cannot start the signal listener: {error}"))?;
    Ok(SignalGuard { handle })
}
