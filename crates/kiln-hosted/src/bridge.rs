use crate::{EXCHANGE_TIMEOUT_MS, MAX_CONNECTIONS, MAX_FRAME_BYTES, Request, Response};
use base64::Engine;
use iroh::{Endpoint, EndpointAddr};
use kiln_http_shell::async_server::{
    AsyncHttpLimits, AsyncServerHandle, serve_async as shell_serve_async,
};
use kiln_http_shell::blocking_pool::{BlockingPool, BlockingPoolConfig, PoolError};
use kiln_http_shell::{HttpRequest, HttpResponse};
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebhookBinding {
    pub project: String,
    pub connection: String,
    pub generation: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub schema: String,
    pub network: crate::transport::NetworkProfile,
    pub remote: EndpointAddr,
    pub organization: String,
    pub listen_address: SocketAddr,
    #[serde(default)]
    pub webhook: Option<WebhookBinding>,
}
impl Profile {
    pub fn load(path: &std::path::Path) -> Result<Self, String> {
        let bytes = crate::transport::private_bytes(path, MAX_FRAME_BYTES)?;
        let profile: Self =
            serde_json::from_slice(&bytes).map_err(|_| "client profile malformed")?;
        if profile.schema != crate::SCHEMA
            || !crate::identifier(&profile.organization)
            || !profile.listen_address.ip().is_loopback()
        {
            return Err("client profile or loopback binding rejected".into());
        }
        if profile.webhook.as_ref().is_some_and(|w| {
            !crate::identifier(&w.project) || !crate::identifier(&w.connection) || w.generation <= 0
        }) {
            return Err("webhook binding rejected".into());
        }
        profile.network.admit()?;
        Ok(profile)
    }
}
const MAX_HEADERS: usize = 16_384;
const SECURITY: &str = "Cache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nContent-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\n";

async fn response(
    stream: &mut TcpStream,
    status: u16,
    kind: &str,
    body: &[u8],
) -> Result<(), String> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n{SECURITY}\r\n",
        body.len()
    );
    stream
        .write_all(headers.as_bytes())
        .await
        .map_err(|_| "HTTP write failed")?;
    stream
        .write_all(body)
        .await
        .map_err(|_| "HTTP body failed")?;
    stream
        .shutdown()
        .await
        .map_err(|_| "HTTP shutdown failed".into())
}

