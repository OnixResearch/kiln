//! Real `iroh = "=1.5.0"` QUIC listener and dialer for the fleet API.
//!
//! Peer identity is bound strictly out-of-band from the cryptographically
//! verified QUIC handshake (`conn.remote_id()`) and negotiated ALPN
//! (`conn.alpn()`), never from client-supplied HTTP headers.

use std::io::Cursor;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use iroh::endpoint::presets;
use iroh::{Endpoint, EndpointAddr, RelayMode, SecretKey};
use kiln_fleet_core::iroh_peer::{FleetAlpn, IrohEndpointId};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

/// URL scheme prefix for direct Iroh QUIC endpoints.
pub const IROH_URL_SCHEME: &str = "iroh://";
/// Default maximum concurrent bidirectional QUIC streams served at once.
pub const IROH_MAX_CONCURRENT_STREAMS: usize = 64;
/// Default per-stream read/write timeout in milliseconds.
pub const IROH_STREAM_TIMEOUT_MS: u64 = 10_000;
/// Maximum HTTP/1.1 request bytes accepted on one Iroh QUIC stream.
pub const IROH_MAX_REQUEST_BYTES: usize =
    crate::http::MAX_HEADER_BYTES + crate::http::MAX_BODY_BYTES;
/// Maximum HTTP/1.1 response bytes accepted by [`IrohFleetClient`].
pub const IROH_MAX_RESPONSE_BYTES: usize = 4 * 1_024 * 1_024;
const IROH_SECRET_KEY_BYTES: usize = 32;
const MAX_SECRET_KEY_FILE_BYTES: usize = 128;

/// Configuration for binding an [`IrohFleetServer`].
#[derive(Clone, Debug)]
pub struct IrohServerConfig {
    pub secret_key: SecretKey,
    pub relay_mode: RelayMode,
    pub bind_addr: Option<SocketAddr>,
    pub max_concurrent_streams: usize,
    pub stream_timeout: Duration,
}

impl IrohServerConfig {
    /// Direct local loopback configuration with no external relay (ideal for
    /// deterministic tests and local meshes).
    #[must_use]
    pub const fn local_direct(secret_key: SecretKey) -> Self {
        Self {
            secret_key,
            relay_mode: RelayMode::Disabled,
            bind_addr: Some(SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))),
            max_concurrent_streams: IROH_MAX_CONCURRENT_STREAMS,
            stream_timeout: Duration::from_millis(IROH_STREAM_TIMEOUT_MS),
        }
    }

    /// Build a server configuration from [`crate::config::FleetConfig`], loading
    /// or generating the Ed25519 secret key from `iroh_secret_key_path`.
    ///
    /// # Errors
    /// Returns a diagnostic if loading or persisting the secret key fails.
    pub fn from_fleet_config(config: &crate::config::FleetConfig) -> Result<Self, String> {
        let secret_key = load_or_generate_secret_key(config.iroh_secret_key_path.as_deref())?;
        let bind_addr = match config.iroh_bind_addr.as_deref() {
            Some(raw) => Some(
                raw.parse::<SocketAddr>()
                    .map_err(|error| format!("invalid iroh_bind_addr `{raw}`: {error}"))?,
            ),
            None => None,
        };
        let relay_mode = if bind_addr.is_some() {
            RelayMode::Disabled
        } else {
            RelayMode::Default
        };
        Ok(Self {
            secret_key,
            relay_mode,
            bind_addr,
            max_concurrent_streams: IROH_MAX_CONCURRENT_STREAMS,
            stream_timeout: Duration::from_millis(IROH_STREAM_TIMEOUT_MS),
        })
    }
}

/// Parse a direct Iroh endpoint URL of the form
/// `iroh://<64-hex-endpoint-id>@<ip:port>` (with optional single trailing `/`).
///
/// Rejects control characters, whitespace, non-canonical hex endpoint IDs,
/// invalid socket addresses, and zero ports.
///
/// # Errors
/// Returns a concise validation diagnostic.
pub fn parse_iroh_endpoint_url(raw: &str) -> Result<(IrohEndpointId, SocketAddr), String> {
    if raw
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err("iroh URL must not contain control characters or whitespace".to_owned());
    }
    let rest = raw
        .strip_prefix(IROH_URL_SCHEME)
        .ok_or_else(|| "iroh URL must start with iroh://".to_owned())?;
    let trimmed = rest.strip_suffix('/').unwrap_or(rest);
    let (hex, addr_str) = trimmed
        .split_once('@')
        .ok_or_else(|| "iroh URL must be iroh://<64-hex-endpoint-id>@<ip:port>".to_owned())?;
    let endpoint_id = IrohEndpointId::parse_hex(hex)
        .map_err(|error| format!("invalid iroh endpoint id: {error}"))?;
    let socket_addr = addr_str
        .parse::<SocketAddr>()
        .map_err(|error| format!("invalid iroh socket address `{addr_str}`: {error}"))?;
    if socket_addr.port() == 0 {
        return Err("iroh socket port must be non-zero".to_owned());
    }
    Ok((endpoint_id, socket_addr))
}

