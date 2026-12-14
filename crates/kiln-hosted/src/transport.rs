use std::fmt;
use std::future::Future;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iroh::address_lookup::memory::MemoryLookup;
use iroh::endpoint::{BindOpts, Connection, QuicTransportConfig, VarInt, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use iroh_mdns_address_lookup::MdnsAddressLookup;
use iroh_util::access_limit::AccessLimit;
use iroh_util::connection_pool::{ConnectionPool, ConnectionRef, Options};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinSet;

pub use crate::irpc_transport::{
    BoundedFrame, HostedIrpcClient, HostedIrpcProtocol, HostedIrpcStreamRx, HostedIrpcStreamTx,
    HostedRpcCall, HostedRpcMessage, HostedRpcProtocol, HostedRpcStream, IRPC_ALPN,
};
pub use crate::ticket::{
    HostedEndpointTicket, MAX_TICKET_ADDRS, MAX_TICKET_BYTES, admit_endpoint_addr,
};
use crate::{EXCHANGE_TIMEOUT_MS, MAX_CONNECTIONS, MAX_FRAME_BYTES, Request, Response};
use serde::{Deserialize, Serialize};

pub const ALPN: &[u8] = b"kiln.customer.v1";
/// Maximum number of pooled QUIC connections retained by [`HostedIrohClient`].
pub const MAX_POOLED_CONNECTIONS: usize = MAX_CONNECTIONS;
/// Maximum number of concurrent pending connect attempts inside [`ConnectionPool`].
pub const MAX_PENDING_POOLED_CONNECTIONS: usize = 16;
/// Idle eviction timeout (in milliseconds) for unused pooled QUIC connections.
pub const POOL_IDLE_TIMEOUT_MS: u64 = EXCHANGE_TIMEOUT_MS;
/// Maximum number of entries permitted in an explicit pre-accept peer allowlist.
pub const MAX_ALLOWED_PEERS: usize = 4_096;
const MAX_CONCURRENT_BIDI_STREAMS: u32 = 32;

/// Pre-accept peer admission predicate invoked by [`AccessLimit`].
pub type PeerAdmission = Arc<dyn Fn(EndpointId) -> bool + Send + Sync + 'static>;

#[derive(Debug)]
pub(crate) struct InFlightTracker {
    active: AtomicUsize,
    notify: Notify,
}

pub(crate) struct InFlightGuard<'a> {
    tracker: &'a InFlightTracker,
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if self.tracker.active.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.tracker.notify.notify_waiters();
        }
    }
}

impl InFlightTracker {
    pub(crate) fn new() -> Self {
        Self {
            active: AtomicUsize::new(0),
            notify: Notify::new(),
        }
    }

    pub(crate) fn enter(&self) -> InFlightGuard<'_> {
        self.active.fetch_add(1, Ordering::SeqCst);
        InFlightGuard { tracker: self }
    }

    pub(crate) async fn wait_drained(&self, bound: Duration) {
        let deadline = tokio::time::Instant::now() + bound;
        loop {
            let notified = self.notify.notified();
            if self.active.load(Ordering::SeqCst) == 0 {
                return;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return;
            }
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkProfile {
    pub key_file: PathBuf,
    pub bind_address: SocketAddr,
    pub relay_urls: Vec<String>,
    /// Explicit opt-in for LAN mDNS address discovery (`false` / fail-closed by default).
    #[serde(default)]
    pub allow_mdns: bool,
    /// Optional explicit pre-accept peer allowlist enforced by [`AccessLimit`]
    /// before `accept()` runs. When `None`, membership/invitation checks run
    /// in [`crate::service::Service`]. When `Some`, only listed [`EndpointId`]s
    /// are accepted at the QUIC router boundary.
    #[serde(default)]
    pub allowed_peers: Option<Vec<String>>,
}

impl NetworkProfile {
    // r[impl kiln.hosted.iroh]
    pub fn admit(&self) -> Result<(), String> {
        if !self.key_file.is_absolute() || self.relay_urls.len() > 8 {
            return Err("network profile rejected".into());
        }
        for value in &self.relay_urls {
            if !value.starts_with("https://")
                || value.contains(['@', '?', '#'])
                || value.len() > 2048
                || value.parse::<RelayUrl>().is_err()
            {
                return Err("explicit HTTPS relay required".into());
            }
        }
        if let Some(peers) = &self.allowed_peers
            && (peers.len() > MAX_ALLOWED_PEERS
                || peers.iter().any(|peer| peer.parse::<EndpointId>().is_err()))
        {
            return Err("network allowed_peers policy rejected".into());
        }
        Ok(())
    }

    /// Enforce pre-accept peer admission when `allowed_peers` is configured.
    #[must_use]
    pub fn admit_peer(&self, peer: EndpointId) -> bool {
        match &self.allowed_peers {
            Some(peers) => peers
                .iter()
                .any(|allowed| allowed.parse::<EndpointId>().is_ok_and(|id| id == peer)),
            None => true,
        }
    }
}

pub fn private_bytes(path: &Path, maximum: usize) -> Result<Vec<u8>, String> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| "private file unavailable")?;
    let meta = file
        .metadata()
        .map_err(|_| "private file metadata unavailable")?;
    let uid = std::fs::metadata("/proc/self")
        .map_err(|_| "process owner unavailable")?
        .uid();
    if !meta.is_file()
        || meta.uid() != uid
        || meta.mode() & 0o077 != 0
        || meta.nlink() != 1
        || meta.len() > maximum as u64
    {
        return Err("private owned regular file required".into());
    }
    let mut bytes = Vec::new();
    file.take(maximum as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "private file read failed")?;
    if bytes.len() > maximum {
        return Err("private file exceeds bound".into());
    }
    Ok(bytes)
}

