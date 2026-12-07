//! Bounded async HTTP/1.1 + HTTP/2 server runtime built on `tokio` and `hyper`.
//!
//! Enforces connection admission (`503 Service Unavailable`), slowloris header
//! deadlines (`408 Request Timeout`), header size/count bounds (`431 Request
//! Header Fields Too Large`), streaming/buffered body limits (`413 Payload Too
//! Large`), per-request deadlines (`504 Gateway Timeout`), and graceful drain
//! on shutdown without any `unsafe` code.

use std::convert::Infallible;
use std::fmt;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Buf, Bytes};
use http::header::{
    AUTHORIZATION, CACHE_CONTROL, CONNECTION, CONTENT_LENGTH, CONTENT_TYPE, ETAG, HeaderName,
    HeaderValue, IF_NONE_MATCH, LOCATION,
};
use http::{Request, Response, StatusCode, Version};
use http_body_util::{BodyExt, LengthLimitError, Limited};
use hyper::body::{Body, Frame, Incoming, SizeHint};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto;
use hyper_util::server::graceful::GracefulShutdown;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

use crate::{
    DEFAULT_MAX_BODY_BYTES, DEFAULT_MAX_HEADER_BYTES, DEFAULT_MAX_HEADERS, HttpError, HttpLimits,
    HttpRequest, HttpResponse, write_response,
};

/// Default global concurrent TCP connection admission limit.
pub const MAX_CONCURRENT_CONNECTIONS: usize = 16_384;

/// Default header read / slowloris deadline in milliseconds (`5_000 ms`).
pub const HEADER_READ_TIMEOUT_MS: u64 = 5_000;

/// Default idle keep-alive deadline in milliseconds (`30_000 ms`).
pub const IDLE_KEEPALIVE_TIMEOUT_MS: u64 = 30_000;

/// Default per-request body + handler execution deadline in milliseconds (`30_000 ms`).
pub const DEFAULT_REQUEST_TIMEOUT_MS: u64 = 30_000;

/// Default graceful shutdown drain deadline in milliseconds (`10_000 ms`).
pub const DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT_MS: u64 = 10_000;

/// Hyper's documented minimum HTTP/1 read buffer size (`8_192` bytes).
const HYPER_MIN_BUF_SIZE: usize = 8_192;
const H2_PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
const HEADER_END: &[u8] = b"\r\n\r\n";
const PREFLIGHT_CHUNK_BYTES: usize = 2_048;
const ERROR_WRITE_TIMEOUT: Duration = Duration::from_millis(500);
const MAX_CONCURRENT_REJECT_WRITERS: usize = 256;

const HEADER_X_CONTENT_TYPE_OPTIONS: HeaderName = HeaderName::from_static("x-content-type-options");
const HEADER_CONTENT_SECURITY_POLICY: HeaderName =
    HeaderName::from_static("content-security-policy");

/// Named transport bounds governing the async HTTP/1.1 + HTTP/2 server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AsyncHttpLimits {
    pub max_header_bytes: usize,
    pub max_headers: usize,
    pub max_body_bytes: usize,
    pub max_connections: usize,
    pub header_read_timeout: Duration,
    pub idle_timeout: Duration,
    pub request_timeout: Duration,
    pub graceful_shutdown_timeout: Duration,
}

impl Default for AsyncHttpLimits {
    fn default() -> Self {
        Self {
            max_header_bytes: DEFAULT_MAX_HEADER_BYTES,
            max_headers: DEFAULT_MAX_HEADERS,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            max_connections: MAX_CONCURRENT_CONNECTIONS,
            header_read_timeout: Duration::from_millis(HEADER_READ_TIMEOUT_MS),
            idle_timeout: Duration::from_millis(IDLE_KEEPALIVE_TIMEOUT_MS),
            request_timeout: Duration::from_millis(DEFAULT_REQUEST_TIMEOUT_MS),
            graceful_shutdown_timeout: Duration::from_millis(DEFAULT_GRACEFUL_SHUTDOWN_TIMEOUT_MS),
        }
    }
}

impl AsyncHttpLimits {
    /// Lift synchronous [`HttpLimits`] into [`AsyncHttpLimits`] using default
    /// async connection and deadline bounds.
    #[must_use]
    pub fn from_http_limits(limits: HttpLimits) -> Self {
        Self {
            max_header_bytes: limits.max_header_bytes,
            max_headers: limits.max_headers,
            max_body_bytes: limits.max_body_bytes,
            ..Self::default()
        }
    }
}