/// Construct a direct [`EndpointAddr`] from a parsed [`IrohEndpointId`] and
/// socket address, verifying that the 32-byte ID is a valid Ed25519 public key.
///
/// # Errors
/// Returns a diagnostic if the bytes are not a valid Ed25519 `EndpointId`.
pub fn endpoint_addr_from_parts(
    endpoint_id: IrohEndpointId,
    socket_addr: SocketAddr,
) -> Result<EndpointAddr, String> {
    let remote_id = iroh::EndpointId::from_bytes(endpoint_id.as_bytes())
        .map_err(|error| format!("invalid iroh endpoint id: {error}"))?;
    Ok(EndpointAddr::from_parts(
        remote_id,
        [iroh::TransportAddr::Ip(socket_addr)],
    ))
}

/// Load a persisted Iroh Ed25519 secret key from `path`, or generate a fresh
/// key (and persist it when `path` is `Some`).
///
/// Accepts either raw 32-byte key material or a 64-character lowercase hex
/// encoding (with optional trailing newline/whitespace).
///
/// # Errors
/// Returns a diagnostic if CSPRNG generation, file I/O, or key decoding fails.
pub fn load_or_generate_secret_key(path: Option<&Path>) -> Result<SecretKey, String> {
    let Some(path) = path else {
        return generate_secret_key();
    };
    if path.exists() {
        let raw = std::fs::read(path)
            .map_err(|error| format!("cannot read iroh secret key {}: {error}", path.display()))?;
        if raw.len() > MAX_SECRET_KEY_FILE_BYTES {
            return Err(format!(
                "iroh secret key {} exceeds {} bytes",
                path.display(),
                MAX_SECRET_KEY_FILE_BYTES
            ));
        }
        return decode_secret_key_bytes(&raw)
            .map_err(|error| format!("invalid iroh secret key {}: {error}", path.display()));
    }
    let key = generate_secret_key()?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            format!(
                "cannot create parent directory for iroh secret key {}: {error}",
                path.display()
            )
        })?;
    }
    let encoded = format!("{}\n", IrohEndpointId::from_bytes(key.to_bytes()).to_hex());
    std::fs::write(path, encoded.as_bytes())
        .map_err(|error| format!("cannot persist iroh secret key {}: {error}", path.display()))?;
    Ok(key)
}

fn generate_secret_key() -> Result<SecretKey, String> {
    let mut bytes = [0_u8; IROH_SECRET_KEY_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("cannot generate iroh secret key: {error}"))?;
    Ok(SecretKey::from_bytes(&bytes))
}

fn decode_secret_key_bytes(raw: &[u8]) -> Result<SecretKey, String> {
    if raw.len() == IROH_SECRET_KEY_BYTES {
        let mut bytes = [0_u8; IROH_SECRET_KEY_BYTES];
        bytes.copy_from_slice(raw);
        return Ok(SecretKey::from_bytes(&bytes));
    }
    let text = std::str::from_utf8(raw)
        .map_err(|_| "expected 32 raw bytes or 64 lowercase hex characters".to_owned())?
        .trim();
    let parsed = IrohEndpointId::parse_hex(text).map_err(|error| error.to_string())?;
    Ok(SecretKey::from_bytes(parsed.as_bytes()))
}

/// Real Iroh QUIC listener for the Kiln fleet API.
///
/// Accepts QUIC connections on `/onix/kiln-rpc/1` and `/onix/kiln-raft/1`,
/// extracts the verified peer `EndpointId` from `conn.remote_id()`, parses
/// HTTP/1.1 requests over bidirectional QUIC streams, dispatches via
/// [`crate::api::Service::handle_with_transport`], and writes HTTP/1.1
/// responses back on the stream.
#[derive(Debug)]
pub struct IrohFleetServer {
    endpoint: Endpoint,
    shutdown_tx: watch::Sender<bool>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
}

impl IrohFleetServer {
    /// Bind an Iroh QUIC endpoint and start serving fleet API requests.
    ///
    /// # Errors
    /// Returns a diagnostic if binding the Iroh endpoint fails.
    pub async fn bind(
        service: Arc<crate::api::Service>,
        pool: Option<kiln_http_shell::blocking_pool::BlockingPool>,
        config: IrohServerConfig,
    ) -> Result<Self, String> {
        let mut builder = Endpoint::builder(presets::Minimal)
            .secret_key(config.secret_key)
            .relay_mode(config.relay_mode)
            .alpns(vec![
                FleetAlpn::KilnRpcV1.as_bytes().to_vec(),
                FleetAlpn::KilnRaftV1.as_bytes().to_vec(),
                FleetAlpn::OnixSecretsV1.as_bytes().to_vec(),
            ]);
        if let Some(addr) = config.bind_addr {
            builder = builder
                .clear_ip_transports()
                .bind_addr(addr)
                .map_err(|error| format!("cannot configure iroh bind address {addr}: {error}"))?;
        }
        let endpoint = builder
            .bind()
            .await
            .map_err(|error| format!("cannot bind iroh endpoint: {error}"))?;

        let endpoint_id = IrohEndpointId::from_bytes(*endpoint.id().as_bytes());
        crate::log::info(
            "api.listening_iroh",
            serde_json::json!({ "endpoint_id": endpoint_id.to_hex() }),
        );

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let concurrency = Arc::new(Semaphore::new(config.max_concurrent_streams.max(1)));
        let accept_endpoint = endpoint.clone();
        let accept_task = tokio::spawn(run_accept_loop(
            accept_endpoint,
            service,
            pool,
            concurrency,
            config.stream_timeout,
            shutdown_rx,
        ));

        Ok(Self {
            endpoint,
            shutdown_tx,
            accept_task: Some(accept_task),
        })
    }