pub fn keygen(path: &Path) -> Result<String, String> {
    let mut bytes = zeroize::Zeroizing::new([0_u8; 32]);
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(bytes.as_mut()))
        .map_err(|_| "key entropy unavailable")?;
    let key = SecretKey::from_bytes(&bytes);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .map_err(|_| "key target exists or unavailable")?;
    file.write_all(bytes.as_ref())
        .and_then(|()| file.sync_all())
        .map_err(|_| "key persistence failed")?;
    Ok(key.public().to_string())
}

pub async fn bind(profile: &NetworkProfile) -> Result<Endpoint, String> {
    profile.admit()?;
    let bytes = zeroize::Zeroizing::new(private_bytes(&profile.key_file, 32)?);
    let seed: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| "key must contain 32 raw bytes")?;
    let relays = profile
        .relay_urls
        .iter()
        .map(|v| {
            v.parse::<RelayUrl>()
                .map_err(|_| "relay rejected".to_owned())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let stream_window =
        VarInt::from_u64((MAX_FRAME_BYTES + 4) as u64).map_err(|_| "receive window rejected")?;
    let conn_window = VarInt::from_u64(((MAX_FRAME_BYTES + 4) as u64).saturating_mul(4))
        .map_err(|_| "connection receive window rejected")?;
    let transport = QuicTransportConfig::builder()
        .max_concurrent_bidi_streams(MAX_CONCURRENT_BIDI_STREAMS.into())
        .max_concurrent_uni_streams(0_u32.into())
        .stream_receive_window(stream_window)
        .receive_window(conn_window)
        .send_window(((MAX_FRAME_BYTES + 4) as u64).saturating_mul(4))
        .datagram_receive_buffer_size(None)
        .max_idle_timeout(Some(
            Duration::from_millis(EXCHANGE_TIMEOUT_MS)
                .try_into()
                .map_err(|_| "idle timeout rejected")?,
        ))
        .build();
    // The minimal preset installs only the ring crypto provider: no address
    // lookup service and no relay unless the profile explicitly enables one.
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::from_bytes(&seed))
        .relay_mode(if relays.is_empty() {
            RelayMode::Disabled
        } else {
            RelayMode::Custom(RelayMap::from_iter(relays))
        })
        .transport_config(transport)
        .alpns(vec![ALPN.to_vec(), IRPC_ALPN.to_vec()])
        .clear_ip_transports();
    if profile.allow_mdns {
        builder = builder.address_lookup(MdnsAddressLookup::builder());
    }
    // The configured address is required; the supplemental loopback of the
    // other family is optional, so an IPv4-only host still binds.
    let optional = |prefix: u8| {
        BindOpts::default()
            .set_is_required(false)
            .set_is_default_route(false)
            .set_prefix_len(prefix)
    };
    let builder = match profile.bind_address {
        SocketAddr::V4(v) => builder.bind_addr(v).and_then(|b| {
            b.bind_addr_with_opts(
                SocketAddrV6::new(Ipv6Addr::LOCALHOST, 0, 0, 0),
                optional(128),
            )
        }),
        SocketAddr::V6(v) => builder.bind_addr(v).and_then(|b| {
            b.bind_addr_with_opts(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0), optional(32))
        }),
    }
    .map_err(|_| "endpoint bind failed")?;
    tokio::time::timeout(Duration::from_millis(EXCHANGE_TIMEOUT_MS), builder.bind())
        .await
        .map_err(|_| "endpoint bind deadline")?
        .map_err(|_| "endpoint bind failed".into())
}