/// Error returned when sending a frame onto an [`SseStreamSender`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SseSendError {
    /// The HTTP client disconnected or the response stream closed.
    Closed,
}

impl fmt::Display for SseSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("SSE response stream closed"),
        }
    }
}

impl std::error::Error for SseSendError {}

/// Producer handle feeding incremental SSE frames into a streaming HTTP response.
#[derive(Clone, Debug)]
pub struct SseStreamSender {
    tx: mpsc::Sender<Bytes>,
}

impl SseStreamSender {
    /// Send a raw pre-formatted SSE chunk.
    ///
    /// # Errors
    /// Returns [`SseSendError::Closed`] if the client disconnected.
    pub async fn send_raw(&self, chunk: Bytes) -> Result<(), SseSendError> {
        self.tx.send(chunk).await.map_err(|_| SseSendError::Closed)
    }

    /// Format and send one Server-Sent Event frame (`event:` optional, `data:` per line).
    ///
    /// # Errors
    /// Returns [`SseSendError::Closed`] if the client disconnected.
    pub async fn send_event(
        &self,
        event_name: Option<&str>,
        data: &str,
    ) -> Result<(), SseSendError> {
        let mut frame = String::new();
        if let Some(name) = event_name {
            frame.push_str("event: ");
            frame.push_str(name);
            frame.push('\n');
        }
        for line in data.lines() {
            frame.push_str("data: ");
            frame.push_str(line);
            frame.push('\n');
        }
        if data.is_empty() {
            frame.push_str("data: \n");
        }
        frame.push('\n');
        self.send_raw(Bytes::from(frame)).await
    }

    /// Send a Server-Sent Event comment line (`: <comment>\n\n`), e.g. keepalive or unavailable.
    ///
    /// # Errors
    /// Returns [`SseSendError::Closed`] if the client disconnected.
    pub async fn send_comment(&self, comment: &str) -> Result<(), SseSendError> {
        let mut frame = String::with_capacity(comment.len().saturating_add(4));
        frame.push_str(": ");
        frame.push_str(comment);
        frame.push_str("\n\n");
        self.send_raw(Bytes::from(frame)).await
    }

    /// Whether the underlying HTTP response stream has already closed.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

/// Streaming SSE response body backed by a bounded Tokio channel (zero OS threads).
#[derive(Debug)]
pub struct SseStreamHandle {
    rx: mpsc::Receiver<Bytes>,
    extra_headers: Vec<(String, String)>,
}

impl SseStreamHandle {
    /// Construct a bounded `(SseStreamSender, SseStreamHandle)` pair.
    #[must_use]
    pub fn channel(capacity: usize) -> (SseStreamSender, Self) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            SseStreamSender { tx },
            Self {
                rx,
                extra_headers: Vec::new(),
            },
        )
    }

    /// Attach additional response headers forwarded verbatim on the SSE HTTP response.
    #[must_use]
    pub fn with_headers(mut self, headers: Vec<(String, String)>) -> Self {
        self.extra_headers.extend(headers);
        self
    }
}

/// Response returned by an async service handler: either a buffered
/// [`HttpResponse`] or a live streaming [`SseStreamHandle`].
#[derive(Debug)]
pub enum AsyncHttpResponse {
    Buffered(HttpResponse),
    SseStream(SseStreamHandle),
}

impl From<HttpResponse> for AsyncHttpResponse {
    fn from(response: HttpResponse) -> Self {
        Self::Buffered(response)
    }
}

impl From<SseStreamHandle> for AsyncHttpResponse {
    fn from(stream: SseStreamHandle) -> Self {
        Self::SseStream(stream)
    }
}

/// Error returned by [`AsyncServerHandle::shutdown`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShutdownError {
    /// Active connections did not finish draining within `graceful_shutdown_timeout`.
    Timeout,
    /// The background accept task panicked or was cancelled.
    Join(String),
}

impl fmt::Display for ShutdownError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Timeout => {
                f.write_str("graceful shutdown timed out waiting for active connections")
            }
            Self::Join(message) => write!(f, "server task join error: {message}"),
        }
    }
}

impl std::error::Error for ShutdownError {}

