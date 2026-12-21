use std::future::Future;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{BindOpts, Connection, QuicTransportConfig, VarInt, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use iroh_util::access_limit::AccessLimit;
use iroh_util::connection_pool::{
    ConnectionPool, ConnectionRef, Options as PoolOptions, PoolConnectError,
};
use lattice_workflow_transport::{ExchangeRequest, ExchangeResponse};
use n0_watcher::Watchable;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::qlog::BoundedQlogCapture;
use crate::rpc::{IRPC_ALPN, UnixSocketRpcHandler, WorkflowIrpcProtocolHandler, WorkflowRpcClient};
use crate::{ALPN, Error, Profile};

const DISABLED_STREAMS: u32 = 0;
pub const MAX_POOLED_CONNECTIONS: usize = 64;
pub const POOL_IDLE_TIMEOUT_MS: u64 = 30_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TransportReadiness {
    #[default]
    Starting,
    Ready {
        lan_mdns_enabled: bool,
        pooled_connections_limit: usize,
    },
    ShuttingDown,
    Stopped,
}

// r[impl kiln.iroh.workflow.profile]
pub async fn bind_endpoint(profile: &Profile, secret_key: SecretKey) -> Result<Endpoint, Error> {
    bind_endpoint_with_qlog(profile, secret_key, None).await
}

// r[impl kiln.n0.iroh15.qlog]
// r[impl kiln.n0.iroh15.tickets_mdns.opt_in_only]
pub async fn bind_endpoint_with_qlog(
    profile: &Profile,
    secret_key: SecretKey,
    qlog: Option<&BoundedQlogCapture>,
) -> Result<Endpoint, Error> {
    profile.admit()?;
    let relays: Vec<RelayUrl> = profile
        .relay_urls
        .iter()
        .map(|url| url.parse().map_err(|_| Error::InvalidProfile))
        .collect::<Result<_, _>>()?;
    let relay_mode = if relays.is_empty() {
        RelayMode::Disabled
    } else {
        RelayMode::Custom(RelayMap::from_iter(relays))
    };
    let frame_window = u64::from(profile.transport.limits.maximum_frame_bytes)
        + lattice_workflow_transport::FRAME_HEADER_BYTES as u64;
    let stream_count = u64::from(profile.transport.limits.maximum_connections.max(1));
    let total_window = frame_window
        .checked_mul(stream_count)
        .ok_or(Error::InvalidProfile)?;
    let stream_receive_window =
        VarInt::from_u64(frame_window).map_err(|_| Error::InvalidProfile)?;
    let receive_window = VarInt::from_u64(total_window).map_err(|_| Error::InvalidProfile)?;
    let mut quic_builder = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(profile.transport.limits.maximum_connections.max(1).into())
        .max_concurrent_uni_streams(DISABLED_STREAMS.into())
        .stream_receive_window(stream_receive_window)
        .receive_window(receive_window)
        .send_window(total_window)
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(
            deadline(profile)
                .try_into()
                .map_err(|_| Error::InvalidProfile)?,
        ));
    if let Some(capture) = qlog {
        quic_builder = quic_builder.qlog_factory(Arc::new(capture.factory()));
    }
    let quic = quic_builder.build();
    // The minimal preset installs only the ring crypto provider: no address
    // lookup service and no relay unless the profile explicitly opts in.
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key)
        .relay_mode(relay_mode)
        .transport_config(quic)
        .alpns(vec![ALPN.to_vec(), IRPC_ALPN.to_vec()])
        .clear_ip_transports();
    if profile.allow_lan_mdns {
        builder = builder.address_lookup(MdnsAddressLookup::builder());
    }
    // Do not leave the other address family listening on an ambient wildcard.
    // The configured address is required; the supplemental loopback of the
    // other family is optional, so an IPv4-only host still starts.
    let optional = |prefix: u8| {
        BindOpts::default()
            .set_is_required(false)
            .set_is_default_route(false)
            .set_prefix_len(prefix)
    };
    let builder = match profile.bind_address {
        SocketAddr::V4(address) => builder.bind_addr(address).and_then(|builder| {
            builder.bind_addr_with_opts(
                SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0),
                optional(128),
            )
        }),
        SocketAddr::V6(address) => builder.bind_addr(address).and_then(|builder| {
            builder.bind_addr_with_opts(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), optional(32))
        }),
    }
    .map_err(|_| Error::Transport)?;
    timeout(deadline(profile), builder.bind())
        .await
        .map_err(|_| Error::Deadline)?
        .map_err(|_| Error::Transport)
}