async fn read_frame(reader: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>, String> {
    let size = reader
        .read_u32()
        .await
        .map_err(|_| "frame header unavailable")? as usize;
    if size == 0 || size > MAX_FRAME_BYTES {
        return Err("frame outside bound".into());
    }
    let mut body = vec![0; size];
    reader
        .read_exact(&mut body)
        .await
        .map_err(|_| "frame incomplete")?;
    let mut extra = [0];
    if reader
        .read(&mut extra)
        .await
        .map_err(|_| "frame end unavailable")?
        != 0
    {
        return Err("trailing frame bytes rejected".into());
    }
    Ok(body)
}

async fn write_frame(writer: &mut (impl AsyncWrite + Unpin), body: &[u8]) -> Result<(), String> {
    if body.is_empty() || body.len() > MAX_FRAME_BYTES {
        return Err("response exceeds bound".into());
    }
    writer
        .write_u32(u32::try_from(body.len()).map_err(|_| "frame length rejected")?)
        .await
        .map_err(|_| "frame write failed")?;
    writer
        .write_all(body)
        .await
        .map_err(|_| "frame write failed".into())
}

/// Default bounded [`Options`] for [`HostedIrohClient`]'s [`ConnectionPool`].
#[must_use]
pub fn default_pool_options() -> Options {
    let mut options = Options::default();
    options.idle_timeout = Duration::from_millis(POOL_IDLE_TIMEOUT_MS);
    options.connect_timeout = Duration::from_millis(EXCHANGE_TIMEOUT_MS);
    options.max_connections = MAX_POOLED_CONNECTIONS;
    options.max_pending_connections = MAX_PENDING_POOLED_CONNECTIONS;
    options
}

/// Pooled `iroh` RPC client built on [`iroh_util::ConnectionPool`] and an
/// endpoint-attached [`MemoryLookup`] resolver for explicit [`EndpointAddr`]s.
#[derive(Clone)]
pub struct HostedIrohClient {
    endpoint: Endpoint,
    pool: ConnectionPool,
    irpc_pool: ConnectionPool,
    lookup: MemoryLookup,
}

impl fmt::Debug for HostedIrohClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedIrohClient")
            .field("endpoint_id", &self.endpoint.id().fmt_short().to_string())
            .finish_non_exhaustive()
    }
}

impl HostedIrohClient {
    /// Construct a pooled client attached to `endpoint` with [`default_pool_options`].
    ///
    /// # Errors
    /// Returns an error if the endpoint address lookup registry is unavailable.
    pub fn new(endpoint: Endpoint) -> Result<Self, String> {
        Self::with_options(endpoint, default_pool_options())
    }

    /// Construct a pooled client attached to `endpoint` with explicit [`Options`].
    ///
    /// # Errors
    /// Returns an error if the endpoint address lookup registry is unavailable.
    pub fn with_options(endpoint: Endpoint, options: Options) -> Result<Self, String> {
        let lookup = MemoryLookup::new();
        endpoint
            .address_lookup()
            .map_err(|_| "endpoint address lookup unavailable")?
            .add(lookup.clone());
        let pool = ConnectionPool::new(endpoint.clone(), ALPN, options.clone());
        let irpc_pool = ConnectionPool::new(endpoint.clone(), IRPC_ALPN, options);
        Ok(Self {
            endpoint,
            pool,
            irpc_pool,
            lookup,
        })
    }

    /// Construct a pooled client and immediately register `remote`'s addressing
    /// information.
    ///
    /// # Errors
    /// Returns an error if the endpoint address lookup registry is unavailable.
    pub fn with_remote(endpoint: Endpoint, remote: EndpointAddr) -> Result<Self, String> {
        let client = Self::new(endpoint)?;
        client.register_remote(&remote);
        Ok(client)
    }

    /// Register or refresh a remote endpoint's addressing metadata in the
    /// client's [`MemoryLookup`] table.
    pub fn register_remote(&self, remote: &EndpointAddr) {
        self.lookup.set_endpoint_info(remote.clone());
    }

    /// Register a remote endpoint from an admitted [`HostedEndpointTicket`].
    pub fn register_ticket(&self, ticket: &HostedEndpointTicket) {
        self.register_remote(ticket.endpoint_addr());
    }

    /// Obtain a live or newly dialed [`ConnectionRef`] for `remote` from the pool.
    ///
    /// # Errors
    /// Returns an error if the pool fails to establish or verify the connection.
    pub async fn get_or_connect(&self, remote: &EndpointAddr) -> Result<ConnectionRef, String> {
        self.register_remote(remote);
        let conn = self
            .pool
            .get_or_connect(remote.id)
            .await
            .map_err(|_| "customer connection unavailable".to_owned())?;
        if conn.remote_id() != remote.id {
            return Err("server identity mismatch".into());
        }
        Ok(conn)
    }

    /// Explicitly evict and close any pooled connection for `remote_id`.
    ///
    /// # Errors
    /// Returns an error if the pool actor has shut down.
    pub async fn close_peer(&self, remote_id: EndpointId) -> Result<(), String> {
        self.pool
            .close(remote_id)
            .await
            .map_err(|_| "connection pool unavailable".to_owned())?;
        self.irpc_pool
            .close(remote_id)
            .await
            .map_err(|_| "connection pool unavailable".to_owned())
    }

    /// Build a pooled [`HostedIrpcClient`] targeting `remote` over [`IRPC_ALPN`].
    #[must_use]
    pub fn irpc_client(&self, remote: &EndpointAddr) -> HostedIrpcClient {
        self.register_remote(remote);
        HostedIrpcClient::from_pool(self.irpc_pool.clone(), remote.id)
    }