/// Lifecycle handle for a running async HTTP/1.1 + HTTP/2 server.
#[derive(Debug)]
pub struct AsyncServerHandle {
    local_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    active_connections: Arc<AtomicUsize>,
    drain_done_rx: Option<oneshot::Receiver<bool>>,
    task: Option<JoinHandle<()>>,
}

impl AsyncServerHandle {
    /// Bound socket address of the server listener.
    #[must_use]
    pub const fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Number of currently admitted live TCP connections.
    #[must_use]
    pub fn active_connections(&self) -> usize {
        self.active_connections.load(Ordering::Acquire)
    }

    /// Signal the accept loop and active connections to begin graceful shutdown
    /// without waiting for drain completion.
    pub fn trigger_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Stop accepting new connections and gracefully drain active connections
    /// up to `AsyncHttpLimits::graceful_shutdown_timeout`.
    ///
    /// # Errors
    /// Returns [`ShutdownError::Timeout`] if connections outlive the graceful
    /// shutdown timeout, or [`ShutdownError::Join`] if the server task failed.
    pub async fn shutdown(mut self) -> Result<(), ShutdownError> {
        let _ = self.shutdown_tx.send(true);
        if let Some(task) = self.task.take() {
            task.await
                .map_err(|err| ShutdownError::Join(err.to_string()))?;
        }
        if let Some(drain_rx) = self.drain_done_rx.take() {
            match drain_rx.await {
                Ok(true) => Ok(()),
                Ok(false) => Err(ShutdownError::Timeout),
                Err(_) => Ok(()),
            }
        } else {
            Ok(())
        }
    }
}