    /// Cryptographic 32-byte `EndpointId` of this Iroh listener.
    #[must_use]
    pub fn endpoint_id(&self) -> IrohEndpointId {
        IrohEndpointId::from_bytes(*self.endpoint.id().as_bytes())
    }

    /// Current routable [`EndpointAddr`] (including local direct addresses).
    #[must_use]
    pub fn endpoint_addr(&self) -> EndpointAddr {
        self.endpoint.addr()
    }

    /// Borrow the underlying [`Endpoint`].
    #[must_use]
    pub const fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// Stop accepting new QUIC connections and gracefully close the endpoint.
    pub async fn shutdown(mut self) {
        if self.shutdown_tx.send(true).is_err() {
            // Accept loop already exited.
        }
        self.endpoint.close().await;
        if let Some(task) = self.accept_task.take()
            && task.await.is_err()
        {
            crate::log::warn("api.iroh_accept_task_failed", serde_json::json!({}));
        }
    }
}

impl Drop for IrohFleetServer {
    fn drop(&mut self) {
        if self.shutdown_tx.send(true).is_err() {
            // Accept loop already exited.
        }
        if let Some(task) = self.accept_task.take() {
            task.abort();
        }
    }
}

async fn run_accept_loop(
    endpoint: Endpoint,
    service: Arc<crate::api::Service>,
    pool: Option<kiln_http_shell::blocking_pool::BlockingPool>,
    concurrency: Arc<Semaphore>,
    stream_timeout: Duration,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut connections = JoinSet::new();
    loop {
        if *shutdown.borrow_and_update() {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow_and_update() {
                    break;
                }
            }
            _ = connections.join_next(), if !connections.is_empty() => {}
            incoming = endpoint.accept() => {
                let Some(incoming) = incoming else {
                    break;
                };
                let service = Arc::clone(&service);
                let pool = pool.clone();
                let concurrency = Arc::clone(&concurrency);
                let conn_shutdown = shutdown.clone();
                connections.spawn(async move {
                    let Ok(connection) = timeout(stream_timeout, incoming).await else {
                        return;
                    };
                    let Ok(connection) = connection else {
                        return;
                    };
                    serve_quic_connection(
                        connection,
                        service,
                        pool,
                        concurrency,
                        stream_timeout,
                        conn_shutdown,
                    )
                    .await;
                });
            }
        }
    }
    connections.abort_all();
    while connections.join_next().await.is_some() {}
}

async fn serve_quic_connection(
    connection: iroh::endpoint::Connection,
    service: Arc<crate::api::Service>,
    pool: Option<kiln_http_shell::blocking_pool::BlockingPool>,
    concurrency: Arc<Semaphore>,
    stream_timeout: Duration,
    mut shutdown: watch::Receiver<bool>,
) {
    // Bind peer identity strictly from the verified QUIC handshake, never from HTTP headers.
    let remote_id = IrohEndpointId::from_bytes(*connection.remote_id().as_bytes());
    let alpn = FleetAlpn::from_bytes(connection.alpn());
    let transport = crate::identity::TransportPeerContext::iroh(
        IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        remote_id,
        alpn,
    );

    let mut streams = JoinSet::new();
    let closed = connection.closed();
    tokio::pin!(closed);
    loop {
        if *shutdown.borrow_and_update() {
            break;
        }
        tokio::select! {
            biased;
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow_and_update() {
                    break;
                }
            }
            _ = &mut closed => break,
            _ = streams.join_next(), if !streams.is_empty() => {}
            accepted = connection.accept_bi() => {
                let Ok((send, recv)) = accepted else {
                    break;
                };
                let Ok(permit) = concurrency.clone().try_acquire_owned() else {
                    let mut send = send;
                    let mut recv = recv;
                    let busy = crate::http::Response::error(
                        503,
                        "fleet_busy",
                        "too many concurrent iroh streams",
                    );
                    let mut encoded = Vec::new();
                    if crate::http::write_response(&mut encoded, &busy).is_ok() {
                        let _ = send.write_all(&encoded).await;
                        let _ = send.finish();
                    }
                    let _ = recv.stop(0_u32.into());
                    continue;
                };
                let service = Arc::clone(&service);
                let pool = pool.clone();
                streams.spawn(async move {
                    serve_quic_stream(send, recv, service, pool, transport, stream_timeout).await;
                    drop(permit);
                });
            }
        }
    }
    streams.abort_all();
    while streams.join_next().await.is_some() {}
}

