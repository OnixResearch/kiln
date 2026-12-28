use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use iroh::endpoint::presets;
use iroh::protocol::Router;
use iroh::{Endpoint, EndpointId, RelayMap, RelayMode, RelayUrl};
use onix_fleet_wire_core::hex::decode_hex_32_lower;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::memo_archive::load_mantle_cas_peers_manifest;

use super::client::{P2pPoolClient, QuorumBuildCoordinator};
use super::daemon_config::{
    MAX_DAEMON_UNIX_RPC_BYTES, P2pPoolDaemonConfig, build_peer_dial_target,
    default_host_identifier, default_local_system, is_nix_system_capability,
    load_iroh_secret_key_readonly, load_or_create_iroh_secret_key,
};
use super::daemon_runtime::{DaemonPeerEntry, DaemonRuntimeState, DaemonShared};
use super::mantle_executor::{HybridBuildExecutor, MantleBuildExecutor};
use super::nix_executor::{NarBuildExecutor, NixStoreBuildExecutor, P2pPoolExecutorKind};
use super::protocol::P2pPoolError;
use super::server::{P2pPoolProtocolHandler, spawn_p2p_pool_router};
use super::state::{P2pPoolState, PoolClock, RegisteredPeerRecord};
use super::{DAEMON_UNIX_SOCKET_MODE, MAX_CONCURRENT_UNIX_SOCKET_CONNS, P2P_BUILDER_POOL_ALPN};

/// Running handle for a live Iroh QUIC + Unix-socket P2P Builder Pool daemon.
pub struct P2pPoolDaemonHandle {
    shared: Arc<DaemonShared>,
    router: Router,
    unix_task: Option<JoinHandle<()>>,
    probe_task: Option<JoinHandle<()>>,
}

impl fmt::Debug for P2pPoolDaemonHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("P2pPoolDaemonHandle")
            .field("endpoint_id", &self.shared.endpoint.id())
            .field("socket_path", &self.shared.config.socket_path)
            .finish()
    }
}

impl P2pPoolDaemonHandle {
    pub fn endpoint_id(&self) -> EndpointId {
        self.shared.endpoint.id()
    }

    pub fn bound_sockets(&self) -> Vec<SocketAddr> {
        self.shared.endpoint.bound_sockets()
    }

    pub fn socket_path(&self) -> &Path {
        &self.shared.config.socket_path
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.shared.endpoint
    }

    pub async fn probe_peers(&self) -> usize {
        self.shared.probe_peers().await
    }

    /// Authorize an additional peer Iroh [`EndpointId`] on this running daemon's pool handler.
    pub async fn authorize_peer_endpoint(&self, endpoint_id: EndpointId) {
        self.shared
            .pool_state
            .lock()
            .await
            .authorize_endpoint(endpoint_id);
    }

    pub async fn wait_for_shutdown_signal(&self) {
        while !self.shared.shutdown_flag.load(Ordering::Acquire) {
            self.shared.shutdown_notify.notified().await;
        }
    }

    pub async fn shutdown(mut self) -> Result<(), P2pPoolError> {
        self.shared.shutdown_flag.store(true, Ordering::Release);
        self.shared.shutdown_notify.notify_waiters();
        if let Some(task) = self.unix_task.take() {
            let _ = task.await;
        }
        if let Some(task) = self.probe_task.take() {
            let _ = task.await;
        }
        let _ = fs::remove_file(&self.shared.config.socket_path);
        self.router
            .shutdown()
            .await
            .map_err(|err| P2pPoolError::Transport(format!("router shutdown error: {err}")))?;
        self.shared.endpoint.close().await;
        Ok(())
    }
}