pub fn admit_discovered_endpoint(
    profile: &Profile,
    endpoint: &Endpoint,
    addr: &EndpointAddr,
) -> Result<(), Error> {
    profile.admit_peer(addr.id)?;
    let lookup = MemoryLookup::from_endpoint_info([addr.clone()]);
    endpoint
        .address_lookup()
        .map_err(|_| Error::Transport)?
        .add(lookup);
    Ok(())
}

// r[impl kiln.n0.iroh15.connection_pool]
#[derive(Clone, Debug)]
pub struct IrohClient {
    endpoint: Endpoint,
    remote: EndpointAddr,
    profile: Arc<Profile>,
    pool: ConnectionPool,
    irpc_pool: ConnectionPool,
    lookup: MemoryLookup,
}

impl IrohClient {
    pub fn new(endpoint: Endpoint, remote: EndpointAddr, profile: Profile) -> Result<Self, Error> {
        let max_pooled = usize::min(
            profile.transport.limits.maximum_connections as usize,
            MAX_POOLED_CONNECTIONS,
        );
        Self::new_with_pool_bounds(endpoint, remote, profile, max_pooled, POOL_IDLE_TIMEOUT_MS)
    }

    pub fn new_with_pool_bounds(
        endpoint: Endpoint,
        remote: EndpointAddr,
        profile: Profile,
        max_pooled_connections: usize,
        idle_timeout_ms: u64,
    ) -> Result<Self, Error> {
        profile.admit()?;
        profile.admit_peer(remote.id)?;
        if max_pooled_connections == 0
            || max_pooled_connections > MAX_POOLED_CONNECTIONS
            || idle_timeout_ms == 0
            || idle_timeout_ms > POOL_IDLE_TIMEOUT_MS
        {
            return Err(Error::InvalidProfile);
        }
        let lookup = MemoryLookup::from_endpoint_info([remote.clone()]);
        endpoint
            .address_lookup()
            .map_err(|_| Error::Transport)?
            .add(lookup.clone());
        let mut options = PoolOptions::default();
        options.max_connections = max_pooled_connections;
        options.max_pending_connections = max_pooled_connections;
        options.idle_timeout = Duration::from_millis(idle_timeout_ms);
        options.connect_timeout = deadline(&profile);
        let pool = ConnectionPool::new(endpoint.clone(), ALPN, options.clone());
        let irpc_pool = ConnectionPool::new(endpoint.clone(), IRPC_ALPN, options);
        Ok(Self {
            endpoint,
            remote,
            profile: Arc::new(profile),
            pool,
            irpc_pool,
            lookup,
        })
    }

    pub fn register_peer(&self, addr: &EndpointAddr) -> Result<(), Error> {
        self.profile.admit_peer(addr.id)?;
        self.lookup.set_endpoint_info(addr.clone());
        Ok(())
    }

    pub async fn acquire_connection(&self) -> Result<ConnectionRef, Error> {
        self.acquire_connection_for(self.remote.id).await
    }

    pub async fn acquire_connection_for(&self, peer: EndpointId) -> Result<ConnectionRef, Error> {
        self.profile.admit_peer(peer)?;
        let connection = self
            .pool
            .get_or_connect(peer)
            .await
            .map_err(map_pool_error)?;
        self.profile.admit_peer(connection.remote_id())?;
        Ok(connection)
    }

    pub fn rpc_client(&self) -> Result<WorkflowRpcClient, Error> {
        WorkflowRpcClient::from_pool(
            self.irpc_pool.clone(),
            self.remote.id,
            Arc::clone(&self.profile),
        )
    }

    #[must_use]
    pub fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    pub async fn exchange(&self, request: &ExchangeRequest) -> Result<ExchangeResponse, Error> {
        self.profile.admit_request(request)?;
        let body = serde_json::to_vec(request).map_err(|_| Error::InvalidRequest)?;
        let (_body, response) = self.exchange_body(request, &body).await?;
        Ok(response)
    }