async fn exchange(
    mut stream: TcpStream,
    endpoint: Endpoint,
    client: crate::transport::HostedIrohClient,
    remote: EndpointAddr,
    organization: String,
    address: SocketAddr,
    webhook: Option<WebhookBinding>,
) -> Result<(), String> {
    let mut bytes = Vec::new();
    let end = loop {
        if bytes.len() >= MAX_HEADERS {
            return response(&mut stream, 400, "text/plain", b"Header bound exceeded").await;
        }
        let mut chunk = [0; 1024];
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| "HTTP read failed")?;
        if n == 0 {
            return Err("HTTP header incomplete".into());
        }
        bytes.extend_from_slice(chunk.get(..n).ok_or("read length rejected")?);
        if let Some(offset) = bytes.windows(4).position(|v| v == b"\r\n\r\n") {
            break offset + 4;
        }
    };
    if end > MAX_HEADERS {
        return response(&mut stream, 400, "text/plain", b"Header bound exceeded").await;
    }
    let headers = std::str::from_utf8(bytes.get(..end).ok_or("header range rejected")?)
        .map_err(|_| "HTTP header encoding rejected")?;
    let mut lines = headers.split("\r\n");
    let first = lines.next().ok_or("HTTP request line missing")?;
    let parts = first.split(' ').collect::<Vec<_>>();
    let [method, path, version] = parts.as_slice() else {
        return Err("HTTP request line malformed".into());
    };
    if *version != "HTTP/1.1" {
        return response(&mut stream, 400, "text/plain", b"HTTP version rejected").await;
    }
    let mut fields = std::collections::BTreeMap::new();
    for line in lines.filter(|v| !v.is_empty()) {
        let (key, value) = line.split_once(':').ok_or("header malformed")?;
        if fields
            .insert(key.to_ascii_lowercase(), value.trim())
            .is_some()
        {
            return response(&mut stream, 400, "text/plain", b"Duplicate header rejected").await;
        }
    }
    let host = address.to_string();
    let origin = format!("http://{host}");
    if fields.get("host").copied() != Some(host.as_str())
        || fields.contains_key("transfer-encoding")
        || fields.get("origin").is_some_and(|v| *v != origin)
    {
        return response(
            &mut stream,
            403,
            "text/plain",
            b"Loopback host/origin rejected",
        )
        .await;
    }
    if *method == "GET" {
        if fields.get("content-length").is_some_and(|v| *v != "0") {
            return response(&mut stream, 400, "text/plain", b"GET body rejected").await;
        }
        return match *path {
            "/" => {
                response(
                    &mut stream,
                    200,
                    "text/html; charset=utf-8",
                    include_bytes!("web.html"),
                )
                .await
            }
            "/app.js" => {
                response(
                    &mut stream,
                    200,
                    "text/javascript; charset=utf-8",
                    include_bytes!("web.js"),
                )
                .await
            }
            // r[impl kiln.identity.shared] The shared identity leads the page stylesheet in one same-origin response.
            "/app.css" => {
                response(
                    &mut stream,
                    200,
                    "text/css; charset=utf-8",
                    concat!(
                        include_str!("../../kiln-dashboard/src/render/identity.css"),
                        include_str!("web.css")
                    )
                    .as_bytes(),
                )
                .await
            }
            "/.well-known/openid-configuration" | "/jwks.json" => {
                let request = Request {
                    schema: crate::SCHEMA.into(),
                    organization: organization.clone(),
                    request_id: crate::identity(&(
                        endpoint.id().to_string(),
                        crate::now_ms()?,
                        *path,
                    ))?,
                    action: if *path == "/jwks.json" {
                        "secrets.jwks"
                    } else {
                        "secrets.discovery"
                    }
                    .into(),
                    input: serde_json::json!({}),
                };
                match client.call_remote(&remote, &request).await {
                    Ok(reply) if reply.error.is_none() => {
                        let body = serde_json::to_vec(&reply.result)
                            .map_err(|_| "issuer metadata encoding failed")?;
                        response(&mut stream, 200, "application/json", &body).await
                    }
                    _ => {
                        response(
                            &mut stream,
                            503,
                            "application/json",
                            b"{\"error\":\"admitted issuer unavailable\"}",
                        )
                        .await
                    }
                }
            }
            "/session" => {
                let body=serde_json::to_vec(&serde_json::json!({"organization":organization,"peer":endpoint.id().to_string(),"server":remote.id.to_string(),"transport":"iroh"})).map_err(|_|"session encoding failed")?;
                response(&mut stream, 200, "application/json", &body).await
            }
            _ => response(&mut stream, 404, "text/plain", b"Not found").await,
        };
    }
    let source_webhook = *path == "/github/webhook" && webhook.is_some();
    if *method != "POST" || (*path != "/rpc" && !source_webhook) {
        return response(&mut stream, 404, "text/plain", b"Not found").await;
    }
    if fields.get("content-type").copied() != Some("application/json")
        || (!source_webhook && fields.get("x-kiln-local-client").copied() != Some("1"))
    {
        return response(
            &mut stream,
            403,
            "text/plain",
            b"JSON client or signed source delivery required",
        )
        .await;
    }
    let delivery = if source_webhook {
        Some(
            serde_json::json!({"delivery":fields.get("x-github-delivery").ok_or("delivery header required")?,"event":fields.get("x-github-event").ok_or("event header required")?,"signature":fields.get("x-hub-signature-256").ok_or("signature header required")?}),
        )
    } else {
        None
    };
    let length = fields
        .get("content-length")
        .ok_or("content length required")?
        .parse::<usize>()
        .map_err(|_| "content length malformed")?;
    if length == 0 || length > MAX_FRAME_BYTES {
        return response(
            &mut stream,
            400,
            "text/plain",
            b"Request body exceeds bound",
        )
        .await;
    }
    let wanted = end.checked_add(length).ok_or("HTTP length overflow")?;
    while bytes.len() < wanted {
        let mut chunk = [0; 4096];
        let remaining = wanted - bytes.len();
        let size = remaining.min(chunk.len());
        let n = stream
            .read(chunk.get_mut(..size).ok_or("body read rejected")?)
            .await
            .map_err(|_| "body read failed")?;
        if n == 0 {
            return Err("body incomplete".into());
        }
        bytes.extend_from_slice(chunk.get(..n).ok_or("body length rejected")?);
    }
    if bytes.len() != wanted {
        return response(&mut stream, 400, "text/plain", b"Pipelining rejected").await;
    }
    let body = bytes.get(end..).ok_or("body range rejected")?;
    let request: Request = if let (Some(headers), Some(binding)) = (delivery, webhook) {
        let request_id = crate::identity(&(
            "kiln.hosted.webhook.v1",
            &binding.project,
            &binding.connection,
            binding.generation,
            &headers,
            blake3::hash(body).to_hex().to_string(),
        ))?;
        Request {
            schema: crate::SCHEMA.into(),
            organization: organization.clone(),
            request_id,
            action: "connections.ingest".into(),
            input: serde_json::json!({"project":binding.project,"connection":binding.connection,"generation":binding.generation,"headers":headers,"body_base64":base64::engine::general_purpose::STANDARD.encode(body)}),
        }
    } else {
        serde_json::from_slice(body).map_err(|_| "RPC JSON rejected")?
    };
    if request.organization != organization {
        return response(
            &mut stream,
            403,
            "text/plain",
            b"Bridge organization mismatch",
        )
        .await;
    }
    match client.call_remote(&remote, &request).await {
        Ok(result)=>{let status=if source_webhook&&result.error.is_some(){400}else{200};let body=serde_json::to_vec(&result).map_err(|_|"RPC encoding failed")?;response(&mut stream,status,"application/json",&body).await},
        Err(_)=>response(&mut stream,503,"application/json",b"{\"error\":\"Iroh exchange unavailable; inspect the same request identity before retry\"}").await,
    }
}