/// Start a live Iroh QUIC + Unix-socket P2P Builder Pool daemon using the configured executor
/// (`--executor auto|mantle|nix`, defaulting to [`HybridBuildExecutor`]).
pub async fn start_p2p_pool_daemon(
    config: P2pPoolDaemonConfig,
) -> Result<P2pPoolDaemonHandle, P2pPoolError> {
    let executor: Arc<dyn NarBuildExecutor> = match config.executor_kind {
        P2pPoolExecutorKind::Auto => Arc::new(HybridBuildExecutor::new(
            MantleBuildExecutor::new().with_binary(&config.mantle_bin),
            NixStoreBuildExecutor::new().with_binary(&config.nix_store_bin),
        )),
        P2pPoolExecutorKind::Mantle => {
            Arc::new(MantleBuildExecutor::new().with_binary(&config.mantle_bin))
        }
        P2pPoolExecutorKind::Nix => {
            Arc::new(NixStoreBuildExecutor::new().with_binary(&config.nix_store_bin))
        }
    };
    start_p2p_pool_daemon_with_executor(config, executor).await
}

/// Start a live Iroh QUIC + Unix-socket P2P Builder Pool daemon with an explicit [`NarBuildExecutor`].
pub async fn start_p2p_pool_daemon_with_executor(
    config: P2pPoolDaemonConfig,
    executor: Arc<dyn NarBuildExecutor>,
) -> Result<P2pPoolDaemonHandle, P2pPoolError> {
    config.validate().map_err(P2pPoolError::InvalidRequest)?;
    let lending_cap = config.effective_lending_cap()?;
    let secret_key = match config.iroh_secret_key.as_deref() {
        Some(key_path) => load_iroh_secret_key_readonly(key_path)?,
        None => load_or_create_iroh_secret_key(config.state_dir.as_deref())?,
    };

    let parsed_relay = match &config.relay_url {
        Some(raw) => Some(raw.parse::<RelayUrl>().map_err(|err| {
            P2pPoolError::InvalidRequest(format!("invalid relay URL '{raw}': {err}"))
        })?),
        None => None,
    };
    let relay_mode = match &parsed_relay {
        Some(url) => RelayMode::Custom(RelayMap::from_iter([url.clone()])),
        None => RelayMode::Disabled,
    };

    let bind_addr = SocketAddr::new(config.bind_ip, config.listen_port);
    let mut ep_builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key)
        .relay_mode(relay_mode)
        .alpns(vec![P2P_BUILDER_POOL_ALPN.to_vec()])
        .clear_ip_transports();
    ep_builder = match bind_addr {
        SocketAddr::V4(v4) => ep_builder
            .bind_addr(v4)
            .map_err(|err| P2pPoolError::Transport(format!("bind IPv4 {v4}: {err}")))?,
        SocketAddr::V6(v6) => ep_builder
            .bind_addr(v6)
            .map_err(|err| P2pPoolError::Transport(format!("bind IPv6 {v6}: {err}")))?,
    };
    let endpoint = ep_builder
        .bind()
        .await
        .map_err(|err| P2pPoolError::Transport(format!("bind Iroh endpoint: {err}")))?;
    let local_endpoint_id = endpoint.id();

    let builder_id = config
        .builder_id
        .clone()
        .unwrap_or_else(|| default_host_identifier(local_endpoint_id));
    let owner_id = config
        .owner_id
        .clone()
        .unwrap_or_else(|| builder_id.clone());

    let mut initial_state = P2pPoolState::new(&builder_id, &owner_id, lending_cap)?;
    let mut peers = BTreeMap::new();

    // Load fleet peers from `--peers-file` (`kiln.mantle-cas-peers.v1`), skipping self.
    if let Some(ref peers_path) = config.peers_file {
        let manifest = load_mantle_cas_peers_manifest(peers_path).map_err(|err| {
            P2pPoolError::InvalidRequest(format!(
                "failed to load peers file {}: {err}",
                peers_path.display()
            ))
        })?;
        for peer in manifest.peers {
            let Some(ep_hex) = peer.endpoint_id() else {
                continue;
            };
            let ep_id: EndpointId = ep_hex.parse().map_err(|err| {
                P2pPoolError::InvalidRequest(format!(
                    "invalid Iroh EndpointId '{ep_hex}' for peer '{}' in {}: {err}",
                    peer.host,
                    peers_path.display()
                ))
            })?;
            if ep_id == local_endpoint_id || peer.host == builder_id {
                continue;
            }
            let resolved_port =
                peer.pool_port
                    .or(config.peer_port)
                    .unwrap_or(if config.listen_port != 0 {
                        config.listen_port
                    } else {
                        peer.iroh_port
                    });
            let direct_addr = peer
                .address
                .parse::<IpAddr>()
                .ok()
                .map(|ip| SocketAddr::new(ip, resolved_port));
            let target = build_peer_dial_target(ep_id, direct_addr, parsed_relay.as_ref());
            let mut systems = BTreeSet::new();
            let mut features = BTreeSet::new();
            for cap in &peer.capabilities {
                if is_nix_system_capability(cap) {
                    systems.insert(cap.clone());
                } else {
                    features.insert(cap.clone());
                }
            }
            if systems.is_empty() {
                systems.insert(default_local_system().to_owned());
            }
            let primary_sys = systems
                .iter()
                .next()
                .cloned()
                .unwrap_or_else(|| default_local_system().to_owned());
            let ep_str = ep_id.to_string();
            initial_state.register_peer(RegisteredPeerRecord {
                builder_id: peer.host.clone(),
                owner_id: peer.host.clone(),
                endpoint_id: ep_id,
            });
            peers.insert(
                ep_str.clone(),
                DaemonPeerEntry {
                    key: ep_str.clone(),
                    builder_id: peer.host.clone(),
                    owner_id: peer.host.clone(),
                    endpoint_id: Some(ep_id),
                    target,
                    pools: BTreeSet::from([config.pool.clone()]),
                    systems,
                    features,
                    speed_milli: 1_000,
                    physical_cores: 4,
                    free_slots: 4,
                    builder_uri: format!("iroh://{ep_str} {primary_sys}"),
                    ed25519_pubkey_hex: Some(ep_str),
                    reachable: false,
                },
            );
        }
    }

    // Apply `--peer=<endpoint_id>@<ip>:<port>` CLI overrides, skipping self.
    for spec in &config.peers {
        if spec.endpoint_id == local_endpoint_id
            || spec.builder_id.as_deref() == Some(builder_id.as_str())
        {
            continue;
        }
        let ep_str = spec.endpoint_id.to_string();
        let short: String = ep_str.chars().take(12).collect();
        let b_id = spec
            .builder_id
            .clone()
            .unwrap_or_else(|| format!("peer-{short}"));
        let o_id = spec.owner_id.clone().unwrap_or_else(|| b_id.clone());
        let target = build_peer_dial_target(
            spec.endpoint_id,
            Some(spec.socket_addr),
            parsed_relay.as_ref(),
        );
        let primary_sys = default_local_system().to_owned();
        initial_state.register_peer(RegisteredPeerRecord {
            builder_id: b_id.clone(),
            owner_id: o_id.clone(),
            endpoint_id: spec.endpoint_id,
        });
        peers.insert(
            ep_str.clone(),
            DaemonPeerEntry {
                key: ep_str.clone(),
                builder_id: b_id,
                owner_id: o_id,
                endpoint_id: Some(spec.endpoint_id),
                target,
                pools: BTreeSet::from([config.pool.clone()]),
                systems: BTreeSet::from([primary_sys.clone()]),
                features: BTreeSet::new(),
                speed_milli: 1_000,
                physical_cores: 4,
                free_slots: 4,
                builder_uri: format!("iroh://{ep_str} {primary_sys}"),
                ed25519_pubkey_hex: Some(ep_str),
                reachable: false,
            },
        );
    }

    // Authorize any Ed25519 EndpointIds listed in `trusted_builder_keys`.
    for trusted_key in &config.trusted_builder_keys {
        let hex_candidate = trusted_key.strip_prefix("ed25519:").unwrap_or(trusted_key);
        if let Some(bytes) = decode_hex_32_lower(hex_candidate)
            && let Ok(ep_id) = EndpointId::from_bytes(&bytes)
        {
            initial_state.authorize_endpoint(ep_id);
        }
    }

    let pool_state = Arc::new(Mutex::new(initial_state));
    let handler = P2pPoolProtocolHandler::new(Arc::clone(&pool_state), executor)
        .with_rpc_timeout(config.rpc_timeout);
    let router = spawn_p2p_pool_router(endpoint.clone(), handler);

    let client = P2pPoolClient::new(endpoint.clone()).with_rpc_timeout(config.rpc_timeout);
    let min_owners = usize::from(config.quorum_min_builders.max(2));
    let coordinator = QuorumBuildCoordinator::new(client, &owner_id, min_owners)?;

    // Bind Unix domain socket (strict owner-only 0o600, refusing symlinks/non-sockets).
    if let Some(parent) = config.socket_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to create socket parent dir {}: {err}",
                parent.display()
            ))
        })?;
        let parent_meta = fs::symlink_metadata(parent).map_err(|err| {
            P2pPoolError::Transport(format!(
                "failed to stat socket parent dir {}: {err}",
                parent.display()
            ))
        })?;
        if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
            return Err(P2pPoolError::Transport(format!(
                "refusing symlink or non-directory socket parent {}",
                parent.display()
            )));
        }
    }
    match fs::symlink_metadata(&config.socket_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
                return Err(P2pPoolError::Transport(format!(
                    "refusing to unlink non-socket or symlink path {}",
                    config.socket_path.display()
                )));
            }
            fs::remove_file(&config.socket_path).map_err(|err| {
                P2pPoolError::Transport(format!(
                    "failed to remove stale socket {}: {err}",
                    config.socket_path.display()
                ))
            })?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(P2pPoolError::Transport(format!(
                "failed to stat socket path {}: {err}",
                config.socket_path.display()
            )));
        }
    }
    let listener = UnixListener::bind(&config.socket_path).map_err(|err| {
        P2pPoolError::Transport(format!(
            "failed to bind Unix socket {}: {err}",
            config.socket_path.display()
        ))
    })?;
    if let Err(err) = fs::set_permissions(
        &config.socket_path,
        fs::Permissions::from_mode(DAEMON_UNIX_SOCKET_MODE),
    ) {
        let _ = fs::remove_file(&config.socket_path);
        return Err(P2pPoolError::Transport(format!(
            "failed to set {DAEMON_UNIX_SOCKET_MODE:#o} permissions on socket {}: {err}",
            config.socket_path.display()
        )));
    }
    let socket_owner_uid = fs::symlink_metadata(&config.socket_path)
        .map_err(|err| {
            let _ = fs::remove_file(&config.socket_path);
            P2pPoolError::Transport(format!(
                "failed to read bound socket metadata {}: {err}",
                config.socket_path.display()
            ))
        })?
        .uid();

    let initial_speed = config.initial_speed_milli.max(1);
    let probe_interval = config.probe_interval;
    let shared = Arc::new(DaemonShared {
        config,
        endpoint,
        pool_state,
        coordinator,
        runtime: Arc::new(Mutex::new(DaemonRuntimeState {
            peers,
            manual_quarantined: BTreeSet::new(),
            hook_results: BTreeMap::new(),
            hook_link_codes: BTreeMap::new(),
            built_by: BTreeMap::new(),
            local_speed_milli: initial_speed,
        })),
        clock: PoolClock::system(),
        shutdown_flag: Arc::new(AtomicBool::new(false)),
        shutdown_notify: Arc::new(Notify::new()),
    });

    // Run one initial concurrent peer reachability probe over live Iroh QUIC.
    let _ = shared.probe_peers().await;

    let unix_shared = Arc::clone(&shared);
    let unix_task = tokio::spawn(async move {
        serve_daemon_unix_socket(listener, unix_shared, socket_owner_uid).await;
    });

    let probe_shared = Arc::clone(&shared);
    let probe_task = tokio::spawn(async move {
        loop {
            if probe_shared.shutdown_flag.load(Ordering::Acquire) {
                break;
            }
            tokio::select! {
                _ = probe_shared.shutdown_notify.notified() => break,
                _ = tokio::time::sleep(probe_interval) => {
                    if probe_shared.shutdown_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let _ = probe_shared.probe_peers().await;
                }
            }
        }
    });

    Ok(P2pPoolDaemonHandle {
        shared,
        router,
        unix_task: Some(unix_task),
        probe_task: Some(probe_task),
    })
}