    // r[impl kiln.iroh.workflow.transport] r[impl kiln.iroh.workflow.recovery]
    // r[impl kiln.n0.iroh15.connection_pool.reuse]
    async fn exchange_body(
        &self,
        request: &ExchangeRequest,
        body: &[u8],
    ) -> Result<(Vec<u8>, ExchangeResponse), Error> {
        check_length(body.len(), &self.profile)?;
        timeout(deadline(&self.profile), async {
            let connection = self.acquire_connection().await?;
            let (mut send, mut recv) = match connection.open_bi().await {
                Ok(streams) => streams,
                Err(_) => {
                    drop(connection);
                    let _ = self.pool.close(self.remote.id).await;
                    let fresh = self.acquire_connection().await?;
                    let streams = fresh.open_bi().await.map_err(|_| Error::Transport)?;
                    let response_pair =
                        run_client_exchange(&self.profile, request, body, streams.0, streams.1)
                            .await?;
                    return Ok(response_pair);
                }
            };
            let _keep_alive = &connection;
            write_body(&mut send, body).await?;
            send.finish().map_err(|_| Error::Transport)?;
            let response_body = read_body(&mut recv, &self.profile).await?;
            require_end(&mut recv).await?;
            let response: ExchangeResponse =
                serde_json::from_slice(&response_body).map_err(|_| Error::InvalidResponse)?;
            self.profile.admit_response(request, &response)?;
            Ok((response_body, response))
        })
        .await
        .map_err(|_| Error::Deadline)?
    }
}

async fn run_client_exchange(
    profile: &Profile,
    request: &ExchangeRequest,
    body: &[u8],
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) -> Result<(Vec<u8>, ExchangeResponse), Error> {
    write_body(&mut send, body).await?;
    send.finish().map_err(|_| Error::Transport)?;
    let response_body = read_body(&mut recv, profile).await?;
    require_end(&mut recv).await?;
    let response: ExchangeResponse =
        serde_json::from_slice(&response_body).map_err(|_| Error::InvalidResponse)?;
    profile.admit_response(request, &response)?;
    Ok((response_body, response))
}

fn map_pool_error(err: PoolConnectError) -> Error {
    match err {
        PoolConnectError::Timeout { .. } => Error::Deadline,
        _ => Error::Transport,
    }
}

#[derive(Clone, Debug)]
struct WorkflowProtocolHandler {
    profile: Arc<Profile>,
    concurrency: Arc<Semaphore>,
}

impl ProtocolHandler for WorkflowProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        if self.profile.admit_peer(connection.remote_id()).is_err() {
            connection.close(0u32.into(), b"peer denied");
            return Err(AcceptError::from_err(Error::PeerDenied));
        }
        let mut tasks = JoinSet::new();
        let closed = connection.closed();
        tokio::pin!(closed);
        loop {
            tokio::select! {
                _ = &mut closed => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {}
                accepted = connection.accept_bi() => {
                    let Ok((mut send, mut recv)) = accepted else {
                        break;
                    };
                    let Ok(permit) = self.concurrency.clone().try_acquire_owned() else {
                        let _ = send.reset(0u32.into());
                        let _ = recv.stop(0u32.into());
                        continue;
                    };
                    let profile = Arc::clone(&self.profile);
                    tasks.spawn(async move {
                        let outcome = timeout(deadline(&profile), async {
                            let body = read_body(&mut recv, &profile).await?;
                            require_end(&mut recv).await?;
                            let request: ExchangeRequest =
                                serde_json::from_slice(&body).map_err(|_| Error::InvalidRequest)?;
                            profile.admit_request(&request)?;
                            let response_body = forward_local(&profile, &request, &body).await?;
                            write_body(&mut send, &response_body).await?;
                            send.finish().map_err(|_| Error::Transport)?;
                            Ok::<(), Error>(())
                        })
                        .await;
                        drop(permit);
                        match outcome {
                            Ok(Ok(())) => {
                                let _acknowledged = send.stopped().await;
                            }
                            Ok(Err(_)) | Err(_) => {
                                let _ = send.reset(0u32.into());
                                let _ = recv.stop(0u32.into());
                            }
                        }
                    });
                }
            }
        }
        tasks.abort_all();
        while tasks.join_next().await.is_some() {}
        Ok(())
    }
}

// r[impl kiln.iroh.workflow.peers] r[impl kiln.iroh.workflow.transport]
// r[impl kiln.n0.iroh15.router_access] r[impl kiln.n0.iroh15.router_access.denied]
pub async fn serve_worker(
    endpoint: Endpoint,
    profile: Profile,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    let readiness = Watchable::new(TransportReadiness::Starting);
    serve_worker_with_readiness(endpoint, profile, readiness, shutdown).await
}