// r[impl kiln.hosted.iroh]
pub async fn serve(
    profile: Profile,
    endpoint: Endpoint,
    shutdown: impl Future<Output = ()>,
) -> Result<(), String> {
    if !profile.listen_address.ip().is_loopback() {
        return Err("browser bridge requires loopback".into());
    }
    let client =
        crate::transport::HostedIrohClient::with_remote(endpoint.clone(), profile.remote.clone())?;
    let listener = TcpListener::bind(profile.listen_address)
        .await
        .map_err(|_| "browser bridge bind failed")?;
    let address = listener
        .local_addr()
        .map_err(|_| "bridge address unavailable")?;
    println!("http://{address}");
    let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    let mut tasks = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _=&mut shutdown=>break,
            _=tasks.join_next(),if !tasks.is_empty()=>{},
            accepted=listener.accept()=>{let(stream,peer)=accepted.map_err(|_|"bridge accept failed")?;if !peer.ip().is_loopback(){continue;}let Ok(permit)=Arc::clone(&permits).try_acquire_owned()else{continue;};let endpoint=endpoint.clone();let client=client.clone();let remote=profile.remote.clone();let org=profile.organization.clone();let webhook=profile.webhook.clone();tasks.spawn(async move{let _permit=permit;let _result=tokio::time::timeout(Duration::from_millis(EXCHANGE_TIMEOUT_MS+1000),exchange(stream,endpoint,client,remote,org,address,webhook)).await;});}
        }
    }
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    endpoint.close().await;
    Ok(())
}

/// Default [`AsyncHttpLimits`] aligned with hosted bridge framing and exchange
/// bounds (`MAX_HEADERS`, `MAX_FRAME_BYTES`, `MAX_CONNECTIONS`, `EXCHANGE_TIMEOUT_MS`).
#[must_use]
pub fn default_async_limits() -> AsyncHttpLimits {
    AsyncHttpLimits {
        max_header_bytes: MAX_HEADERS,
        max_body_bytes: MAX_FRAME_BYTES,
        max_connections: MAX_CONNECTIONS,
        request_timeout: Duration::from_millis(EXCHANGE_TIMEOUT_MS.saturating_add(1_000)),
        ..AsyncHttpLimits::default()
    }
}