impl Drop for AsyncServerHandle {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Start serving HTTP/1.1 + HTTP/2 connections asynchronously on `listener`.
///
/// The returned [`AsyncServerHandle`] owns the shutdown channel and background
/// accept loop. Dropping the handle triggers shutdown automatically; call
/// [`AsyncServerHandle::shutdown`] to await graceful drain.
///
/// # Errors
/// Returns an I/O error if querying `listener.local_addr()` fails.
pub async fn serve_async<H, Fut, R>(
    listener: TcpListener,
    limits: AsyncHttpLimits,
    handler: H,
) -> std::io::Result<AsyncServerHandle>
where
    H: Fn(HttpRequest, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: Into<AsyncHttpResponse> + Send + 'static,
{
    serve_async_inner(listener, None, limits, handler).await
}

/// Start serving HTTPS (TLS 1.3 + HTTP/1.1 + HTTP/2 via ALPN) connections
/// asynchronously on `listener`.
///
/// The TLS handshake is bounded by `limits.header_read_timeout` and cancelled
/// cleanly on shutdown.
///
/// # Errors
/// Returns an I/O error if querying `listener.local_addr()` fails.
pub async fn serve_async_tls<H, Fut, R>(
    listener: TcpListener,
    tls: Arc<rustls::ServerConfig>,
    limits: AsyncHttpLimits,
    handler: H,
) -> std::io::Result<AsyncServerHandle>
where
    H: Fn(HttpRequest, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: Into<AsyncHttpResponse> + Send + 'static,
{
    serve_async_inner(listener, Some(TlsAcceptor::from(tls)), limits, handler).await
}

async fn serve_async_inner<H, Fut, R>(
    listener: TcpListener,
    tls_acceptor: Option<TlsAcceptor>,
    limits: AsyncHttpLimits,
    handler: H,
) -> std::io::Result<AsyncServerHandle>
where
    H: Fn(HttpRequest, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: Into<AsyncHttpResponse> + Send + 'static,
{
    let local_addr = listener.local_addr()?;
    let handler = Arc::new(handler);
    let max_connections = limits.max_connections.max(1);
    let conn_permits = Arc::new(Semaphore::new(max_connections));
    let reject_permits = Arc::new(Semaphore::new(MAX_CONCURRENT_REJECT_WRITERS));
    let active_connections = Arc::new(AtomicUsize::new(0));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let (drain_done_tx, drain_done_rx) = oneshot::channel();

    let active_for_loop = Arc::clone(&active_connections);
    let shutdown_for_loop = shutdown_rx.clone();

    let task = tokio::spawn(async move {
        let graceful = GracefulShutdown::new();
        let mut loop_shutdown = shutdown_for_loop;

        loop {
            let accepted = tokio::select! {
                biased;
                _ = loop_shutdown.wait_for(|shutting_down| *shutting_down) => {
                    break;
                }
                result = listener.accept() => result,
            };

            let (stream, peer_addr) = match accepted {
                Ok(pair) => pair,
                Err(_) => {
                    if *loop_shutdown.borrow() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    continue;
                }
            };

            let _ = stream.set_nodelay(true);

            let permit = match Arc::clone(&conn_permits).try_acquire_owned() {
                Ok(permit) => permit,
                Err(_) => {
                    if tls_acceptor.is_none()
                        && let Ok(reject_permit) = Arc::clone(&reject_permits).try_acquire_owned()
                    {
                        tokio::spawn(async move {
                            let _reject_permit = reject_permit;
                            let busy = HttpResponse::error(
                                503,
                                "http_busy",
                                "maximum concurrent connections exceeded",
                            );
                            let mut stream = stream;
                            write_raw_http_response(&mut stream, &busy).await;
                        });
                    }
                    continue;
                }
            };

            let watcher = graceful.watcher();
            let handler = Arc::clone(&handler);
            let mut conn_shutdown = shutdown_rx.clone();
            let conn_guard = ConnectionGuard::new(permit, Arc::clone(&active_for_loop));
            let tls_acceptor = tls_acceptor.clone();

            tokio::spawn(async move {
                let _guard = conn_guard;
                if let Some(acceptor) = tls_acceptor {
                    let handshake = tokio::select! {
                        biased;
                        _ = conn_shutdown.wait_for(|shutting_down| *shutting_down) => {
                            return;
                        }
                        timed = tokio::time::timeout(
                            limits.header_read_timeout,
                            acceptor.accept(stream),
                        ) => timed,
                    };
                    let Ok(Ok(tls_stream)) = handshake else {
                        return;
                    };
                    serve_one_connection(
                        tls_stream,
                        peer_addr,
                        limits,
                        handler,
                        watcher,
                        conn_shutdown,
                    )
                    .await;
                } else {
                    serve_one_connection(stream, peer_addr, limits, handler, watcher, conn_shutdown)
                        .await;
                }
            });
        }

        // Stop accepting new sockets before waiting for active connections to drain.
        drop(listener);
        let drained = tokio::time::timeout(limits.graceful_shutdown_timeout, graceful.shutdown())
            .await
            .is_ok();
        let _ = drain_done_tx.send(drained);
    });

    Ok(AsyncServerHandle {
        local_addr,
        shutdown_tx,
        active_connections,
        drain_done_rx: Some(drain_done_rx),
        task: Some(task),
    })
}

struct ConnectionGuard {
    _permit: OwnedSemaphorePermit,
    active: Arc<AtomicUsize>,
}

impl ConnectionGuard {
    fn new(permit: OwnedSemaphorePermit, active: Arc<AtomicUsize>) -> Self {
        active.fetch_add(1, Ordering::AcqRel);
        Self {
            _permit: permit,
            active,
        }
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

enum PreflightOutcome {
    Ready(Vec<u8>),
    HeaderTimeout,
    HeadersTooLarge,
    Closed,
    Shutdown,
}

async fn preflight_connection<S: AsyncRead + Unpin>(
    stream: &mut S,
    limits: AsyncHttpLimits,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> PreflightOutcome {
    let mut buf = Vec::new();
    let deadline = tokio::time::Instant::now()
        .checked_add(limits.header_read_timeout)
        .unwrap_or_else(tokio::time::Instant::now);
    let max_preflight_bytes = limits.max_header_bytes.saturating_add(HEADER_END.len());

    loop {
        if *shutdown_rx.borrow() {
            return PreflightOutcome::Shutdown;
        }

        let preface_prefix_len = buf.len().min(H2_PREFACE.len());
        let matches_h2_prefix =
            H2_PREFACE.get(..preface_prefix_len) == buf.get(..preface_prefix_len);

        if matches_h2_prefix && buf.len() >= H2_PREFACE.len() {
            return PreflightOutcome::Ready(buf);
        }

        if !matches_h2_prefix {
            if let Some(header_end) = find(&buf, HEADER_END) {
                if header_end > limits.max_header_bytes {
                    return PreflightOutcome::HeadersTooLarge;
                }
                return PreflightOutcome::Ready(buf);
            }
            if buf.len() > max_preflight_bytes {
                return PreflightOutcome::HeadersTooLarge;
            }
        }

        let mut chunk = [0_u8; PREFLIGHT_CHUNK_BYTES];
        let read_outcome = tokio::select! {
            biased;
            _ = shutdown_rx.wait_for(|shutting_down| *shutting_down) => {
                return PreflightOutcome::Shutdown;
            }
            timed = tokio::time::timeout_at(deadline, stream.read(&mut chunk)) => timed,
        };

        match read_outcome {
            Err(_) => return PreflightOutcome::HeaderTimeout,
            Ok(Err(_)) | Ok(Ok(0)) => return PreflightOutcome::Closed,
            Ok(Ok(read)) => {
                if let Some(slice) = chunk.get(..read) {
                    buf.extend_from_slice(slice);
                }
            }
        }
    }
}

async fn serve_one_connection<S, H, Fut, R>(
    mut stream: S,
    peer_addr: SocketAddr,
    limits: AsyncHttpLimits,
    handler: Arc<H>,
    watcher: hyper_util::server::graceful::Watcher,
    mut shutdown_rx: watch::Receiver<bool>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    H: Fn(HttpRequest, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: Into<AsyncHttpResponse> + Send + 'static,
{
    let initial_bytes = match preflight_connection(&mut stream, limits, &mut shutdown_rx).await {
        PreflightOutcome::Ready(bytes) => bytes,
        PreflightOutcome::HeaderTimeout => {
            let response =
                HttpResponse::error(408, "http_request_timeout", "request header read timed out");
            write_raw_http_response(&mut stream, &response).await;
            return;
        }
        PreflightOutcome::HeadersTooLarge => {
            let response = HttpError::HeadersTooLarge.response();
            write_raw_http_response(&mut stream, &response).await;
            return;
        }
        PreflightOutcome::Closed | PreflightOutcome::Shutdown => return,
    };

    let io = TokioIo::new(PrefixedIo::new(Bytes::from(initial_bytes), stream));

    let mut builder = auto::Builder::new(TokioExecutor::new());
    builder
        .http1()
        .keep_alive(true)
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_read_timeout)
        .max_headers(limits.max_headers)
        .max_buf_size(limits.max_header_bytes.max(HYPER_MIN_BUF_SIZE));
    builder
        .http2()
        .timer(TokioTimer::new())
        .keep_alive_interval(Some(limits.idle_timeout))
        .keep_alive_timeout(limits.header_read_timeout)
        .max_header_list_size(u32::try_from(limits.max_header_bytes).unwrap_or(u32::MAX));

    let service = service_fn(move |req: Request<Incoming>| {
        let handler = Arc::clone(&handler);
        async move {
            Ok::<Response<ResponseBody>, Infallible>(
                handle_hyper_request(req, peer_addr, limits, handler).await,
            )
        }
    });

    let conn = builder.serve_connection(io, service);
    let _ = watcher.watch(conn).await;
}

async fn handle_hyper_request<H, Fut, R>(
    req: Request<Incoming>,
    peer_addr: SocketAddr,
    limits: AsyncHttpLimits,
    handler: Arc<H>,
) -> Response<ResponseBody>
where
    H: Fn(HttpRequest, SocketAddr) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = R> + Send + 'static,
    R: Into<AsyncHttpResponse> + Send + 'static,
{
    if req.headers().len() > limits.max_headers {
        return build_hyper_response(HttpError::HeadersTooLarge.response().into());
    }

    let mut header_bytes = req
        .method()
        .as_str()
        .len()
        .saturating_add(req.uri().to_string().len());
    for (name, value) in req.headers() {
        header_bytes = header_bytes
            .saturating_add(name.as_str().len())
            .saturating_add(value.len())
            .saturating_add(4);
    }
    if header_bytes > limits.max_header_bytes {
        return build_hyper_response(HttpError::HeadersTooLarge.response().into());
    }

    let mut declared_content_length: Option<usize> = None;
    for value in req.headers().get_all(CONTENT_LENGTH) {
        let Ok(raw) = value.to_str() else {
            return build_hyper_response(
                HttpError::Malformed("Content-Length is not UTF-8")
                    .response()
                    .into(),
            );
        };
        let Ok(parsed) = raw.trim().parse::<usize>() else {
            return build_hyper_response(
                HttpError::Malformed("Content-Length is not a number")
                    .response()
                    .into(),
            );
        };
        if declared_content_length.is_some_and(|previous| previous != parsed) {
            return build_hyper_response(
                HttpError::Malformed("conflicting Content-Length headers")
                    .response()
                    .into(),
            );
        }
        declared_content_length = Some(parsed);
    }
    if declared_content_length.is_some_and(|length| length > limits.max_body_bytes) {
        return build_hyper_response(HttpError::PayloadTooLarge.response().into());
    }

    let mut authorization: Option<String> = None;
    for value in req.headers().get_all(AUTHORIZATION) {
        if authorization.is_some() {
            return build_hyper_response(
                HttpError::Malformed("duplicate Authorization header")
                    .response()
                    .into(),
            );
        }
        let Ok(raw) = value.to_str() else {
            return build_hyper_response(
                HttpError::Malformed("malformed Authorization header")
                    .response()
                    .into(),
            );
        };
        let trimmed = raw.trim();
        if trimmed.chars().any(char::is_control) {
            return build_hyper_response(
                HttpError::Malformed("malformed Authorization header")
                    .response()
                    .into(),
            );
        }
        authorization = Some(trimmed.to_owned());
    }

    let mut if_none_match: Option<String> = None;
    for value in req.headers().get_all(IF_NONE_MATCH) {
        let Ok(raw) = value.to_str() else {
            return build_hyper_response(
                HttpError::Malformed("malformed If-None-Match header")
                    .response()
                    .into(),
            );
        };
        let trimmed = raw.trim();
        if trimmed.chars().any(char::is_control) {
            return build_hyper_response(
                HttpError::Malformed("malformed If-None-Match header")
                    .response()
                    .into(),
            );
        }
        if !trimmed.is_empty() {
            if_none_match = Some(trimmed.to_owned());
        }
    }

    let mut keep_alive = matches!(req.version(), Version::HTTP_2 | Version::HTTP_11);
    if req.version() != Version::HTTP_2 {
        for value in req.headers().get_all(CONNECTION) {
            if let Ok(raw) = value.to_str() {
                for token in raw.split(',') {
                    let token = token.trim();
                    if token.eq_ignore_ascii_case("close") {
                        keep_alive = false;
                    } else if token.eq_ignore_ascii_case("keep-alive") {
                        keep_alive = true;
                    }
                }
            }
        }
    }

    let mut headers: Vec<(String, String)> = Vec::with_capacity(req.headers().len());
    for (name, value) in req.headers() {
        let Ok(raw) = value.to_str() else {
            return build_hyper_response(
                HttpError::Malformed("malformed header value")
                    .response()
                    .into(),
            );
        };
        let trimmed = raw.trim();
        if trimmed.chars().any(char::is_control) {
            return build_hyper_response(
                HttpError::Malformed("malformed header value")
                    .response()
                    .into(),
            );
        }
        headers.push((name.as_str().to_ascii_lowercase(), trimmed.to_owned()));
    }
    if req.version() == Version::HTTP_2
        && !headers.iter().any(|(name, _)| name == "host")
        && let Some(authority) = req.uri().authority()
    {
        headers.push(("host".to_owned(), authority.as_str().to_owned()));
    }

    let method = req.method().as_str().to_owned();
    let path = req.uri().path().to_owned();
    let query = req.uri().query().map(str::to_owned);

    let limited_body = Limited::new(req.into_body(), limits.max_body_bytes);
    let collected = match tokio::time::timeout(limits.request_timeout, limited_body.collect()).await
    {
        Ok(Ok(collected)) => collected,
        Ok(Err(err)) => {
            let response = if err.downcast_ref::<LengthLimitError>().is_some() {
                HttpError::PayloadTooLarge.response()
            } else {
                HttpError::Malformed("failed to read request body").response()
            };
            return build_hyper_response(response.into());
        }
        Err(_) => {
            let response =
                HttpResponse::error(408, "http_request_timeout", "request body read timed out");
            return build_hyper_response(response.into());
        }
    };

    let request = HttpRequest {
        method,
        path,
        query,
        body: collected.to_bytes().to_vec(),
        headers,
        authorization,
        if_none_match,
        keep_alive,
    };

    let response =
        match tokio::time::timeout(limits.request_timeout, handler(request, peer_addr)).await {
            Ok(response) => response.into(),
            Err(_) => {
                HttpResponse::error(504, "http_handler_timeout", "request handler timed out").into()
            }
        };

    build_hyper_response(response)
}

fn append_extra_headers(
    mut builder: http::response::Builder,
    extra_headers: &[(String, String)],
) -> http::response::Builder {
    for (name, value) in extra_headers {
        if value.bytes().any(|byte| byte.is_ascii_control()) {
            continue;
        }
        if let (Ok(header_name), Ok(header_value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) {
            builder = builder.header(header_name, header_value);
        }
    }
    builder
}

fn has_header_ignore_ascii_case(headers: &[(String, String)], target: &str) -> bool {
    headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case(target))
}

fn build_hyper_response(response: AsyncHttpResponse) -> Response<ResponseBody> {
    match response {
        AsyncHttpResponse::SseStream(stream) => {
            let has_custom_nosniff =
                has_header_ignore_ascii_case(&stream.extra_headers, "x-content-type-options");
            let has_custom_cache =
                has_header_ignore_ascii_case(&stream.extra_headers, "cache-control");
            let mut builder = Response::builder().status(StatusCode::OK).header(
                CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream; charset=utf-8"),
            );
            if !has_custom_nosniff {
                builder = builder.header(
                    HEADER_X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
            }
            if !has_custom_cache {
                builder = builder.header(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            }
            builder = append_extra_headers(builder, &stream.extra_headers);
            builder
                .body(ResponseBody::Stream(stream.rx))
                .unwrap_or_else(|_| fallback_internal_error_response())
        }
        AsyncHttpResponse::Buffered(response) => {
            let extra_headers = response.extra_headers().to_vec();
            let has_custom_nosniff =
                has_header_ignore_ascii_case(&extra_headers, "x-content-type-options");
            let has_custom_cache = has_header_ignore_ascii_case(&extra_headers, "cache-control");
            let has_custom_csp =
                has_header_ignore_ascii_case(&extra_headers, "content-security-policy");

            if response.status == 304 {
                let mut builder = Response::builder().status(StatusCode::NOT_MODIFIED);
                if !has_custom_nosniff {
                    builder = builder.header(
                        HEADER_X_CONTENT_TYPE_OPTIONS,
                        HeaderValue::from_static("nosniff"),
                    );
                }
                if !has_custom_cache {
                    builder = builder.header(CACHE_CONTROL, HeaderValue::from_static("no-store"));
                }
                if let Some(etag) = &response.etag {
                    if etag.bytes().any(|byte| byte.is_ascii_control()) {
                        return fallback_internal_error_response();
                    }
                    match HeaderValue::from_str(etag) {
                        Ok(header_value) => {
                            builder = builder.header(ETAG, header_value);
                        }
                        Err(_) => return fallback_internal_error_response(),
                    }
                }
                builder = append_extra_headers(builder, &extra_headers);
                return builder
                    .body(ResponseBody::full(Bytes::new()))
                    .unwrap_or_else(|_| fallback_internal_error_response());
            }

            let (content_type, body, csp) = match (
                response.raw_body,
                response.html,
                response.text,
                response.sse,
                response.raw_json,
            ) {
                (Some(raw_body), _, _, _, _) => {
                    let (ct, raw) = *raw_body;
                    let Ok(header_value) = HeaderValue::from_str(&ct) else {
                        return fallback_internal_error_response();
                    };
                    (header_value, Bytes::from(raw), None)
                }
                (None, Some(document), _, _, _) => (
                    HeaderValue::from_static("text/html; charset=utf-8"),
                    Bytes::from(document.into_bytes()),
                    (!has_custom_csp).then_some(HeaderValue::from_static(
                        "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'",
                    )),
                ),
                (None, None, Some(text), _, _) => (
                    HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
                    Bytes::from(text.into_bytes()),
                    None,
                ),
                (None, None, None, Some(sse), _) => (
                    HeaderValue::from_static("text/event-stream; charset=utf-8"),
                    Bytes::from(sse.into_bytes()),
                    None,
                ),
                (None, None, None, None, Some(raw)) => (
                    HeaderValue::from_static("application/json"),
                    Bytes::from(*raw),
                    None,
                ),
                (None, None, None, None, None) => (
                    HeaderValue::from_static("application/json"),
                    Bytes::from(
                        serde_json::to_vec(&response.body).unwrap_or_else(|_| b"{}".to_vec()),
                    ),
                    None,
                ),
            };

            let status =
                StatusCode::from_u16(response.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let mut builder = Response::builder()
                .status(status)
                .header(CONTENT_TYPE, content_type);
            if !has_custom_nosniff {
                builder = builder.header(
                    HEADER_X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static("nosniff"),
                );
            }
            if !has_custom_cache {
                builder = builder.header(CACHE_CONTROL, HeaderValue::from_static("no-store"));
            }

            if let Some(policy) = csp {
                builder = builder.header(HEADER_CONTENT_SECURITY_POLICY, policy);
            }

            if let Some(etag) = &response.etag {
                if etag.bytes().any(|byte| byte.is_ascii_control()) {
                    return fallback_internal_error_response();
                }
                match HeaderValue::from_str(etag) {
                    Ok(header_value) => {
                        builder = builder.header(ETAG, header_value);
                    }
                    Err(_) => return fallback_internal_error_response(),
                }
            }

            if let Some(location) = &response.location {
                if location
                    .bytes()
                    .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
                {
                    return fallback_internal_error_response();
                }
                match HeaderValue::from_str(location) {
                    Ok(header_value) => {
                        builder = builder.header(LOCATION, header_value);
                    }
                    Err(_) => return fallback_internal_error_response(),
                }
            }

            builder = append_extra_headers(builder, &extra_headers);

            builder
                .body(ResponseBody::full(body))
                .unwrap_or_else(|_| fallback_internal_error_response())
        }
    }
}

fn fallback_internal_error_response() -> Response<ResponseBody> {
    let mut response = Response::new(ResponseBody::full(Bytes::from_static(
        br#"{"error":"response build failed","code":"http_internal"}"#,
    )));
    *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    response.headers_mut().insert(
        HEADER_X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    response
        .headers_mut()
        .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

async fn write_raw_http_response<S: AsyncWrite + Unpin>(stream: &mut S, response: &HttpResponse) {
    let mut wire = Vec::new();
    if write_response(&mut wire, response, false).is_err() {
        return;
    }
    let _ = tokio::time::timeout(ERROR_WRITE_TIMEOUT, async {
        let _ = stream.write_all(&wire).await;
        let _ = stream.flush().await;
        let _ = stream.shutdown().await;
    })
    .await;
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[derive(Debug)]
enum ResponseBody {
    Full(Option<Bytes>),
    Stream(mpsc::Receiver<Bytes>),
}

impl ResponseBody {
    fn full(bytes: Bytes) -> Self {
        if bytes.is_empty() {
            Self::Full(None)
        } else {
            Self::Full(Some(bytes))
        }
    }
}

impl Body for ResponseBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            Self::Full(slot) => match slot.take() {
                Some(bytes) if !bytes.is_empty() => Poll::Ready(Some(Ok(Frame::data(bytes)))),
                _ => Poll::Ready(None),
            },
            Self::Stream(rx) => loop {
                match rx.poll_recv(cx) {
                    Poll::Ready(Some(bytes)) if bytes.is_empty() => continue,
                    Poll::Ready(Some(bytes)) => {
                        return Poll::Ready(Some(Ok(Frame::data(bytes))));
                    }
                    Poll::Ready(None) => return Poll::Ready(None),
                    Poll::Pending => return Poll::Pending,
                }
            },
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            Self::Full(None) => true,
            Self::Full(Some(bytes)) => bytes.is_empty(),
            Self::Stream(_) => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match self {
            Self::Full(None) => SizeHint::with_exact(0),
            Self::Full(Some(bytes)) => {
                SizeHint::with_exact(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
            }
            Self::Stream(_) => SizeHint::default(),
        }
    }
}

#[derive(Debug)]
struct PrefixedIo<T> {
    prefix: Bytes,
    inner: T,
}

impl<T> PrefixedIo<T> {
    const fn new(prefix: Bytes, inner: T) -> Self {
        Self { prefix, inner }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for PrefixedIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if !self.prefix.is_empty() {
            let to_copy = self.prefix.len().min(buf.remaining());
            if let Some(slice) = self.prefix.get(..to_copy) {
                buf.put_slice(slice);
                self.prefix.advance(to_copy);
            }
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for PrefixedIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