async fn serve_quic_stream(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    service: Arc<crate::api::Service>,
    pool: Option<kiln_http_shell::blocking_pool::BlockingPool>,
    transport: crate::identity::TransportPeerContext,
    stream_timeout: Duration,
) {
    let raw_request = match timeout(stream_timeout, recv.read_to_end(IROH_MAX_REQUEST_BYTES)).await
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) | Err(_) => {
            let _ = send.reset(0_u32.into());
            let _ = recv.stop(0_u32.into());
            return;
        }
    };

    let encoded = if transport.verified_alpn == Some(FleetAlpn::OnixSecretsV1)
        && is_json_payload(&raw_request)
    {
        let response = dispatch_iroh_secrets_json(service, pool, transport, raw_request).await;
        let mut body = response.body;
        if let Some(obj) = body.as_object_mut() {
            obj.insert("status".to_owned(), serde_json::json!(response.status));
        }
        match serde_json::to_vec(&body) {
            Ok(bytes) => bytes,
            Err(_) => {
                let _ = send.reset(0_u32.into());
                return;
            }
        }
    } else {
        let response = match crate::http::read_request(&mut Cursor::new(&raw_request)) {
            Ok(request) => {
                if transport.verified_alpn == Some(FleetAlpn::OnixSecretsV1)
                    && !(request.method == "POST"
                        && request.path.trim_end_matches('/') == "/v1/secrets/fetch")
                {
                    crate::http::Response::error(
                        403,
                        "secret_alpn_scope",
                        "ALPN /onix/secrets/1 only permits POST /v1/secrets/fetch",
                    )
                } else {
                    dispatch_iroh_request(service, pool, transport, request).await
                }
            }
            Err(error) => crate::http::Response::error(
                400,
                "bad_request",
                format!("invalid HTTP request: {error:?}"),
            ),
        };

        let mut http_encoded = Vec::new();
        if crate::http::write_response(&mut http_encoded, &response).is_err() {
            let _ = send.reset(0_u32.into());
            return;
        }
        http_encoded
    };

    let write_outcome = timeout(stream_timeout, async {
        send.write_all(&encoded)
            .await
            .map_err(|error| error.to_string())?;
        send.finish().map_err(|error| error.to_string())?;
        let _acknowledged = send.stopped().await;
        Ok::<(), String>(())
    })
    .await;

    if !matches!(write_outcome, Ok(Ok(()))) {
        let _ = send.reset(0_u32.into());
    }
}

fn is_json_payload(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace())
        .is_some_and(|first| first == b'{')
}

async fn dispatch_iroh_secrets_json(
    service: Arc<crate::api::Service>,
    pool: Option<kiln_http_shell::blocking_pool::BlockingPool>,
    transport: crate::identity::TransportPeerContext,
    raw_request: Vec<u8>,
) -> crate::http::Response {
    let handle = move || {
        let Some(remote_id) = transport.verified_iroh_peer else {
            return crate::http::Response::error(
                403,
                "secret_peer_unauthorized",
                "missing verified iroh endpoint id",
            );
        };
        let peer = match service
            .identity
            .identify_verified_iroh_peer(remote_id, Some(FleetAlpn::OnixSecretsV1))
        {
            Ok(peer) => peer,
            Err(reason) => {
                return crate::http::Response::error(403, "secret_peer_unauthorized", reason);
            }
        };
        let now_ms = (service.clock)();
        service.secrets_fetch_for_verified_machine(&peer.machine, &raw_request, now_ms)
    };
    if let Some(pool) = pool {
        match pool.read(handle).await {
            Ok(response) => response,
            Err(pool_error) => {
                crate::http::Response::error(503, "fleet_busy", pool_error.to_string())
            }
        }
    } else {
        match tokio::task::spawn_blocking(handle).await {
            Ok(response) => response,
            Err(error) => crate::http::Response::error(
                500,
                "internal_error",
                format!("iroh secrets task failed: {error}"),
            ),
        }
    }
}

async fn dispatch_iroh_request(
    service: Arc<crate::api::Service>,
    pool: Option<kiln_http_shell::blocking_pool::BlockingPool>,
    transport: crate::identity::TransportPeerContext,
    request: crate::http::Request,
) -> crate::http::Response {
    let is_read = super::query::is_read_method(&request.method);
    if let Some(pool) = pool {
        let use_read_pool = is_read
            || service
                .cluster()
                .is_some_and(|cluster| !cluster.is_leader());
        let outcome = if use_read_pool {
            pool.read(move || service.handle_with_transport(transport, &request))
                .await
        } else {
            pool.write(move || service.handle_with_transport(transport, &request))
                .await
        };
        match outcome {
            Ok(response) => response,
            Err(pool_error) => {
                crate::http::Response::error(503, "fleet_busy", pool_error.to_string())
            }
        }
    } else {
        match tokio::task::spawn_blocking(move || {
            service.handle_with_transport(transport, &request)
        })
        .await
        {
            Ok(response) => response,
            Err(error) => crate::http::Response::error(
                500,
                "internal_error",
                format!("iroh request task failed: {error}"),
            ),
        }
    }
}

/// Parsed HTTP/1.1 response received over an Iroh QUIC stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IrohHttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl IrohHttpResponse {
    /// Decode the response body as JSON.
    ///
    /// # Errors
    /// Returns a diagnostic if the body is not valid JSON.
    pub fn json(&self) -> Result<serde_json::Value, String> {
        if self.body.is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_slice(&self.body)
            .map_err(|error| format!("iroh response body is not JSON: {error}"))
    }

    /// Decode the response body as UTF-8 text.
    ///
    /// # Errors
    /// Returns a diagnostic if the body is not valid UTF-8.
    pub fn text(&self) -> Result<String, String> {
        String::from_utf8(self.body.clone())
            .map_err(|error| format!("iroh response body is not UTF-8: {error}"))
    }
}

/// Bounded timeouts and response size limit for a raw HTTP/1.1 exchange over an
/// Iroh QUIC bidirectional stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IrohRawHttpBounds {
    pub connect_timeout: Duration,
    pub write_timeout: Duration,
    pub read_timeout: Duration,
    pub max_response_bytes: usize,
}

/// Staged failure of a raw HTTP/1.1 exchange over an Iroh QUIC stream,
/// preserving the boundary between safe pre-send failures and post-send
/// failures where the remote peer may already have committed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IrohRawHttpError {
    PreSend(String),
    PostSendTimeout(String),
    PostSendIo(String),
}