/// Running async HTTP/1.1 + HTTP/2 hosted bridge backed by `kiln-http-shell`
/// (`tokio` + `hyper`) and a bounded [`BlockingPool`].
pub struct AsyncHostedBridge {
    local_addr: SocketAddr,
    handle: Option<AsyncServerHandle>,
    pool: BlockingPool,
    endpoint: Option<Endpoint>,
}

impl std::fmt::Debug for AsyncHostedBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AsyncHostedBridge")
            .field("local_addr", &self.local_addr)
            .field("active_connections", &self.active_connections())
            .field("has_endpoint", &self.endpoint.is_some())
            .finish_non_exhaustive()
    }
}

impl AsyncHostedBridge {
    /// Bound socket address of the async HTTP listener.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Number of currently admitted live TCP connections.
    #[must_use]
    pub fn active_connections(&self) -> usize {
        self.handle
            .as_ref()
            .map_or(0, AsyncServerHandle::active_connections)
    }

    /// Bounded blocking execution pool associated with this bridge.
    #[must_use]
    pub const fn blocking_pool(&self) -> &BlockingPool {
        &self.pool
    }

    /// Signal graceful shutdown without waiting for active connections to drain.
    pub fn trigger_shutdown(&self) {
        if let Some(handle) = &self.handle {
            handle.trigger_shutdown();
        }
    }

    /// Stop accepting new HTTP connections, gracefully drain in-flight requests
    /// up to `AsyncHttpLimits::graceful_shutdown_timeout`, close the blocking
    /// pool, and close the attached `iroh` endpoint if present.
    ///
    /// # Errors
    /// Returns a diagnostic if graceful drain times out or the accept task fails.
    pub async fn shutdown(mut self) -> Result<(), String> {
        let result = match self.handle.take() {
            Some(handle) => handle
                .shutdown()
                .await
                .map_err(|error| format!("async hosted bridge shutdown failed: {error}")),
            None => Ok(()),
        };
        self.pool.close();
        if let Some(endpoint) = self.endpoint.take() {
            endpoint.close().await;
        }
        result
    }
}

impl Drop for AsyncHostedBridge {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.trigger_shutdown();
        }
        self.pool.close();
    }
}

#[derive(Clone)]
enum BridgeBackend {
    Iroh {
        endpoint: Endpoint,
        client: crate::transport::HostedIrohClient,
        remote: EndpointAddr,
    },
    LocalService {
        service: Arc<Mutex<crate::service::Service>>,
        peer: String,
    },
}

enum BackendError {
    Transport,
    Pool(PoolError),
}

impl BridgeBackend {
    fn peer_label(&self) -> String {
        match self {
            Self::Iroh { endpoint, .. } => endpoint.id().to_string(),
            Self::LocalService { peer, .. } => peer.clone(),
        }
    }

    fn session_json(&self, organization: &str) -> serde_json::Value {
        match self {
            Self::Iroh {
                endpoint, remote, ..
            } => serde_json::json!({
                "organization": organization,
                "peer": endpoint.id().to_string(),
                "server": remote.id.to_string(),
                "transport": "iroh",
            }),
            Self::LocalService { peer, .. } => serde_json::json!({
                "organization": organization,
                "peer": peer,
                "transport": "local-service",
            }),
        }
    }

    async fn call(&self, pool: &BlockingPool, request: Request) -> Result<Response, BackendError> {
        match self {
            Self::Iroh { client, remote, .. } => client
                .call_remote(remote, &request)
                .await
                .map_err(|_| BackendError::Transport),
            Self::LocalService { service, peer } => crate::service::Service::handle_async(
                Arc::clone(service),
                pool,
                peer.clone(),
                request,
            )
            .await
            .map_err(BackendError::Pool),
        }
    }
}