pub async fn serve_worker_with_readiness(
    endpoint: Endpoint,
    profile: Profile,
    readiness: Watchable<TransportReadiness>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    profile.admit()?;
    let profile = Arc::new(profile);
    let concurrency = Arc::new(Semaphore::new(
        (profile.transport.limits.maximum_connections as usize).max(1),
    ));
    let workflow_handler = WorkflowProtocolHandler {
        profile: Arc::clone(&profile),
        concurrency: Arc::clone(&concurrency),
    };
    let irpc_handler = WorkflowIrpcProtocolHandler::new(
        Arc::clone(&profile),
        Arc::new(UnixSocketRpcHandler::new(Arc::clone(&profile))),
        concurrency,
    );
    let workflow_limiter = Arc::clone(&profile);
    let irpc_limiter = Arc::clone(&profile);
    let router = Router::builder(endpoint)
        .accept(
            ALPN,
            AccessLimit::new(workflow_handler, move |peer| {
                workflow_limiter.admit_peer(peer).is_ok()
            }),
        )
        .accept(
            IRPC_ALPN,
            AccessLimit::new(irpc_handler, move |peer| {
                irpc_limiter.admit_peer(peer).is_ok()
            }),
        )
        .spawn();
    let _ = readiness.set(TransportReadiness::Ready {
        lan_mdns_enabled: profile.allow_lan_mdns,
        pooled_connections_limit: usize::min(
            profile.transport.limits.maximum_connections as usize,
            MAX_POOLED_CONNECTIONS,
        ),
    });
    shutdown.await;
    let _ = readiness.set(TransportReadiness::ShuttingDown);
    let shutdown_result = router.shutdown().await.map_err(|_| Error::Transport);
    let _ = readiness.set(TransportReadiness::Stopped);
    shutdown_result
}

// The original bytes and native identities cross the bridge unchanged. No errors
// here are promoted into a safe retry or a synthetic workflow result.
pub(crate) async fn forward_local(
    profile: &Profile,
    request: &ExchangeRequest,
    body: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut socket = UnixStream::connect(&profile.socket_path)
        .await
        .map_err(|_| Error::Provider)?;
    write_body(&mut socket, body).await?;
    socket.shutdown().await.map_err(|_| Error::Provider)?;
    let response_body = read_body(&mut socket, profile).await?;
    let response: ExchangeResponse =
        serde_json::from_slice(&response_body).map_err(|_| Error::InvalidResponse)?;
    profile.admit_response(request, &response)?;
    Ok(response_body)
}