/// Real Iroh QUIC client that dials a target [`EndpointAddr`] with ALPN
/// `/onix/kiln-rpc/1` and exchanges HTTP/1.1 requests over a bidirectional
/// QUIC stream.
#[derive(Clone, Debug)]
pub struct IrohFleetClient {
    endpoint: Endpoint,
    timeout: Duration,
}

impl IrohFleetClient {
    /// Bind a local direct-only client [`Endpoint`] (no external relay).
    ///
    /// # Errors
    /// Returns a diagnostic if binding the local Iroh endpoint fails.
    pub async fn bind_local(secret_key: SecretKey) -> Result<Self, String> {
        Self::bind_on(
            secret_key,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)),
        )
        .await
    }

    /// Bind an ephemeral direct-only IPv4 client [`Endpoint`] (`0.0.0.0:0`, no external relay)
    /// capable of dialing both loopback and Tailscale/LAN IPv4 peers directly over QUIC.
    ///
    /// # Errors
    /// Returns a diagnostic if binding the client Iroh endpoint fails.
    pub async fn bind_direct(secret_key: SecretKey) -> Result<Self, String> {
        Self::bind_on(
            secret_key,
            SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
        )
        .await
    }

    /// Bind an ephemeral direct-only client [`Endpoint`] matching the IP family
    /// of `target` (`0.0.0.0:0` for IPv4, `[::]:0` for IPv6).
    ///
    /// # Errors
    /// Returns a diagnostic if binding the client Iroh endpoint fails.
    pub async fn bind_direct_for(
        secret_key: SecretKey,
        target: SocketAddr,
    ) -> Result<Self, String> {
        let bind_addr = match target {
            SocketAddr::V4(_) => SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)),
            SocketAddr::V6(_) => SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::UNSPECIFIED, 0, 0, 0)),
        };
        Self::bind_on(secret_key, bind_addr).await
    }

    async fn bind_on(secret_key: SecretKey, bind_addr: SocketAddr) -> Result<Self, String> {
        let endpoint = Endpoint::builder(presets::Minimal)
            .secret_key(secret_key)
            .relay_mode(RelayMode::Disabled)
            .clear_ip_transports()
            .bind_addr(bind_addr)
            .map_err(|error| format!("cannot configure iroh client bind address: {error}"))?
            .bind()
            .await
            .map_err(|error| format!("cannot bind iroh client endpoint: {error}"))?;
        Ok(Self {
            endpoint,
            timeout: Duration::from_millis(IROH_STREAM_TIMEOUT_MS),
        })
    }

    /// Wrap an existing [`Endpoint`] as a fleet client.
    #[must_use]
    pub const fn from_endpoint(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            timeout: Duration::from_millis(IROH_STREAM_TIMEOUT_MS),
        }
    }

    /// Cryptographic 32-byte `EndpointId` of this client.
    #[must_use]
    pub fn endpoint_id(&self) -> IrohEndpointId {
        IrohEndpointId::from_bytes(*self.endpoint.id().as_bytes())
    }

    /// Dial `target` with ALPN `/onix/kiln-rpc/1`, verify the peer's Ed25519
    /// `EndpointId`, write an exact pre-formatted HTTP/1.1 `head` + `body` over
    /// one bidirectional QUIC stream, and return the bounded raw response bytes.
    ///
    /// # Errors
    /// Returns [`IrohRawHttpError::PreSend`] if the connection or stream open
    /// failed before any request bytes were written, or
    /// [`IrohRawHttpError::PostSendTimeout`]/[`IrohRawHttpError::PostSendIo`]
    /// if the write or response read failed after bytes started hitting the wire.
    pub async fn exchange_raw_http(
        &self,
        target: EndpointAddr,
        head: &[u8],
        body: &[u8],
        bounds: IrohRawHttpBounds,
    ) -> Result<Vec<u8>, IrohRawHttpError> {
        let expected_id = target.id;
        let (conn, mut send, mut recv) = timeout(bounds.connect_timeout, async {
            let conn = self
                .endpoint
                .connect(target, FleetAlpn::KilnRpcV1.as_bytes())
                .await
                .map_err(|error| format!("iroh connect failed: {error}"))?;
            if conn.remote_id() != expected_id {
                conn.close(1_u32.into(), b"endpoint id mismatch");
                return Err("iroh remote endpoint id mismatch".to_owned());
            }
            let (send, recv) = conn
                .open_bi()
                .await
                .map_err(|error| format!("iroh open_bi failed: {error}"))?;
            Ok::<_, String>((conn, send, recv))
        })
        .await
        .map_err(|_| IrohRawHttpError::PreSend("iroh connect timed out".to_owned()))?
        .map_err(IrohRawHttpError::PreSend)?;

        match timeout(bounds.write_timeout, async {
            send.write_all(head)
                .await
                .map_err(|error| format!("iroh write request head failed: {error}"))?;
            if !body.is_empty() {
                send.write_all(body)
                    .await
                    .map_err(|error| format!("iroh write request body failed: {error}"))?;
            }
            send.finish()
                .map_err(|error| format!("iroh finish request failed: {error}"))?;
            Ok::<(), String>(())
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                conn.close(0_u32.into(), b"write error");
                return Err(IrohRawHttpError::PostSendIo(error));
            }
            Err(_) => {
                conn.close(0_u32.into(), b"write timeout");
                return Err(IrohRawHttpError::PostSendTimeout(
                    "iroh write request timed out".to_owned(),
                ));
            }
        }

        let raw = match timeout(
            bounds.read_timeout,
            recv.read_to_end(bounds.max_response_bytes),
        )
        .await
        {
            Ok(Ok(bytes)) => bytes,
            Ok(Err(error)) => {
                conn.close(0_u32.into(), b"read error");
                return Err(IrohRawHttpError::PostSendIo(format!(
                    "iroh read response failed: {error}"
                )));
            }
            Err(_) => {
                conn.close(0_u32.into(), b"read timeout");
                return Err(IrohRawHttpError::PostSendTimeout(
                    "iroh read response timed out".to_owned(),
                ));
            }
        };
        conn.close(0_u32.into(), b"done");
        Ok(raw)
    }

    /// Dial `target` with ALPN `/onix/kiln-rpc/1`, send an HTTP/1.1 request over
    /// a bidirectional QUIC stream, and parse the HTTP/1.1 response.
    ///
    /// # Errors
    /// Returns a diagnostic if connecting, streaming, or parsing fails.
    pub async fn request(
        &self,
        target: EndpointAddr,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Result<IrohHttpResponse, String> {
        let raw_request = encode_http_request(method, path, headers, body)?;
        let raw_response = timeout(self.timeout, async {
            let conn = self
                .endpoint
                .connect(target, FleetAlpn::KilnRpcV1.as_bytes())
                .await
                .map_err(|error| format!("iroh connect failed: {error}"))?;
            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .map_err(|error| format!("iroh open_bi failed: {error}"))?;
            send.write_all(&raw_request)
                .await
                .map_err(|error| format!("iroh write request failed: {error}"))?;
            send.finish()
                .map_err(|error| format!("iroh finish request failed: {error}"))?;
            let bytes = recv
                .read_to_end(IROH_MAX_RESPONSE_BYTES)
                .await
                .map_err(|error| format!("iroh read response failed: {error}"))?;
            conn.close(0_u32.into(), b"done");
            Ok::<Vec<u8>, String>(bytes)
        })
        .await
        .map_err(|_| "iroh request timed out".to_owned())??;

        parse_http_response(&raw_response)
    }

    /// Dial `target` with ALPN `/onix/secrets/1`, verify the server's Ed25519
    /// `EndpointId`, send a direct JSON secret fetch request for `(id, unit)`,
    /// and return the parsed JSON response.
    ///
    /// # Errors
    /// Returns a diagnostic if connecting, streaming, or JSON decoding fails.
    pub async fn fetch_secret(
        &self,
        target: EndpointAddr,
        id: &kiln_secrets_core::SecretId,
        unit: &str,
    ) -> Result<serde_json::Value, String> {
        let payload = serde_json::to_vec(&serde_json::json!({
            "id": id,
            "unit": unit,
        }))
        .map_err(|err| format!("cannot encode secret fetch request: {err}"))?;
        self.fetch_secret_raw(target, &payload).await
    }

    /// Dial `target` with ALPN `/onix/secrets/1`, verify the server's Ed25519
    /// `EndpointId`, write raw JSON request bytes, and return the parsed JSON response.
    ///
    /// # Errors
    /// Returns a diagnostic if connecting, streaming, or JSON decoding fails.
    pub async fn fetch_secret_raw(
        &self,
        target: EndpointAddr,
        payload: &[u8],
    ) -> Result<serde_json::Value, String> {
        let expected_id = target.id;
        let raw_response = timeout(self.timeout, async {
            let conn = self
                .endpoint
                .connect(target, FleetAlpn::OnixSecretsV1.as_bytes())
                .await
                .map_err(|error| format!("iroh secrets connect failed: {error}"))?;
            if conn.remote_id() != expected_id {
                conn.close(1_u32.into(), b"endpoint id mismatch");
                return Err("iroh remote endpoint id mismatch".to_owned());
            }
            let (mut send, mut recv) = conn
                .open_bi()
                .await
                .map_err(|error| format!("iroh secrets open_bi failed: {error}"))?;
            send.write_all(payload)
                .await
                .map_err(|error| format!("iroh secrets write failed: {error}"))?;
            send.finish()
                .map_err(|error| format!("iroh secrets finish failed: {error}"))?;
            let bytes = recv
                .read_to_end(IROH_MAX_RESPONSE_BYTES)
                .await
                .map_err(|error| format!("iroh secrets read failed: {error}"))?;
            conn.close(0_u32.into(), b"done");
            Ok::<Vec<u8>, String>(bytes)
        })
        .await
        .map_err(|_| "iroh secrets request timed out".to_owned())??;

        serde_json::from_slice(&raw_response)
            .map_err(|error| format!("iroh secrets response is not JSON: {error}"))
    }

    /// Close the underlying Iroh endpoint cleanly.
    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

fn encode_http_request(
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &[u8],
) -> Result<Vec<u8>, String> {
    if method.is_empty()
        || path.is_empty()
        || method
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
        || path
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
    {
        return Err("invalid HTTP method or path".to_owned());
    }
    let mut out = format!("{method} {path} HTTP/1.1\r\nHost: kiln-iroh\r\nConnection: close\r\n");
    let mut has_content_length = false;
    for &(name, value) in headers {
        if name
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b':')
            || value.bytes().any(|byte| byte.is_ascii_control())
        {
            return Err(format!("invalid HTTP header {name:?}"));
        }
        if name.eq_ignore_ascii_case("content-length") {
            has_content_length = true;
        }
        out.push_str(name);
        out.push_str(": ");
        out.push_str(value);
        out.push_str("\r\n");
    }
    if !body.is_empty() && !has_content_length {
        out.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    out.push_str("\r\n");
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(body);
    Ok(bytes)
}

fn parse_http_response(raw: &[u8]) -> Result<IrohHttpResponse, String> {
    let header_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| "malformed HTTP response: missing header terminator".to_owned())?;
    let head_bytes = raw
        .get(..header_end)
        .ok_or_else(|| "malformed HTTP response header slice".to_owned())?;
    let body_start = header_end.saturating_add(4);
    let body = raw
        .get(body_start..)
        .ok_or_else(|| "malformed HTTP response body slice".to_owned())?
        .to_vec();
    let head = std::str::from_utf8(head_bytes)
        .map_err(|_| "malformed HTTP response: headers are not UTF-8".to_owned())?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| "malformed HTTP response: missing status line".to_owned())?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or_else(|| "malformed HTTP response: missing status code".to_owned())?
        .parse::<u16>()
        .map_err(|_| "malformed HTTP response: invalid status code".to_owned())?;

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| format!("malformed HTTP response header: {line:?}"))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
    }
    Ok(IrohHttpResponse {
        status,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};
    use std::sync::Arc;

    use iroh::SecretKey;
    use kiln_fleet_core::iroh_peer::{HEADER_IROH_ENDPOINT_ID, IrohEndpointId, TransportPolicy};

    use super::{IrohFleetClient, IrohFleetServer, IrohServerConfig, load_or_generate_secret_key};

    fn test_secret_key(seed: u8) -> SecretKey {
        SecretKey::from_bytes(&[seed; 32])
    }

    fn build_test_service(
        dir: &tempfile::TempDir,
        policy: TransportPolicy,
        allowlisted_endpoint: &IrohEndpointId,
    ) -> Result<Arc<crate::api::Service>, String> {
        let enrollment_path = dir.path().join("enrollment.json");
        std::fs::write(
            &enrollment_path,
            serde_json::json!({
                "repositories": [],
                "actors": []
            })
            .to_string(),
        )
        .map_err(|error| error.to_string())?;
        let doc = serde_json::json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:0"],
            "peers": {},
            "operators": ["britton-desktop", "aspen3"],
            "tailscale": dir.path().join("tailscale"),
            "implementer": {
                "database": dir.path().join("implementer.sqlite"),
                "enrollment": enrollment_path,
            },
            "inventory": dir.path().join("inventory.json"),
            "swarm": null,
            "capture": null,
            "policy": {},
            "dispatch": { "enabled": false, "kinds": [] },
            "authority_operator": "britton-desktop",
            "wal_mode": true,
            "transport_policy": policy,
            "iroh_peers": { allowlisted_endpoint.to_hex(): "aspen3" },
            "iroh_listen": true,
        });
        let config = crate::config::FleetConfig::from_json(
            &serde_json::to_vec(&doc).map_err(|error| error.to_string())?,
        )?;
        Ok(Arc::new(crate::api::Service::new(config)?))
    }

    #[tokio::test]
    async fn iroh_quic_allowlisted_client_fetches_health_metrics_and_whoami() -> Result<(), String>
    {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let server_key = test_secret_key(0x11);
        let client_key = test_secret_key(0x22);
        let client = IrohFleetClient::bind_local(client_key).await?;
        let client_id = client.endpoint_id();

        let service = build_test_service(&dir, TransportPolicy::DualStack, &client_id)?;
        let server =
            IrohFleetServer::bind(service, None, IrohServerConfig::local_direct(server_key))
                .await?;
        let addr = server.endpoint_addr();

        // GET /v1/health over real QUIC -> 200
        let health = client
            .request(addr.clone(), "GET", "/v1/health", &[], &[])
            .await?;
        assert_eq!(health.status, 200, "health body: {:?}", health.text());
        let health_json = health.json()?;
        assert_eq!(
            health_json
                .get("machine")
                .and_then(serde_json::Value::as_str),
            Some("britton-desktop")
        );

        // GET /metrics over real QUIC -> 200
        let metrics = client
            .request(addr.clone(), "GET", "/metrics", &[], &[])
            .await?;
        assert_eq!(metrics.status, 200);
        let metrics_text = metrics.text()?;
        assert!(
            metrics_text.contains("kiln_fleet_"),
            "expected prometheus metrics, got: {metrics_text}"
        );

        // GET /v1/whoami over real QUIC -> 200 with verified machine identity (no headers needed)
        let whoami = client
            .request(addr.clone(), "GET", "/v1/whoami", &[], &[])
            .await?;
        assert_eq!(whoami.status, 200, "whoami body: {:?}", whoami.text());
        let whoami_json = whoami.json()?;
        assert_eq!(
            whoami_json
                .get("machine")
                .and_then(serde_json::Value::as_str),
            Some("aspen3")
        );

        // Spoofed x-iroh-endpoint-id header mismatching verified QUIC handshake -> 403
        let spoofed_id = IrohEndpointId::from_bytes([0x99; 32]).to_hex();
        let spoofed = client
            .request(
                addr,
                "GET",
                "/v1/whoami",
                &[(HEADER_IROH_ENDPOINT_ID, &spoofed_id)],
                &[],
            )
            .await?;
        assert_eq!(spoofed.status, 403, "spoofed body: {:?}", spoofed.text());

        client.close().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn iroh_quic_unlisted_client_rejected_fail_closed() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let server_key = test_secret_key(0x31);
        let allowed_key = test_secret_key(0x32);
        let unlisted_key = test_secret_key(0x33);
        let allowed_id = IrohEndpointId::from_bytes(*allowed_key.public().as_bytes());

        let service = build_test_service(&dir, TransportPolicy::DualStack, &allowed_id)?;
        let server =
            IrohFleetServer::bind(service, None, IrohServerConfig::local_direct(server_key))
                .await?;
        let client = IrohFleetClient::bind_local(unlisted_key).await?;
        let addr = server.endpoint_addr();

        let health = client
            .request(addr.clone(), "GET", "/v1/health", &[], &[])
            .await?;
        assert_eq!(health.status, 403, "expected 403, got {:?}", health.text());

        let metrics = client.request(addr, "GET", "/metrics", &[], &[]).await?;
        assert_eq!(
            metrics.status,
            403,
            "expected 403, got {:?}",
            metrics.text()
        );

        client.close().await;
        server.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn iroh_only_policy_accepts_real_quic_and_rejects_tcp_tailscale_with_admin_bearer()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let server_key = test_secret_key(0x41);
        let allowed_client_key = test_secret_key(0x42);
        let client = IrohFleetClient::bind_local(allowed_client_key).await?;
        let client_id = client.endpoint_id();

        let service = build_test_service(&dir, TransportPolicy::IrohOnly, &client_id)?;
        let server = IrohFleetServer::bind(
            Arc::clone(&service),
            None,
            IrohServerConfig::local_direct(server_key),
        )
        .await?;

        // Issue a real Admin bearer token from local loopback.
        let loopback = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let issue_body = serde_json::json!({
            "label": "iroh-quic-test-admin",
            "owner": "brittonr",
            "role": "admin",
            "allowed_repos": ["*"],
            "ttl_secs": 3600,
        })
        .to_string()
        .into_bytes();
        let issue_req =
            crate::http::Request::new("POST".to_owned(), "/v1/tokens".to_owned(), None, issue_body);
        let issue_resp = service.handle(loopback, &issue_req);
        assert_eq!(issue_resp.status, 201, "{}", issue_resp.body);
        let bearer = issue_resp
            .body
            .get("token")
            .and_then(serde_json::Value::as_str)
            .ok_or("missing issued plaintext token")?;

        // 1) Real allowlisted Iroh QUIC peer succeeds (200) in IrohOnly mode.
        let quic_resp = client
            .request(server.endpoint_addr(), "GET", "/v1/whoami", &[], &[])
            .await?;
        assert_eq!(quic_resp.status, 200, "quic body: {:?}", quic_resp.text());
        assert_eq!(
            quic_resp
                .json()?
                .get("machine")
                .and_then(serde_json::Value::as_str),
            Some("aspen3")
        );

        // 2) Plain TCP Tailscale peer with valid Admin bearer token is rejected (403) in IrohOnly mode.
        let tailscale_ip = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 10));
        let mut tcp_req =
            crate::http::Request::new("GET".to_owned(), "/v1/whoami".to_owned(), None, Vec::new());
        tcp_req.authorization = Some(format!("Bearer {bearer}"));
        let tcp_resp = service.handle(tailscale_ip, &tcp_req);
        assert_eq!(tcp_resp.status, 403, "{}", tcp_resp.body);

        client.close().await;
        server.shutdown().await;
        Ok(())
    }

    #[test]
    fn iroh_secret_key_persistence_roundtrips() -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let key_path = dir.path().join("keys").join("iroh.key");

        let generated = load_or_generate_secret_key(Some(&key_path))?;
        let reloaded = load_or_generate_secret_key(Some(&key_path))?;
        assert_eq!(generated.public(), reloaded.public());

        // Raw 32-byte key file is also accepted.
        let raw_path = dir.path().join("raw.key");
        let expected = test_secret_key(0x55);
        std::fs::write(&raw_path, expected.to_bytes()).map_err(|error| error.to_string())?;
        let from_raw = load_or_generate_secret_key(Some(&raw_path))?;
        assert_eq!(from_raw.public(), expected.public());
        Ok(())
    }

    #[test]
    fn rfc1918_lan_ipv4_iroh_urls_and_client_parse_cleanly() -> Result<(), String> {
        let key = test_secret_key(0x77);
        let endpoint_id = IrohEndpointId::from_bytes(*key.public().as_bytes());
        let lan_url = format!("iroh://{}@192.168.1.252:9421", endpoint_id.to_hex());

        let (parsed_id, parsed_addr) = super::parse_iroh_endpoint_url(&lan_url)?;
        assert_eq!(parsed_id, endpoint_id);
        assert_eq!(
            parsed_addr,
            std::net::SocketAddr::V4(std::net::SocketAddrV4::new(
                Ipv4Addr::new(192, 168, 1, 252),
                9421
            ))
        );

        let endpoint_addr = super::endpoint_addr_from_parts(parsed_id, parsed_addr)?;
        assert!(endpoint_addr.ip_addrs().any(|addr| *addr == parsed_addr));

        // ApiClient accepts RFC1918 LAN IPv4 iroh:// URLs cleanly with zero Tailscale assumptions.
        let _client = crate::client::ApiClient::new(&lan_url)?;
        Ok(())
    }
}