/// Start serving the hosted HTTP/1.1 + HTTP/2 bridge asynchronously on
/// `profile.listen_address` (loopback only), forwarding customer RPCs over
/// the existing `iroh` QUIC [`crate::transport::call`] channel.
///
/// Enforces `kiln-http-shell` [`AsyncHttpLimits`] (slowloris `408`, oversized
/// headers `431`, oversized bodies `413`, connection cap `503`, and graceful
/// shutdown drain) alongside a default bounded [`BlockingPool`].
///
/// # Errors
/// Returns a diagnostic if `profile.listen_address` is non-loopback or if
/// binding/starting the async HTTP listener fails.
// r[impl kiln.hosted.iroh]
// r[impl kiln.transport.async.hyper_shell]
pub async fn serve_bridge_async(
    profile: Profile,
    endpoint: Endpoint,
    limits: AsyncHttpLimits,
) -> Result<AsyncHostedBridge, String> {
    serve_bridge_async_with_pool(profile, endpoint, limits, BlockingPoolConfig::default()).await
}

/// Start serving the hosted HTTP/1.1 + HTTP/2 bridge asynchronously with an
/// explicit [`BlockingPoolConfig`].
///
/// # Errors
/// Returns a diagnostic if `profile.listen_address` is non-loopback or if
/// binding/starting the async HTTP listener fails.
// r[impl kiln.hosted.iroh]
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.sqlite_pool]
pub async fn serve_bridge_async_with_pool(
    profile: Profile,
    endpoint: Endpoint,
    limits: AsyncHttpLimits,
    pool_config: BlockingPoolConfig,
) -> Result<AsyncHostedBridge, String> {
    let endpoint_to_close = endpoint.clone();
    let client =
        crate::transport::HostedIrohClient::with_remote(endpoint.clone(), profile.remote.clone())?;
    let backend = BridgeBackend::Iroh {
        endpoint,
        client,
        remote: profile.remote,
    };
    start_async_bridge(
        profile.listen_address,
        profile.organization,
        profile.webhook.is_some(),
        backend,
        Some(endpoint_to_close),
        limits,
        pool_config,
    )
    .await
}

/// Start serving a local hosted [`crate::service::Service`] over loopback
/// async HTTP/1.1 + HTTP/2, dispatching synchronous SQLite work off Tokio
/// reactor threads through a bounded [`BlockingPool`].
///
/// # Errors
/// Returns a diagnostic if `listen_address` is non-loopback, `organization` is
/// invalid, or binding/starting the async HTTP listener fails.
// r[impl kiln.transport.async.hyper_shell]
// r[impl kiln.transport.async.sqlite_pool]
pub async fn serve_service_async(
    listen_address: SocketAddr,
    organization: String,
    peer: String,
    service: Arc<Mutex<crate::service::Service>>,
    limits: AsyncHttpLimits,
    pool_config: BlockingPoolConfig,
) -> Result<AsyncHostedBridge, String> {
    let backend = BridgeBackend::LocalService { service, peer };
    start_async_bridge(
        listen_address,
        organization,
        false,
        backend,
        None,
        limits,
        pool_config,
    )
    .await
}

async fn start_async_bridge(
    listen_address: SocketAddr,
    organization: String,
    webhook_configured: bool,
    backend: BridgeBackend,
    endpoint_to_close: Option<Endpoint>,
    limits: AsyncHttpLimits,
    pool_config: BlockingPoolConfig,
) -> Result<AsyncHostedBridge, String> {
    if !listen_address.ip().is_loopback() {
        return Err("browser bridge requires loopback".into());
    }
    if !crate::identifier(&organization) {
        return Err("bridge organization rejected".into());
    }
    let listener = TcpListener::bind(listen_address)
        .await
        .map_err(|_| "browser bridge bind failed")?;
    let pool = BlockingPool::with_config(pool_config);
    let pool_for_handler = pool.clone();
    let org = Arc::new(organization);

    let handle = shell_serve_async(
        listener,
        limits,
        move |req: HttpRequest, peer: SocketAddr| {
            let backend = backend.clone();
            let pool = pool_for_handler.clone();
            let org = Arc::clone(&org);
            async move {
                dispatch_async_request(req, peer, backend, pool, &org, webhook_configured).await
            }
        },
    )
    .await
    .map_err(|_| "async browser bridge start failed")?;

    Ok(AsyncHostedBridge {
        local_addr: handle.local_addr(),
        handle: Some(handle),
        pool,
        endpoint: endpoint_to_close,
    })
}