    /// Execute a hosted [`Request`] over the pooled [`ALPN`] connection,
    /// keeping the underlying QUIC connection open in the pool for reuse.
    ///
    /// # Errors
    /// Returns an error if request admission fails, the exchange times out,
    /// or the remote connection fails/rejects the exchange.
    pub async fn call_remote(
        &self,
        remote: &EndpointAddr,
        request: &Request,
    ) -> Result<Response, String> {
        request.admit()?;
        let body = serde_json::to_vec(request).map_err(|_| "request encoding failed")?;
        if body.is_empty() || body.len() > MAX_FRAME_BYTES {
            return Err("request exceeds frame bound".into());
        }
        tokio::time::timeout(Duration::from_millis(EXCHANGE_TIMEOUT_MS), async {
            self.register_remote(remote);
            let conn = self.get_or_connect(remote).await?;
            let (mut send, mut recv) = match conn.open_bi().await {
                Ok(pair) => pair,
                Err(_) => {
                    drop(conn);
                    let _ = self.pool.close(remote.id).await;
                    let fresh = self.get_or_connect(remote).await?;
                    fresh
                        .open_bi()
                        .await
                        .map_err(|_| "request stream unavailable".to_owned())?
                }
            };
            write_frame(&mut send, &body).await?;
            send.finish().map_err(|_| "request finish failed")?;
            let bytes = read_frame(&mut recv).await?;
            let response: Response =
                serde_json::from_slice(&bytes).map_err(|_| "response contract rejected")?;
            if response.schema != crate::SCHEMA || response.request_id != request.request_id {
                return Err("response identity mismatch".into());
            }
            Ok(response)
        })
        .await
        .map_err(|_| "customer exchange timed out; recover the same request identity".to_owned())?
    }
}

pub async fn call(
    endpoint: &Endpoint,
    remote: &EndpointAddr,
    request: &Request,
) -> Result<Response, String> {
    request.admit()?;
    let body = serde_json::to_vec(request).map_err(|_| "request encoding failed")?;
    tokio::time::timeout(Duration::from_millis(EXCHANGE_TIMEOUT_MS), async {
        let connection = endpoint
            .connect(remote.clone(), ALPN)
            .await
            .map_err(|_| "customer connection unavailable")?;
        if connection.remote_id() != remote.id {
            return Err("server identity mismatch".into());
        }
        let result = async {
            let (mut send, mut recv) = connection
                .open_bi()
                .await
                .map_err(|_| "request stream unavailable")?;
            write_frame(&mut send, &body).await?;
            send.finish().map_err(|_| "request finish failed")?;
            let bytes = read_frame(&mut recv).await?;
            let response: Response =
                serde_json::from_slice(&bytes).map_err(|_| "response contract rejected")?;
            if response.schema != crate::SCHEMA || response.request_id != request.request_id {
                return Err("response identity mismatch".into());
            }
            Ok(response)
        }
        .await;
        connection.close(0_u32.into(), b"customer exchange ended");
        result
    })
    .await
    .map_err(|_| "customer exchange timed out; recover the same request identity".to_owned())?
}

async fn handle_customer_stream(
    service: Arc<Mutex<crate::service::Service>>,
    peer: String,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
) -> Result<(), String> {
    let body = read_frame(&mut recv).await?;
    let request: Request =
        serde_json::from_slice(&body).map_err(|_| "request JSON rejected".to_owned())?;
    let response = tokio::task::spawn_blocking(move || {
        let mut session = service
            .lock()
            .map_err(|_| "service lock unavailable".to_owned())?
            .fork()?;
        Ok::<Response, String>(session.handle(&peer, request))
    })
    .await
    .map_err(|_| "service task failed")??;
    let bytes = serde_json::to_vec(&response).map_err(|_| "response encoding failed")?;
    write_frame(&mut send, &bytes).await?;
    send.finish().map_err(|_| "response finish failed")?;
    let _ack = send.stopped().await;
    Ok(())
}

/// Server-side [`ProtocolHandler`] for [`ALPN`], designed to be wrapped by
/// [`iroh_util::AccessLimit`] inside [`iroh::protocol::Router`].
#[derive(Clone)]
pub struct HostedCustomerProtocol {
    service: Arc<Mutex<crate::service::Service>>,
    connections: Arc<Semaphore>,
    in_flight: Arc<InFlightTracker>,
}

impl fmt::Debug for HostedCustomerProtocol {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostedCustomerProtocol")
            .field("available_permits", &self.connections.available_permits())
            .finish_non_exhaustive()
    }
}

pub(crate) fn new_protocol_guards() -> (Arc<Semaphore>, Arc<InFlightTracker>) {
    (
        Arc::new(Semaphore::new(MAX_CONNECTIONS)),
        Arc::new(InFlightTracker::new()),
    )
}

impl HostedCustomerProtocol {
    /// Construct a new customer protocol handler backed by `service`.
    #[must_use]
    pub fn new(service: Arc<Mutex<crate::service::Service>>) -> Self {
        let (connections, in_flight) = new_protocol_guards();
        Self {
            service,
            connections,
            in_flight,
        }
    }
}