async fn serve_daemon_unix_socket(
    listener: UnixListener,
    shared: Arc<DaemonShared>,
    expected_uid: u32,
) {
    let conn_semaphore = Arc::new(Semaphore::new(MAX_CONCURRENT_UNIX_SOCKET_CONNS));
    let mut conns = JoinSet::new();
    loop {
        if shared.shutdown_flag.load(Ordering::Acquire) {
            break;
        }
        tokio::select! {
            _ = shared.shutdown_notify.notified() => break,
            _ = conns.join_next(), if !conns.is_empty() => {}
            accepted = listener.accept() => {
                let Ok((stream, _)) = accepted else {
                    break;
                };
                if shared.shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                let Ok(permit) = conn_semaphore.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let conn_shared = Arc::clone(&shared);
                conns.spawn(async move {
                    let _permit = permit;
                    let _ = handle_daemon_unix_connection(stream, conn_shared, expected_uid).await;
                });
            }
        }
    }
    while conns.join_next().await.is_some() {}
}

async fn handle_daemon_unix_connection(
    stream: UnixStream,
    shared: Arc<DaemonShared>,
    expected_uid: u32,
) -> std::io::Result<()> {
    let peer_cred = stream.peer_cred()?;
    let peer_uid = peer_cred.uid();
    if peer_uid != expected_uid && peer_uid != 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("unauthorized Unix socket peer uid {peer_uid} (expected {expected_uid} or 0)"),
        ));
    }
    let io_timeout = shared.config.rpc_timeout;
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half.take(MAX_DAEMON_UNIX_RPC_BYTES as u64));
    let mut line = String::new();
    let read_res = timeout(io_timeout, reader.read_line(&mut line)).await;
    let Ok(Ok(bytes_read)) = read_res else {
        return Ok(());
    };
    if bytes_read == 0 {
        return Ok(());
    }
    let response_json = shared.handle_unix_json_line(&line).await;
    let _ = timeout(io_timeout, async {
        write_half.write_all(response_json.as_bytes()).await?;
        write_half.write_all(b"\n").await?;
        write_half.flush().await
    })
    .await;
    Ok(())
}