// r[impl kiln.iroh.workflow.transport] r[impl kiln.iroh.workflow.recovery]
pub async fn serve_proxy(
    endpoint: Endpoint,
    remote: EndpointAddr,
    profile: Profile,
    shutdown: impl Future<Output = ()>,
) -> Result<(), Error> {
    let client = IrohClient::new(endpoint.clone(), remote, profile)?;
    let profile = Arc::clone(&client.profile);
    let listener = UnixListener::bind(&profile.socket_path).map_err(|_| Error::LocalSocket)?;
    let metadata =
        std::fs::symlink_metadata(&profile.socket_path).map_err(|_| Error::LocalSocket)?;
    let _owned_socket = OwnedSocket {
        path: profile.socket_path.clone(),
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    std::fs::set_permissions(&profile.socket_path, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| Error::LocalSocket)?;
    tokio::pin!(shutdown);
    let mut tasks = JoinSet::new();
    let result = loop {
        tokio::select! {
            _ = &mut shutdown => break Ok(()),
            joined = tasks.join_next(), if !tasks.is_empty() => {
                if joined.is_some_and(|result| result.is_err()) {
                    break Err(Error::Transport);
                }
            }
            accepted = listener.accept() => {
                let (mut socket, _) = match accepted {
                    Ok(accepted) => accepted,
                    Err(_) => break Err(Error::LocalSocket),
                };
                let user_id = match socket.peer_cred() {
                    Ok(credentials) => credentials.uid(),
                    Err(_) => continue,
                };
                if !profile.transport.peers.allowed_user_ids.contains(&user_id)
                    || tasks.len() >= profile.transport.limits.maximum_connections as usize {
                    continue;
                }
                let client = client.clone();
                tasks.spawn(async move {
                    let _outcome = timeout(deadline(&client.profile), async {
                        let body = read_body(&mut socket, &client.profile).await?;
                        require_end(&mut socket).await?;
                        let request: ExchangeRequest = serde_json::from_slice(&body).map_err(|_| Error::InvalidRequest)?;
                        client.profile.admit_request(&request)?;
                        let (response_body, _response) = client.exchange_body(&request, &body).await?;
                        write_body(&mut socket, &response_body).await?;
                        socket.shutdown().await.map_err(|_| Error::LocalSocket)
                    }).await;
                    // Dropping the socket without a response preserves UnknownAfterWrite
                    // in the existing native consumer, including ambiguous provider errors.
                });
            }
        }
    };
    stop_tasks(&mut tasks).await;
    endpoint.close().await;
    result
}

pub(crate) fn deadline(profile: &Profile) -> Duration {
    Duration::from_millis(profile.exchange_timeout_ms)
}

pub(crate) fn check_length(length: usize, profile: &Profile) -> Result<(), Error> {
    if length == 0 || length > profile.transport.limits.maximum_frame_bytes as usize {
        Err(Error::FrameTooLarge)
    } else {
        Ok(())
    }
}

const READ_BODY_CHUNK_BYTES: usize = 64 * 1024;

async fn read_body_bounded(
    reader: &mut (impl AsyncRead + Unpin),
    max_frame_bytes: usize,
) -> Result<Vec<u8>, Error> {
    let length = reader.read_u32().await.map_err(|_| Error::Transport)? as usize;
    if length == 0 || length > max_frame_bytes {
        return Err(Error::FrameTooLarge);
    }
    let mut body = Vec::with_capacity(length.min(READ_BODY_CHUNK_BYTES));
    let mut chunk = [0u8; READ_BODY_CHUNK_BYTES];
    let mut remaining = length;
    while remaining > 0 {
        let to_read = remaining.min(READ_BODY_CHUNK_BYTES);
        let read = reader
            .read(&mut chunk[..to_read])
            .await
            .map_err(|_| Error::Transport)?;
        if read == 0 {
            return Err(Error::Transport);
        }
        body.extend_from_slice(&chunk[..read]);
        remaining -= read;
    }
    Ok(body)
}

async fn read_body(
    reader: &mut (impl AsyncRead + Unpin),
    profile: &Profile,
) -> Result<Vec<u8>, Error> {
    read_body_bounded(
        reader,
        profile.transport.limits.maximum_frame_bytes as usize,
    )
    .await
}

async fn write_body(writer: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> Result<(), Error> {
    let length = u32::try_from(body.len()).map_err(|_| Error::FrameTooLarge)?;
    writer
        .write_u32(length)
        .await
        .map_err(|_| Error::Transport)?;
    writer.write_all(body).await.map_err(|_| Error::Transport)
}

async fn require_end(reader: &mut (impl AsyncRead + Unpin)) -> Result<(), Error> {
    let mut extra = [0];
    match reader.read(&mut extra).await {
        Ok(0) => Ok(()),
        _ => Err(Error::InvalidRequest),
    }
}

async fn stop_tasks(tasks: &mut JoinSet<()>) {
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
}

struct OwnedSocket {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Drop for OwnedSocket {
    fn drop(&mut self) {
        if std::fs::symlink_metadata(&self.path)
            .is_ok_and(|metadata| metadata.dev() == self.device && metadata.ino() == self.inode)
        {
            let _cleanup = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[tokio::test]
    async fn read_body_reads_multi_chunk_payload_and_rejects_truncated_large_prefix_without_eager_alloc()
     {
        let max_frame_bytes = 512 * 1024;

        // 1. Multi-chunk (> 64 KiB) payload round-trips intact.
        let payload = vec![0x5Au8; READ_BODY_CHUNK_BYTES * 2 + 137];
        let mut framed = Vec::with_capacity(4 + payload.len());
        framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        framed.extend_from_slice(&payload);
        let mut cursor = Cursor::new(framed);
        let read = read_body_bounded(&mut cursor, max_frame_bytes)
            .await
            .expect("multi-chunk read_body_bounded should succeed");
        assert_eq!(read, payload);

        // 2. Truncated frame claiming maximum_frame_bytes fails cleanly without allocating full length.
        let mut truncated = Vec::new();
        truncated.extend_from_slice(&(max_frame_bytes as u32).to_be_bytes());
        truncated.extend_from_slice(b"short");
        let mut truncated_cursor = Cursor::new(truncated);
        assert_eq!(
            read_body_bounded(&mut truncated_cursor, max_frame_bytes).await,
            Err(Error::Transport)
        );
    }
}