impl ProtocolHandler for HostedCustomerProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let Ok(_conn_permit) = Arc::clone(&self.connections).try_acquire_owned() else {
            connection.close(1_u32.into(), b"max connections exceeded");
            return Err(AcceptError::from_err(std::io::Error::other(
                "max connections exceeded",
            )));
        };
        let peer = connection.remote_id().to_string();
        let mut streams = JoinSet::new();
        loop {
            tokio::select! {
                joined = streams.join_next(), if !streams.is_empty() => {
                    match joined {
                        Some(Ok(Ok(()))) => {}
                        Some(Ok(Err(()))) | Some(Err(_)) => {
                            connection.close(1_u32.into(), b"customer frame rejected");
                            streams.abort_all();
                            while streams.join_next().await.is_some() {}
                            return Ok(());
                        }
                        None => {}
                    }
                }
                accepted = connection.accept_bi() => {
                    let Ok((send, recv)) = accepted else {
                        break;
                    };
                    if streams.len() >= MAX_CONCURRENT_BIDI_STREAMS as usize {
                        connection.close(1_u32.into(), b"stream bound exceeded");
                        streams.abort_all();
                        while streams.join_next().await.is_some() {}
                        return Ok(());
                    }
                    let service = Arc::clone(&self.service);
                    let peer = peer.clone();
                    let in_flight = Arc::clone(&self.in_flight);
                    streams.spawn(async move {
                        let _guard = in_flight.enter();
                        let outcome = tokio::time::timeout(
                            Duration::from_millis(EXCHANGE_TIMEOUT_MS),
                            handle_customer_stream(service, peer, send, recv),
                        )
                        .await;
                        match outcome {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(_)) | Err(_) => Err(()),
                        }
                    });
                }
            }
        }
        while streams.join_next().await.is_some() {}
        Ok(())
    }

    async fn shutdown(&self) {
        // Accepted synchronous effects finish and retain their durable receipts before exit.
        self.in_flight
            .wait_drained(Duration::from_millis(EXCHANGE_TIMEOUT_MS))
            .await;
    }
}

/// Spawn a multi-ALPN [`Router`] serving both [`ALPN`] and [`IRPC_ALPN`], each
/// wrapped with [`AccessLimit`] enforcing `peer_admission` before `accept()`.
///
/// # Errors
/// Currently infallible (`Ok`), returning `Result` for future router policy checks.
pub fn spawn_router(
    endpoint: Endpoint,
    service: Arc<Mutex<crate::service::Service>>,
    peer_admission: PeerAdmission,
) -> Result<Router, String> {
    let customer_admission = Arc::clone(&peer_admission);
    let customer = AccessLimit::new(
        HostedCustomerProtocol::new(Arc::clone(&service)),
        move |peer| customer_admission(peer),
    );
    let irpc = AccessLimit::new(HostedIrpcProtocol::new(service), move |peer| {
        peer_admission(peer)
    });
    Ok(Router::builder(endpoint)
        .accept(ALPN, customer)
        .accept(IRPC_ALPN, irpc)
        .spawn())
}