async fn dispatch_async_request(
    req: HttpRequest,
    peer: SocketAddr,
    backend: BridgeBackend,
    pool: BlockingPool,
    organization: &str,
    webhook_configured: bool,
) -> HttpResponse {
    if !peer.ip().is_loopback() {
        return HttpResponse::error(403, "loopback_required", "Loopback peer required");
    }

    if req.method == "GET" {
        if !req.body.is_empty() {
            return HttpResponse::error(400, "get_body_rejected", "GET body rejected");
        }
        return match req.path.as_str() {
            "/" => HttpResponse::html(200, include_str!("web.html").to_owned()),
            "/app.js" => HttpResponse::text(200, include_str!("web.js").to_owned()),
            // r[impl kiln.identity.shared] The shared identity leads the page stylesheet in one same-origin response.
            "/app.css" => HttpResponse::text(
                200,
                concat!(
                    include_str!("../../kiln-dashboard/src/render/identity.css"),
                    include_str!("web.css")
                )
                .to_owned(),
            ),
            "/.well-known/openid-configuration" | "/jwks.json" => {
                let peer_label = backend.peer_label();
                let Ok(now) = crate::now_ms() else {
                    return HttpResponse::error(503, "clock_unavailable", "host clock unavailable");
                };
                let Ok(request_id) = crate::identity(&(peer_label, now, req.path.as_str())) else {
                    return HttpResponse::error(
                        500,
                        "identity_failed",
                        "request identity exceeds bound",
                    );
                };
                let request = Request {
                    schema: crate::SCHEMA.into(),
                    organization: organization.to_owned(),
                    request_id,
                    action: if req.path == "/jwks.json" {
                        "secrets.jwks"
                    } else {
                        "secrets.discovery"
                    }
                    .into(),
                    input: serde_json::json!({}),
                };
                match backend.call(&pool, request).await {
                    Ok(reply) if reply.error.is_none() => {
                        HttpResponse::json(200, reply.result.unwrap_or(serde_json::Value::Null))
                    }
                    Ok(_) | Err(BackendError::Transport) => HttpResponse::error(
                        503,
                        "issuer_unavailable",
                        "admitted issuer unavailable",
                    ),
                    Err(BackendError::Pool(err)) => err.into_http_response(),
                }
            }
            "/session" => HttpResponse::json(200, backend.session_json(organization)),
            _ => HttpResponse::error(404, "not_found", "Not found"),
        };
    }

    if req.method != "POST" {
        return HttpResponse::error(404, "not_found", "Not found");
    }

    if req.path == "/github/webhook" && webhook_configured {
        return HttpResponse::error(
            403,
            "webhook_headers_required",
            "JSON client or signed source delivery required",
        );
    }

    if req.path != "/rpc" {
        return HttpResponse::error(404, "not_found", "Not found");
    }

    if req.body.is_empty() {
        return HttpResponse::error(400, "empty_body", "Request body required");
    }
    if req.body.len() > MAX_FRAME_BYTES {
        return HttpResponse::error(413, "http_payload_too_large", "Request body exceeds bound");
    }

    let body = req.body;
    let request = match pool
        .read(move || serde_json::from_slice::<Request>(&body))
        .await
    {
        Ok(Ok(request)) => request,
        Ok(Err(_)) => {
            return HttpResponse::error(400, "invalid_rpc_json", "RPC JSON rejected");
        }
        Err(pool_err) => return pool_err.into_http_response(),
    };

    if request.organization != organization {
        return HttpResponse::error(403, "organization_mismatch", "Bridge organization mismatch");
    }

    match backend.call(&pool, request).await {
        Ok(result) => match serde_json::to_value(&result) {
            Ok(value) => HttpResponse::json(200, value),
            Err(_) => HttpResponse::error(500, "rpc_encoding_failed", "RPC encoding failed"),
        },
        Err(BackendError::Transport) => HttpResponse::error(
            503,
            "iroh_exchange_unavailable",
            "Iroh exchange unavailable; inspect the same request identity before retry",
        ),
        Err(BackendError::Pool(pool_err)) => pool_err.into_http_response(),
    }
}