/// Run the live Iroh QUIC P2P Builder Pool daemon until `SIGINT`, `SIGTERM`, or Unix-socket `shutdown`.
pub fn run_p2p_pool_daemon_blocking(config: P2pPoolDaemonConfig) -> Result<(), String> {
    config.validate()?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("failed to build tokio runtime for kiln pool daemon: {err}"))?;
    runtime.block_on(async move {
        let handle = start_p2p_pool_daemon(config)
            .await
            .map_err(|err| err.to_string())?;
        let addrs: Vec<String> = handle
            .bound_sockets()
            .into_iter()
            .map(|sock| sock.to_string())
            .collect();
        eprintln!(
            "kiln pool daemon ready: endpoint_id={} listen_addrs=[{}] socket={}",
            handle.endpoint_id(),
            addrs.join(","),
            handle.socket_path().display()
        );
        wait_for_daemon_termination(&handle).await;
        handle.shutdown().await.map_err(|err| err.to_string())
    })
}

#[cfg(unix)]
async fn wait_for_daemon_termination(handle: &P2pPoolDaemonHandle) {
    use tokio::signal::unix::{SignalKind, signal};
    let mut sigterm = signal(SignalKind::terminate()).ok();
    tokio::select! {
        _ = handle.wait_for_shutdown_signal() => {}
        _ = tokio::signal::ctrl_c() => {}
        _ = async {
            if let Some(ref mut term) = sigterm {
                term.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        } => {}
    }
}

#[cfg(not(unix))]
async fn wait_for_daemon_termination(handle: &P2pPoolDaemonHandle) {
    tokio::select! {
        _ = handle.wait_for_shutdown_signal() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