// r[impl kiln.hosted.iroh]
pub async fn serve(
    endpoint: Endpoint,
    service: Arc<Mutex<crate::service::Service>>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), String> {
    let network = {
        let guard = service
            .lock()
            .map_err(|_| "service lock unavailable".to_owned())?;
        guard.profile.network.clone()
    };
    network.admit()?;
    let router = spawn_router(
        endpoint,
        service,
        Arc::new(move |peer| network.admit_peer(peer)),
    )?;
    shutdown.await;
    router
        .shutdown()
        .await
        .map_err(|_| "customer router shutdown failed".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SCHEMA;
    use crate::service::{Profile as ServiceProfile, Service};
    use serde_json::json;
    use std::collections::BTreeSet;
    use std::os::unix::fs::PermissionsExt;
    use tokio::sync::oneshot;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    struct TestFixture {
        _dir: tempfile::TempDir,
        service_profile: ServiceProfile,
        owner: String,
        owner_network: NetworkProfile,
        other: String,
        other_network: NetworkProfile,
    }

    fn make_identity(dir: &Path, name: &str) -> Result<(String, NetworkProfile), String> {
        let key_file = dir.join(format!("{name}.key"));
        let peer = keygen(&key_file)?;
        let bind_address: SocketAddr =
            "127.0.0.1:0".parse().map_err(|_| "loopback parse failed")?;
        Ok((
            peer,
            NetworkProfile {
                key_file,
                bind_address,
                relay_urls: Vec::new(),
                allow_mdns: false,
                allowed_peers: None,
            },
        ))
    }

    impl TestFixture {
        fn new() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
            let dir = tempfile::tempdir()?;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
            let (owner, owner_network) = make_identity(dir.path(), "owner")?;
            let (other, other_network) = make_identity(dir.path(), "other")?;
            let (_, server_network) = make_identity(dir.path(), "server")?;
            let service_profile = ServiceProfile {
                schema: SCHEMA.into(),
                service_id: "transport-unit-service".into(),
                state_directory: dir.path().join("state"),
                network: server_network,
                bootstrap_peer: owner.clone(),
                bootstrap_organization: "unit-org".into(),
                operator_peers: vec![owner.clone()],
                source_profiles: Vec::new(),
                operations: None,
                secrets: None,
                execution: None,
                lattice_execution: Vec::new(),
                fleet: None,
            };
            Ok(Self {
                _dir: dir,
                service_profile,
                owner,
                owner_network,
                other,
                other_network,
            })
        }
    }

    fn loopback_addr(endpoint: &Endpoint) -> Result<EndpointAddr, String> {
        let sockets = endpoint.bound_sockets();
        let v4 = sockets
            .iter()
            .copied()
            .find(SocketAddr::is_ipv4)
            .ok_or("missing IPv4 loopback socket")?;
        Ok(EndpointAddr::new(endpoint.id()).with_ip_addr(v4))
    }

    fn make_request(id: &str, action: &str, input: serde_json::Value) -> Request {
        Request {
            schema: SCHEMA.into(),
            organization: "unit-org".into(),
            request_id: id.into(),
            action: action.into(),
            input,
        }
    }

    #[derive(Clone, Debug)]
    struct CountingProtocol {
        accepted: Arc<AtomicUsize>,
    }

    impl ProtocolHandler for CountingProtocol {
        async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
            self.accepted.fetch_add(1, Ordering::SeqCst);
            let (mut send, mut recv) = connection.accept_bi().await?;
            let _ = tokio::io::copy(&mut recv, &mut send).await?;
            send.finish()?;
            connection.closed().await;
            Ok(())
        }
    }

    #[tokio::test]
    async fn router_access_limit_rejects_denied_peer_before_accept_and_admits_owner() -> TestResult
    {
        let mut fixture = TestFixture::new()?;
        fixture.service_profile.network.allowed_peers = Some(vec![fixture.owner.clone()]);
        let owner_id: EndpointId = fixture.owner.parse()?;

        // Part 1: Verify AccessLimit invokes limiter BEFORE inner ProtocolHandler::accept().
        let count_ep = bind(&fixture.service_profile.network).await?;
        let count_remote = loopback_addr(&count_ep)?;
        let accepted_count = Arc::new(AtomicUsize::new(0));
        let count_router = Router::builder(count_ep)
            .accept(
                b"kiln.test.count.v1",
                AccessLimit::new(
                    CountingProtocol {
                        accepted: Arc::clone(&accepted_count),
                    },
                    move |peer| peer == owner_id,
                ),
            )
            .spawn();

        let denied_ep = bind(&fixture.other_network).await?;
        let denied_conn = denied_ep
            .connect(count_remote.clone(), b"kiln.test.count.v1")
            .await?;
        let (_ds, mut dr) = denied_conn.open_bi().await?;
        assert!(
            dr.read_to_end(1024).await.is_err(),
            "denied peer stream must fail closed"
        );
        assert_eq!(
            accepted_count.load(Ordering::SeqCst),
            0,
            "AccessLimit must reject denied peer before inner accept() runs"
        );
        denied_ep.close().await;

        let owner_ep = bind(&fixture.owner_network).await?;
        let owner_conn = owner_ep
            .connect(count_remote, b"kiln.test.count.v1")
            .await?;
        let (mut os, mut or) = owner_conn.open_bi().await?;
        os.write_all(b"ping").await?;
        os.finish()?;
        let echoed = or.read_to_end(1024).await?;
        assert_eq!(echoed, b"ping");
        assert_eq!(accepted_count.load(Ordering::SeqCst), 1);
        owner_conn.close(0_u32.into(), b"done");
        owner_ep.close().await;
        let _ = count_router.shutdown().await;

        // Part 2: Verify transport::serve enforces allowed_peers across both ALPN and IRPC_ALPN.
        let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));
        let server_ep = bind(&fixture.service_profile.network).await?;
        let remote = loopback_addr(&server_ep)?;
        let (tx_shut, rx_shut) = oneshot::channel();
        let server_task = tokio::spawn(serve(server_ep, service, async {
            let _ = rx_shut.await;
        }));

        let owner_ep = bind(&fixture.owner_network).await?;
        let other_ep = bind(&fixture.other_network).await?;
        let info = make_request("access-limit-info", "system.info", json!({}));

        assert!(
            call(&other_ep, &remote, &info).await.is_err(),
            "denied peer must fail closed at AccessLimit on ALPN"
        );
        let denied_irpc = HostedIrpcClient::iroh(other_ep.clone(), remote.clone());
        assert!(
            denied_irpc.call(&info).await.is_err(),
            "denied peer must fail closed at AccessLimit on IRPC_ALPN"
        );

        let ok_reply = call(&owner_ep, &remote, &info).await?;
        assert!(ok_reply.error.is_none());

        owner_ep.close().await;
        other_ep.close().await;
        let _ = tx_shut.send(());
        server_task.await??;
        Ok(())
    }

    #[tokio::test]
    async fn connection_pool_reuses_connection_and_evicts_after_idle_timeout() -> TestResult {
        let fixture = TestFixture::new()?;
        let defaults = default_pool_options();
        assert_eq!(defaults.max_connections, MAX_POOLED_CONNECTIONS);
        assert_eq!(
            defaults.idle_timeout,
            Duration::from_millis(POOL_IDLE_TIMEOUT_MS)
        );

        let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));
        let server_ep = bind(&fixture.service_profile.network).await?;
        let remote = loopback_addr(&server_ep)?;
        let (tx_shut, rx_shut) = oneshot::channel();
        let server_task = tokio::spawn(serve(server_ep, service, async {
            let _ = rx_shut.await;
        }));

        let client_ep = bind(&fixture.owner_network).await?;
        let mut short_opts = default_pool_options();
        short_opts.idle_timeout = Duration::from_millis(80);
        let client = HostedIrohClient::with_options(client_ep.clone(), short_opts)?;
        client.register_remote(&remote);

        let conn1 = client.get_or_connect(&remote).await?;
        let id1 = conn1.stable_id();
        drop(conn1);

        // Reuse across multiple RPCs before idle timeout expires.
        let r1 = client
            .call_remote(
                &remote,
                &make_request("pool-req-1", "system.info", json!({})),
            )
            .await?;
        assert!(r1.error.is_none());
        let r2 = client
            .call_remote(
                &remote,
                &make_request("pool-req-2", "system.info", json!({})),
            )
            .await?;
        assert!(r2.error.is_none());

        let conn2 = client.get_or_connect(&remote).await?;
        assert_eq!(
            conn2.stable_id(),
            id1,
            "ConnectionPool must reuse the live QUIC connection"
        );
        drop(conn2);

        // Wait past idle timeout and verify pool closes the idle connection and dials a fresh one.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let conn3 = client.get_or_connect(&remote).await?;
        assert_ne!(
            conn3.stable_id(),
            id1,
            "ConnectionPool must evict idle connections after idle_timeout"
        );
        drop(conn3);

        client.close_peer(remote.id).await?;
        client_ep.close().await;
        let _ = tx_shut.send(());
        server_task.await??;
        Ok(())
    }

    #[tokio::test]
    async fn endpoint_ticket_roundtrip_redacts_diagnostics_and_rejects_malformed() -> TestResult {
        let fixture = TestFixture::new()?;
        let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));
        let server_ep = bind(&fixture.service_profile.network).await?;
        let remote = loopback_addr(&server_ep)?;
        let (tx_shut, rx_shut) = oneshot::channel();
        let server_task = tokio::spawn(serve(server_ep, service, async {
            let _ = rx_shut.await;
        }));

        let ticket = HostedEndpointTicket::from_addr(remote)?;
        let raw_secret = ticket.to_ticket_string();
        let debug_out = format!("{ticket:?}");
        let display_out = format!("{ticket}");
        assert!(debug_out.contains("[REDACTED]"));
        assert!(display_out.contains("[REDACTED]"));
        assert!(!debug_out.contains(raw_secret.as_str()));
        assert!(!display_out.contains(raw_secret.as_str()));
        assert!(!debug_out.contains("127.0.0.1"));

        let parsed = HostedEndpointTicket::parse(&raw_secret)?;
        assert_eq!(parsed.endpoint_id(), ticket.endpoint_id());
        let json_encoded = serde_json::to_string(&ticket)?;
        let json_decoded: HostedEndpointTicket = serde_json::from_str(&json_encoded)?;
        assert_eq!(json_decoded, ticket);

        let client_ep = bind(&fixture.owner_network).await?;
        let client = HostedIrohClient::new(client_ep.clone())?;
        client.register_ticket(&parsed);
        let reply = client
            .call_remote(
                parsed.endpoint_addr(),
                &make_request("ticket-rpc-1", "system.info", json!({})),
            )
            .await?;
        assert!(reply.error.is_none());

        // Negative: malformed, empty, oversized, and non-HTTPS relay tickets rejected without echoing input.
        let secret_bad = "endpoint_secret_canary_value_do_not_leak";
        let err = HostedEndpointTicket::parse(secret_bad)
            .err()
            .ok_or("expected malformed ticket error")?;
        assert!(!err.contains(secret_bad));
        assert!(HostedEndpointTicket::parse("").is_err());
        assert!(HostedEndpointTicket::parse(&"a".repeat(MAX_TICKET_BYTES + 1)).is_err());

        let mut bad_addrs = BTreeSet::new();
        bad_addrs.insert(iroh::TransportAddr::Relay(
            "http://insecure.example/".parse()?,
        ));
        let bad_relay_addr = EndpointAddr::from_parts(ticket.endpoint_id(), bad_addrs);
        assert!(HostedEndpointTicket::from_addr(bad_relay_addr).is_err());

        client_ep.close().await;
        let _ = tx_shut.send(());
        server_task.await??;
        Ok(())
    }

    #[tokio::test]
    async fn mdns_is_fail_closed_off_by_default_and_admits_explicit_opt_in() -> TestResult {
        let fixture = TestFixture::new()?;
        let legacy_json = serde_json::json!({
            "key_file": fixture.owner_network.key_file,
            "bind_address": "127.0.0.1:0",
            "relay_urls": []
        });
        let deserialized: NetworkProfile = serde_json::from_value(legacy_json)?;
        assert!(
            !deserialized.allow_mdns,
            "allow_mdns must default to false (fail-closed)"
        );
        assert!(deserialized.allowed_peers.is_none());

        let mut invalid_peers = fixture.owner_network.clone();
        invalid_peers.allowed_peers = Some(vec!["not-a-valid-endpoint-id".into()]);
        assert!(invalid_peers.admit().is_err());

        let mut opt_in = fixture.owner_network.clone();
        opt_in.allow_mdns = true;
        opt_in.admit()?;
        let mdns_ep = bind(&opt_in).await?;
        mdns_ep.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn irpc_in_process_zero_network_call_and_bidi_stream() -> TestResult {
        let fixture = TestFixture::new()?;
        let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));

        // Negative: denied peer at in-process admission fails closed.
        assert!(
            HostedIrpcClient::in_process_with_admission(
                Arc::clone(&service),
                fixture.other.clone(),
                &|peer| peer == fixture.owner,
            )
            .is_err()
        );

        let owner_client =
            HostedIrpcClient::in_process(Arc::clone(&service), fixture.owner.clone())?;
        let other_client = HostedIrpcClient::in_process(service, fixture.other.clone())?;

        // Positive: single-shot RPC over zero-network in-process channel.
        let info_reply = owner_client
            .call(&make_request("irpc-local-1", "system.info", json!({})))
            .await?;
        assert!(info_reply.error.is_none());
        assert_eq!(
            info_reply
                .result
                .as_ref()
                .and_then(|v| v.get("role"))
                .and_then(serde_json::Value::as_str),
            Some("owner")
        );

        // Positive: bidirectional mpsc streaming exchange over in-process channel.
        let (tx, mut rx) = owner_client.open_stream().await?;
        tx.send(&make_request("irpc-stream-1", "system.info", json!({})))
            .await?;
        tx.send(&make_request(
            "irpc-stream-2",
            "operations.audit.list",
            json!({"after": 0, "limit": 10}),
        ))
        .await?;
        drop(tx);

        let first = rx.recv().await?.ok_or("missing first stream response")?;
        assert_eq!(first.request_id, "irpc-stream-1");
        assert!(first.error.is_none());
        let second = rx.recv().await?.ok_or("missing second stream response")?;
        assert_eq!(second.request_id, "irpc-stream-2");
        assert!(second.error.is_none());
        assert!(rx.recv().await?.is_none());

        // Negative: non-member peer is rejected by Service authorization.
        let denied_reply = other_client
            .call(&make_request("irpc-local-denied", "system.info", json!({})))
            .await?;
        assert!(denied_reply.error.is_some());

        // Negative: oversized and empty BoundedFrames and invalid Request fail closed.
        assert!(BoundedFrame::from_raw_bytes(Vec::new()).is_err());
        assert!(BoundedFrame::from_raw_bytes(vec![b'x'; MAX_FRAME_BYTES + 1]).is_err());
        let mut bad_req = make_request("irpc-bad", "system.info", json!({}));
        bad_req.schema = "wrong.schema".into();
        assert!(owner_client.call(&bad_req).await.is_err());

        Ok(())
    }

    #[tokio::test]
    async fn irpc_over_iroh_router_pooled_call_and_bidi_stream() -> TestResult {
        let mut fixture = TestFixture::new()?;
        fixture.service_profile.network.allowed_peers = Some(vec![fixture.owner.clone()]);
        let service = Arc::new(Mutex::new(Service::open(fixture.service_profile.clone())?));
        let server_ep = bind(&fixture.service_profile.network).await?;
        let remote = loopback_addr(&server_ep)?;
        let (tx_shut, rx_shut) = oneshot::channel();
        let server_task = tokio::spawn(serve(server_ep, service, async {
            let _ = rx_shut.await;
        }));

        let client_ep = bind(&fixture.owner_network).await?;
        let pooled = HostedIrohClient::with_remote(client_ep.clone(), remote.clone())?;
        let irpc_client = pooled.irpc_client(&remote);

        let reply = irpc_client
            .call(&make_request("irpc-quic-1", "system.info", json!({})))
            .await?;
        assert!(reply.error.is_none());
        assert_eq!(
            reply
                .result
                .as_ref()
                .and_then(|v| v.get("peer"))
                .and_then(serde_json::Value::as_str),
            Some(fixture.owner.as_str())
        );

        let (tx, mut rx) = irpc_client.open_stream().await?;
        tx.send(&make_request(
            "irpc-quic-stream-1",
            "system.info",
            json!({}),
        ))
        .await?;
        tx.send(&make_request(
            "irpc-quic-stream-2",
            "operations.audit.list",
            json!({"after": 0, "limit": 10}),
        ))
        .await?;
        drop(tx);

        let r1 = rx.recv().await?.ok_or("missing first QUIC stream reply")?;
        assert_eq!(r1.request_id, "irpc-quic-stream-1");
        assert!(r1.error.is_none());
        let r2 = rx.recv().await?.ok_or("missing second QUIC stream reply")?;
        assert_eq!(r2.request_id, "irpc-quic-stream-2");
        assert!(r2.error.is_none());
        assert!(rx.recv().await?.is_none());

        pooled.close_peer(remote.id).await?;
        client_ep.close().await;
        let _ = tx_shut.send(());
        server_task.await??;
        Ok(())
    }
}
