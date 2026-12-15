//! Shared bounded HTTP/1.1 webhook server and CLI runtime for forge adapters
//! (`kiln-adapter-gitea`, `kiln-adapter-github`, and peers).
//!
//! Consolidates the non-blocking accept loop, worker polling thread, fixed-size
//! HTTP handler pool, strict HTTP/1.1 request framing, capacity shedding,
//! status code mapping, and standard forge CLI subcommand dispatch.

use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kiln_provider_api::{PortFailure, PortResult};
use kiln_types::ContentId;

use crate::service_runtime::{ForgeRunRecord, ForgeStatusPlan, error_code};
use crate::{domain_err, infra_err};

const HEADER_DELIMITER: &[u8] = b"\r\n\r\n";
const READ_CHUNK_BYTES: usize = 1_024;
const MAXIMUM_HEADER_FIELDS: usize = 64;
const ACCEPT_POLL_MS: u64 = 25;

/// Header matching rules for incoming forge webhook HTTP requests.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WebhookHeaderMode {
    /// Accept Gitea/Forgejo/GitHub alias headers, rejecting duplicate header
    /// names and disagreeing alias values.
    GiteaAliases,
    /// Accept only GitHub webhook headers, rejecting duplicates of critical
    /// headers.
    GithubStrict,
}

/// Compile-time identity and labels for one forge's webhook HTTP server.
/// Construct via [`crate::server_schema!`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub worker_thread_name: &'static str,
    pub http_thread_name: &'static str,
    pub header_mode: WebhookHeaderMode,
}

/// Construct a compile-time [`ServerSchema`] for a forge prefix and display name.
#[macro_export]
macro_rules! server_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        header_mode: $header_mode:expr $(,)?
    ) => {
        $crate::server_runtime::ServerSchema {
            prefix: $prefix,
            display_name: $display,
            worker_thread_name: concat!("kiln-", $prefix, "-worker"),
            http_thread_name: concat!("kiln-", $prefix, "-http"),
            header_mode: $header_mode,
        }
    };
}

/// Generate the canonical forge webhook server entrypoints (`webhook_config`,
/// `open_store`, `serve`, `serve_with`, `serve_on`) for an adapter module.
#[macro_export]
macro_rules! define_forge_server_entrypoints {
    (
        schema: $schema:ident,
        config: $config_ty:ty,
        admitted: $admitted_ty:ty,
        service: $service_ty:ident,
        status_port: $status_port:path,
        store: $store_ty:ty,
        store_limits: $store_limits_ty:ident,
        resolved_secret: $secret_ty:ty,
        resolve_secret: $resolve_secret:ident,
        signal_code: $signal_code:literal,
        signal_message: $signal_message:literal,
        secret_purpose: $secret_purpose:literal,
        runtime: $runtime_fn:ident,
        dispatch_delivery: $dispatch_fn:ident $(,)?
    ) => {
        fn webhook_config(config: &$config_ty) -> $crate::server_runtime::WebhookServerConfig {
            $crate::server_runtime::WebhookServerConfig {
                listen_address: config.listen_address,
                webhook_path: config.webhook_path.clone(),
                maximum_header_bytes: config.maximum_header_bytes,
                maximum_body_bytes: config.maximum_body_bytes,
                read_timeout_ms: config.read_timeout_ms,
                write_timeout_ms: config.write_timeout_ms,
                maximum_connections: config.maximum_connections,
                worker_poll_interval_ms: config.worker_poll_interval_ms,
            }
        }

        pub fn open_store(admitted: &$admitted_ty) -> kiln_provider_api::PortResult<$store_ty> {
            <$store_ty>::open(
                &admitted.config.replay_database_path,
                admitted.identity.clone(),
                $store_limits_ty {
                    maximum_runs: admitted.config.maximum_run_records,
                    maximum_deliveries: admitted.config.maximum_delivery_records,
                    maximum_record_bytes: admitted.config.maximum_record_bytes,
                },
            )
        }

        pub fn serve(admitted: $admitted_ty) -> kiln_provider_api::PortResult<()> {
            $crate::server_runtime::serve_with_shutdown(
                admitted,
                |stop| {
                    signal_hook::flag::register(
                        signal_hook::consts::SIGTERM,
                        std::sync::Arc::clone(stop),
                    )
                    .map_err(|_| {
                        kiln_provider_api::PortFailure::infrastructure(
                            $signal_code,
                            $signal_message,
                        )
                    })?;
                    signal_hook::flag::register(
                        signal_hook::consts::SIGINT,
                        std::sync::Arc::clone(stop),
                    )
                    .map_err(|_| {
                        kiln_provider_api::PortFailure::infrastructure(
                            $signal_code,
                            $signal_message,
                        )
                    })?;
                    Ok(())
                },
                |admitted| $resolve_secret(&admitted.config.webhook_secret, $secret_purpose),
                |admitted| $runtime_fn(admitted),
                |admitted, webhook_secret, service, stop| {
                    serve_with(admitted, webhook_secret, service, stop)
                },
            )
        }

        pub fn serve_with<W, P>(
            admitted: $admitted_ty,
            webhook_secret: $secret_ty,
            mut service: $service_ty<W, P>,
            stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        ) -> kiln_provider_api::PortResult<()>
        where
            W: kiln_provider_api::WorkflowPort + Send + 'static,
            P: $status_port + Send + 'static,
        {
            let config = webhook_config(&admitted.config);
            let secret = webhook_secret.as_bytes();
            $crate::server_runtime::serve_with(
                &$schema,
                &config,
                stop,
                move || service.tick().map(|_| ()),
                || open_store(&admitted),
                |request: &$crate::server_runtime::WebhookRequest, store: &mut $store_ty| {
                    $dispatch_fn(&admitted, secret, request, store)
                },
            )
        }

        pub(crate) fn serve_on<W, P>(
            admitted: $admitted_ty,
            webhook_secret: $secret_ty,
            mut service: $service_ty<W, P>,
            stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
            listener: std::net::TcpListener,
            active: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        ) -> kiln_provider_api::PortResult<()>
        where
            W: kiln_provider_api::WorkflowPort + Send + 'static,
            P: $status_port + Send + 'static,
        {
            let config = webhook_config(&admitted.config);
            let secret = webhook_secret.as_bytes();
            $crate::server_runtime::run_server($crate::server_runtime::ServeContext {
                schema: $schema,
                config,
                stop,
                listener,
                active,
                tick_worker: move || service.tick().map(|_| ()),
                open_intake_store: || open_store(&admitted),
                handle_intake: |request: &$crate::server_runtime::WebhookRequest,
                                store: &mut $store_ty| {
                    $dispatch_fn(&admitted, secret, request, store)
                },
            })
        }
    };
}

/// Bounded HTTP and worker settings extracted from an admitted forge profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WebhookServerConfig {
    pub listen_address: SocketAddr,
    pub webhook_path: String,
    pub maximum_header_bytes: usize,
    pub maximum_body_bytes: usize,
    pub read_timeout_ms: u64,
    pub write_timeout_ms: u64,
    pub maximum_connections: usize,
    pub worker_poll_interval_ms: u64,
}

/// Parsed webhook delivery headers extracted from an HTTP/1.1 request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WebhookDeliveryHeaders {
    pub delivery: String,
    pub event: String,
    pub signature: String,
}

/// Bounded HTTP/1.1 webhook request buffered with its parsed delivery headers.
#[derive(Debug)]
pub struct WebhookRequest {
    pub headers: WebhookDeliveryHeaders,
    bytes: Vec<u8>,
    body_offset: usize,
}

impl WebhookRequest {
    /// Exact raw request body bytes as framed by `Content-Length`.
    #[must_use]
    pub fn body(&self) -> &[u8] {
        self.bytes.get(self.body_offset..).unwrap_or_default()
    }
}

/// Bind a webhook [`TcpListener`] at `listen_address` with canonical forge
/// infrastructure error diagnostics.
pub fn bind_listener(schema: &ServerSchema, listen_address: SocketAddr) -> PortResult<TcpListener> {
    TcpListener::bind(listen_address).map_err(|_| {
        infra_err(
            &format!("{}_listen", schema.prefix),
            &format!("{} webhook listener could not bind", schema.display_name),
        )
    })
}

/// Bind `config.listen_address` and run [`run_server`] until `stop` is raised.
pub fn serve_with<S, Tick, OpenStore, Handle>(
    schema: &ServerSchema,
    config: &WebhookServerConfig,
    stop: Arc<AtomicBool>,
    tick_worker: Tick,
    open_intake_store: OpenStore,
    handle_intake: Handle,
) -> PortResult<()>
where
    S: Send,
    Tick: FnMut() -> PortResult<()> + Send + 'static,
    OpenStore: FnMut() -> PortResult<S>,
    Handle: Fn(&WebhookRequest, &mut S) -> PortResult<serde_json::Value> + Sync,
{
    let listener = bind_listener(schema, config.listen_address)?;
    run_server(ServeContext {
        schema: *schema,
        config: config.clone(),
        stop,
        listener,
        active: Arc::new(AtomicUsize::new(0)),
        tick_worker,
        open_intake_store,
        handle_intake,
    })
}

/// Register shutdown signals via `register_stop`, resolve `webhook_secret`,
/// check for early stop, construct the service via `build_service`, and run
/// [`serve_with`].
pub fn serve_with_shutdown<Cfg, Sec, Svc, RegStop, ResolveSec, BuildSvc, RunSvc>(
    config: Cfg,
    register_stop: RegStop,
    resolve_secret: ResolveSec,
    build_service: BuildSvc,
    run_service: RunSvc,
) -> PortResult<()>
where
    RegStop: FnOnce(&Arc<AtomicBool>) -> PortResult<()>,
    ResolveSec: FnOnce(&Cfg) -> PortResult<Sec>,
    BuildSvc: FnOnce(&Cfg) -> PortResult<Svc>,
    RunSvc: FnOnce(Cfg, Sec, Svc, Arc<AtomicBool>) -> PortResult<()>,
{
    let stop = Arc::new(AtomicBool::new(false));
    register_stop(&stop)?;
    let resolved = resolve_secret(&config)?;
    if stop.load(Ordering::Acquire) {
        return Ok(());
    }
    let service = build_service(&config)?;
    run_service(config, resolved, service, stop)
}

/// Parameters required to run the bounded webhook HTTP server and background
/// worker poll loop via [`run_server`].
pub struct ServeContext<Tick, OpenStore, Handle> {
    pub schema: ServerSchema,
    pub config: WebhookServerConfig,
    pub stop: Arc<AtomicBool>,
    pub listener: TcpListener,
    pub active: Arc<AtomicUsize>,
    pub tick_worker: Tick,
    pub open_intake_store: OpenStore,
    pub handle_intake: Handle,
}

impl<Tick, OpenStore, Handle> std::fmt::Debug for ServeContext<Tick, OpenStore, Handle> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ServeContext")
            .field("schema", &self.schema)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Run the bounded webhook HTTP server and background worker poll loop.
pub fn run_server<S, Tick, OpenStore, Handle>(
    mut context: ServeContext<Tick, OpenStore, Handle>,
) -> PortResult<()>
where
    S: Send,
    Tick: FnMut() -> PortResult<()> + Send + 'static,
    OpenStore: FnMut() -> PortResult<S>,
    Handle: Fn(&WebhookRequest, &mut S) -> PortResult<serde_json::Value> + Sync,
{
    let schema = context.schema;
    let config = &context.config;
    if context.listener.local_addr().ok() != Some(config.listen_address) {
        return Err(http_error(
            &schema,
            "listener_address",
            &format!(
                "{} listener differs from the admitted address",
                schema.display_name
            ),
        ));
    }
    let intake_stores = (0..config.maximum_connections)
        .map(|_| (context.open_intake_store)())
        .collect::<PortResult<Vec<_>>>()?;
    context.listener.set_nonblocking(true).map_err(|_| {
        infra_err(
            &format!("{}_listen", schema.prefix),
            &format!(
                "{} webhook listener could not enter bounded accept mode",
                schema.display_name
            ),
        )
    })?;
    let interval = Duration::from_millis(config.worker_poll_interval_ms);
    let worker_stop = Arc::clone(&context.stop);
    let mut tick_worker = context.tick_worker;
    let worker = std::thread::Builder::new()
        .name(schema.worker_thread_name.to_owned())
        .spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                if let Err(error) = tick_worker() {
                    eprintln!("{} worker: {}", schema.display_name, error_code(&error));
                }
                std::thread::park_timeout(interval);
            }
        })
        .map_err(|_| {
            infra_err(
                &format!("{}_worker", schema.prefix),
                &format!("{} worker could not start", schema.display_name),
            )
        })?;
    let (sender, receiver) =
        std::sync::mpsc::sync_channel::<(TcpStream, Instant)>(config.maximum_connections);
    let receiver = Arc::new(Mutex::new(receiver));
    let capacity_code = format!("{}_http_capacity", schema.prefix);
    let result = std::thread::scope(|scope| {
        let mut handlers = Vec::with_capacity(config.maximum_connections);
        let handle_intake = &context.handle_intake;
        for mut intake in intake_stores {
            let receiver = Arc::clone(&receiver);
            let active = Arc::clone(&context.active);
            let stop = Arc::clone(&context.stop);
            let handler = std::thread::Builder::new()
                .name(schema.http_thread_name.to_owned())
                .spawn_scoped(scope, move || {
                    loop {
                        let job = match receiver.lock() {
                            Ok(receiver) => receiver.recv(),
                            Err(_) => {
                                stop.store(true, Ordering::Release);
                                break;
                            }
                        };
                        let Ok((mut stream, accepted_at)) = job else {
                            break;
                        };
                        if let Err(error) = handle_connection(
                            &mut stream,
                            &schema,
                            config,
                            accepted_at,
                            |request| handle_intake(request, &mut intake),
                        ) {
                            eprintln!("{} intake: {}", schema.display_name, error_code(&error));
                        }
                        drop(stream);
                        active.fetch_sub(1, Ordering::AcqRel);
                    }
                });
            match handler {
                Ok(handler) => handlers.push(handler),
                Err(_) => {
                    drop(sender);
                    for handler in handlers {
                        let _ = handler.join();
                    }
                    return Err(infra_err(
                        &format!("{}_http_worker", schema.prefix),
                        &format!("{} HTTP worker could not start", schema.display_name),
                    ));
                }
            }
        }
        eprintln!(
            "{} webhook listener ready at {}",
            schema.display_name, config.listen_address
        );
        let result = (|| {
            while !context.stop.load(Ordering::Acquire) {
                let mut stream = match context.listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(ACCEPT_POLL_MS));
                        continue;
                    }
                    Err(_) => {
                        return Err(infra_err(
                            &format!("{}_accept", schema.prefix),
                            &format!(
                                "{} webhook connection could not be accepted",
                                schema.display_name
                            ),
                        ));
                    }
                };
                let accepted_at = Instant::now();
                if context.active.load(Ordering::Acquire) >= config.maximum_connections {
                    let _ = stream
                        .set_write_timeout(Some(Duration::from_millis(config.write_timeout_ms)));
                    let _ = respond(
                        &mut stream,
                        503,
                        "Service Unavailable",
                        &serde_json::json!({"accepted":false,"error":capacity_code}),
                        &schema,
                    );
                    continue;
                }
                context.active.fetch_add(1, Ordering::AcqRel);
                if let Err(error) = sender.try_send((stream, accepted_at)) {
                    context.active.fetch_sub(1, Ordering::AcqRel);
                    let (mut stream, _) = match error {
                        std::sync::mpsc::TrySendError::Full(job)
                        | std::sync::mpsc::TrySendError::Disconnected(job) => job,
                    };
                    let _ = stream
                        .set_write_timeout(Some(Duration::from_millis(config.write_timeout_ms)));
                    let _ = respond(
                        &mut stream,
                        503,
                        "Service Unavailable",
                        &serde_json::json!({"accepted":false,"error":capacity_code}),
                        &schema,
                    );
                }
            }
            Ok(())
        })();
        drop(sender);
        for handler in handlers {
            if handler.join().is_err() {
                return Err(infra_err(
                    &format!("{}_http_worker", schema.prefix),
                    &format!("{} HTTP worker stopped unexpectedly", schema.display_name),
                ));
            }
        }
        result
    });
    context.stop.store(true, Ordering::Release);
    worker.thread().unpark();
    worker.join().map_err(|_| {
        infra_err(
            &format!("{}_worker", schema.prefix),
            &format!("{} worker stopped unexpectedly", schema.display_name),
        )
    })?;
    result
}

/// Handle one accepted HTTP/1.1 webhook TCP connection with bounded timeouts
/// and canonical JSON error responses.
pub fn handle_connection<F>(
    stream: &mut TcpStream,
    schema: &ServerSchema,
    config: &WebhookServerConfig,
    accepted_at: Instant,
    dispatch: F,
) -> PortResult<()>
where
    F: FnOnce(&WebhookRequest) -> PortResult<serde_json::Value>,
{
    stream
        .set_write_timeout(Some(Duration::from_millis(config.write_timeout_ms)))
        .map_err(|_| {
            infra_err(
                &format!("{}_http_timeout", schema.prefix),
                &format!("{} response timeout could not be set", schema.display_name),
            )
        })?;
    let result =
        read_request(stream, schema, config, accepted_at).and_then(|request| dispatch(&request));
    match result {
        Ok(value) => respond(stream, 202, "Accepted", &value, schema),
        Err(error) => {
            let code = error_code(&error);
            let status = error_http_status(schema.prefix, code, &error);
            respond(
                stream,
                status.0,
                status.1,
                &serde_json::json!({"accepted":false,"error":code}),
                schema,
            )?;
            Err(error)
        }
    }
}

fn error_http_status(prefix: &str, code: &str, error: &PortFailure) -> (u16, &'static str) {
    if let Some(suffix) = code
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('_'))
    {
        match suffix {
            "http_body_bound" => return (413, "Content Too Large"),
            "http_method" => return (405, "Method Not Allowed"),
            "http_deadline" => return (408, "Request Timeout"),
            "replay_capacity" => return (503, "Service Unavailable"),
            _ => {}
        }
    }
    match error {
        PortFailure::Infrastructure(_) | PortFailure::Retryable(_) => (503, "Service Unavailable"),
        PortFailure::Domain(_)
        | PortFailure::TimedOut(_)
        | PortFailure::Cancelled(_)
        | PortFailure::Unknown(_) => (400, "Bad Request"),
    }
}

/// Read and validate one bounded HTTP/1.1 `POST` webhook request from `stream`.
pub fn read_request(
    stream: &mut TcpStream,
    schema: &ServerSchema,
    config: &WebhookServerConfig,
    accepted_at: Instant,
) -> PortResult<WebhookRequest> {
    let deadline = accepted_at
        .checked_add(Duration::from_millis(config.read_timeout_ms))
        .ok_or_else(|| http_deadline(schema))?;
    let mut bytes = Vec::new();
    let mut chunk = [0_u8; READ_CHUNK_BYTES];
    let body_offset = loop {
        let start = bytes
            .len()
            .saturating_sub(HEADER_DELIMITER.len().saturating_sub(1));
        let remaining = config
            .maximum_header_bytes
            .saturating_add(1)
            .saturating_sub(bytes.len());
        if remaining == 0 {
            return Err(http_error(
                schema,
                "http_header_bound",
                &format!(
                    "{} HTTP headers exceed their byte bound",
                    schema.display_name
                ),
            ));
        }
        let count = READ_CHUNK_BYTES.min(remaining);
        let count = read_deadline(
            stream,
            chunk
                .get_mut(..count)
                .ok_or_else(|| http_deadline(schema))?,
            deadline,
            schema,
        )?;
        if count == 0 {
            return Err(http_error(
                schema,
                "http_incomplete",
                &format!(
                    "{} HTTP request ended before its headers",
                    schema.display_name
                ),
            ));
        }
        bytes.extend_from_slice(chunk.get(..count).ok_or_else(|| http_deadline(schema))?);
        if let Some(position) = bytes.get(start..).and_then(|tail| {
            tail.windows(HEADER_DELIMITER.len())
                .position(|window| window == HEADER_DELIMITER)
        }) {
            let end = start
                .checked_add(position)
                .and_then(|value| value.checked_add(HEADER_DELIMITER.len()))
                .ok_or_else(|| {
                    http_error(
                        schema,
                        "http_header_bound",
                        &format!(
                            "{} HTTP headers exceed their byte bound",
                            schema.display_name
                        ),
                    )
                })?;
            if end > config.maximum_header_bytes {
                return Err(http_error(
                    schema,
                    "http_header_bound",
                    &format!(
                        "{} HTTP headers exceed their byte bound",
                        schema.display_name
                    ),
                ));
            }
            break end;
        }
    };
    let head = std::str::from_utf8(bytes.get(..body_offset).ok_or_else(|| {
        http_error(
            schema,
            "http_headers",
            &format!("{} HTTP headers are invalid", schema.display_name),
        )
    })?)
    .map_err(|_| {
        http_error(
            schema,
            "http_headers",
            &format!("{} HTTP headers must be ASCII", schema.display_name),
        )
    })?;
    if !head.is_ascii() {
        return Err(http_error(
            schema,
            "http_headers",
            &format!("{} HTTP headers must be ASCII", schema.display_name),
        ));
    }
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap_or_default().split(' ');
    if request_line.next() != Some("POST") {
        return Err(http_error(
            schema,
            "http_method",
            &format!("{} webhook accepts only POST", schema.display_name),
        ));
    }
    if request_line.next() != Some(config.webhook_path.as_str())
        || request_line.next() != Some("HTTP/1.1")
        || request_line.next().is_some()
    {
        return Err(http_error(
            schema,
            "http_target",
            &format!(
                "{} HTTP target or protocol is unsupported",
                schema.display_name
            ),
        ));
    }
    let parsed = parse_headers(lines, schema)?;
    if parsed.host.as_deref().is_none_or(str::is_empty)
        || !matches!(
            parsed.content_type.as_deref(),
            Some("application/json" | "application/json; charset=utf-8")
        )
    {
        return Err(http_error(
            schema,
            "http_content_type",
            &format!(
                "{} HTTP Host and JSON content type are required",
                schema.display_name
            ),
        ));
    }
    let length = parsed
        .length
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or_else(|| {
            http_error(
                schema,
                "http_length",
                &format!(
                    "{} HTTP requires one bounded decimal Content-Length",
                    schema.display_name
                ),
            )
        })?;
    if length == 0 || length > config.maximum_body_bytes {
        return Err(http_error(
            schema,
            "http_body_bound",
            &format!("{} HTTP body exceeds its byte bound", schema.display_name),
        ));
    }
    let headers = WebhookDeliveryHeaders {
        delivery: parsed.delivery.ok_or_else(|| {
            http_error(
                schema,
                "http_delivery",
                &format!("{} delivery header is required", schema.display_name),
            )
        })?,
        event: parsed.event.ok_or_else(|| {
            http_error(
                schema,
                "http_event",
                &format!("{} event header is required", schema.display_name),
            )
        })?,
        signature: parsed.signature.ok_or_else(|| {
            http_error(
                schema,
                "http_signature",
                &format!("{} signature header is required", schema.display_name),
            )
        })?,
    };
    let total = body_offset.checked_add(length).ok_or_else(|| {
        http_error(
            schema,
            "http_length",
            &format!(
                "{} HTTP length overflows the input bound",
                schema.display_name
            ),
        )
    })?;
    if bytes.len() > total {
        return Err(http_error(
            schema,
            "http_framing",
            &format!(
                "{} HTTP pipelining or trailing bytes are unsupported",
                schema.display_name
            ),
        ));
    }
    while bytes.len() < total {
        let count = READ_CHUNK_BYTES.min(total.saturating_sub(bytes.len()));
        let count = read_deadline(
            stream,
            chunk
                .get_mut(..count)
                .ok_or_else(|| http_deadline(schema))?,
            deadline,
            schema,
        )?;
        if count == 0 {
            return Err(http_error(
                schema,
                "http_incomplete",
                &format!(
                    "{} HTTP body ended before Content-Length",
                    schema.display_name
                ),
            ));
        }
        bytes.extend_from_slice(chunk.get(..count).ok_or_else(|| http_deadline(schema))?);
    }
    Ok(WebhookRequest {
        headers,
        bytes,
        body_offset,
    })
}

struct ParsedHeaders {
    delivery: Option<String>,
    event: Option<String>,
    signature: Option<String>,
    length: Option<String>,
    content_type: Option<String>,
    host: Option<String>,
}

fn parse_headers<'a>(
    lines: impl Iterator<Item = &'a str>,
    schema: &ServerSchema,
) -> PortResult<ParsedHeaders> {
    let mut delivery = None;
    let mut event = None;
    let mut signature = None;
    let mut length = None;
    let mut content_type = None;
    let mut host = None;
    let mut fields: usize = 0;
    let mut seen_names = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        fields = fields.saturating_add(1);
        if fields > MAXIMUM_HEADER_FIELDS || line.starts_with([' ', '\t']) {
            return Err(http_error(
                schema,
                "http_headers",
                &format!(
                    "{} HTTP header count or folding is unsupported",
                    schema.display_name
                ),
            ));
        }
        let (name, value) = line.split_once(':').ok_or_else(|| {
            http_error(
                schema,
                "http_headers",
                &format!("{} HTTP header is malformed", schema.display_name),
            )
        })?;
        if name.is_empty()
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte))
            || value
                .bytes()
                .any(|byte| byte.is_ascii_control() && byte != b'\t')
        {
            return Err(http_error(
                schema,
                "http_headers",
                &format!("{} HTTP header is malformed", schema.display_name),
            ));
        }
        let value = value.trim_matches([' ', '\t']);
        match schema.header_mode {
            WebhookHeaderMode::GiteaAliases => {
                let lower = name.to_ascii_lowercase();
                if seen_names.iter().any(|seen| seen == &lower) {
                    return Err(http_error(
                        schema,
                        "http_duplicate_header",
                        &format!(
                            "{} HTTP critical header occurs more than once",
                            schema.display_name
                        ),
                    ));
                }
                seen_names.push(lower.clone());
                let alias = |slot: &mut Option<String>, value: &str| -> PortResult<()> {
                    match slot {
                        Some(prior) if prior != value => Err(http_error(
                            schema,
                            "http_duplicate_header",
                            &format!("{} HTTP header aliases disagree", schema.display_name),
                        )),
                        Some(_) => Ok(()),
                        None => {
                            *slot = Some(value.to_owned());
                            Ok(())
                        }
                    }
                };
                match lower.as_str() {
                    "x-gitea-delivery" | "x-forgejo-delivery" | "x-github-delivery" => {
                        alias(&mut delivery, value)?;
                    }
                    "x-gitea-event" | "x-forgejo-event" | "x-github-event" => {
                        alias(&mut event, value)?;
                    }
                    "x-gitea-signature" | "x-forgejo-signature" | "x-hub-signature-256" => {
                        alias(&mut signature, value)?;
                    }
                    "content-length" => alias(&mut length, value)?,
                    "content-type" => alias(&mut content_type, value)?,
                    "host" => alias(&mut host, value)?,
                    "transfer-encoding" | "expect" | "content-encoding" => {
                        return Err(http_error(
                            schema,
                            "http_framing",
                            &format!(
                                "{} HTTP transfer, content encoding or expectation is unsupported",
                                schema.display_name
                            ),
                        ));
                    }
                    _ => {}
                }
            }
            WebhookHeaderMode::GithubStrict => {
                let slot = if name.eq_ignore_ascii_case("x-github-delivery") {
                    Some(&mut delivery)
                } else if name.eq_ignore_ascii_case("x-github-event") {
                    Some(&mut event)
                } else if name.eq_ignore_ascii_case("x-hub-signature-256") {
                    Some(&mut signature)
                } else if name.eq_ignore_ascii_case("content-length") {
                    Some(&mut length)
                } else if name.eq_ignore_ascii_case("content-type") {
                    Some(&mut content_type)
                } else if name.eq_ignore_ascii_case("host") {
                    Some(&mut host)
                } else {
                    None
                };
                if let Some(slot) = slot
                    && slot.replace(value.to_owned()).is_some()
                {
                    return Err(http_error(
                        schema,
                        "http_duplicate_header",
                        &format!(
                            "{} HTTP critical header occurs more than once",
                            schema.display_name
                        ),
                    ));
                }
                if name.eq_ignore_ascii_case("transfer-encoding")
                    || name.eq_ignore_ascii_case("expect")
                    || name.eq_ignore_ascii_case("content-encoding")
                {
                    return Err(http_error(
                        schema,
                        "http_framing",
                        &format!(
                            "{} HTTP transfer, content encoding or expectation is unsupported",
                            schema.display_name
                        ),
                    ));
                }
            }
        }
    }
    Ok(ParsedHeaders {
        delivery,
        event,
        signature,
        length,
        content_type,
        host,
    })
}

/// Read up to `buffer.len()` bytes from `stream` before `deadline`.
pub fn read_deadline(
    stream: &mut TcpStream,
    buffer: &mut [u8],
    deadline: Instant,
    schema: &ServerSchema,
) -> PortResult<usize> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(http_deadline(schema));
    }
    stream
        .set_read_timeout(Some(remaining))
        .map_err(|_| http_deadline(schema))?;
    stream.read(buffer).map_err(|error| {
        if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) {
            http_deadline(schema)
        } else {
            http_error(
                schema,
                "http_read",
                &format!("{} HTTP input could not be read", schema.display_name),
            )
        }
    })
}

/// Write a bounded JSON HTTP/1.1 response with `Connection: close`.
pub fn respond(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    value: &serde_json::Value,
    schema: &ServerSchema,
) -> PortResult<()> {
    let body = serde_json::to_vec(value).map_err(|_| {
        infra_err(
            &format!("{}_http_encoding", schema.prefix),
            &format!("{} HTTP response encoding failed", schema.display_name),
        )
    })?;
    let headers = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(headers.as_bytes())
        .and_then(|_| stream.write_all(&body))
        .map_err(|_| {
            infra_err(
                &format!("{}_http_write", schema.prefix),
                &format!("{} HTTP response could not be written", schema.display_name),
            )
        })
}

/// Construct a forge HTTP domain failure (`{prefix}_{code_suffix}`, `{prefix}.http`).
#[must_use]
pub fn http_error(schema: &ServerSchema, code_suffix: &str, message: &str) -> PortFailure {
    crate::scoped_domain_err(schema.prefix, "http", code_suffix, message)
}

/// Construct a forge HTTP read-deadline domain failure.
#[must_use]
pub fn http_deadline(schema: &ServerSchema) -> PortFailure {
    http_error(
        schema,
        "http_deadline",
        &format!(
            "{} HTTP request exceeded its total read deadline",
            schema.display_name
        ),
    )
}

/// Compile-time labels and usage string for a standard forge adapter CLI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForgeCliSchema {
    pub prefix: &'static str,
    pub display_name: &'static str,
    pub usage: &'static str,
    pub run_status_schema: &'static str,
}

/// Construct a compile-time [`ForgeCliSchema`] for a forge adapter binary.
#[macro_export]
macro_rules! forge_cli_schema {
    (
        prefix: $prefix:literal,
        display_name: $display:literal,
        usage: $usage:expr $(,)?
    ) => {
        $crate::server_runtime::ForgeCliSchema {
            prefix: $prefix,
            display_name: $display,
            usage: $usage,
            run_status_schema: concat!("kiln.", $prefix, "-run-status.v1"),
        }
    };
}

/// Parsed command for a standard forge adapter CLI (`serve`, `status`,
/// `reconcile`, `export`, or `--help`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ForgeCliCommand {
    Help,
    Serve {
        profile: PathBuf,
    },
    Status {
        profile: PathBuf,
        run: ContentId,
    },
    Reconcile {
        profile: PathBuf,
        run: ContentId,
    },
    Export {
        profile: PathBuf,
        run: ContentId,
        output: PathBuf,
        database_snapshot: Option<PathBuf>,
    },
}

/// Construct the canonical invalid-arguments [`PortFailure`] for `schema`.
#[must_use]
pub fn cli_arguments_error(schema: &ForgeCliSchema) -> PortFailure {
    domain_err(
        &format!("{}_arguments", schema.prefix),
        &format!("{}.arguments", schema.prefix),
        schema.usage,
    )
}

/// Construct the canonical missing-run [`PortFailure`] for `schema`.
#[must_use]
pub fn cli_run_missing_error(schema: &ForgeCliSchema) -> PortFailure {
    crate::prefixed_domain_err(
        schema.prefix,
        schema.display_name,
        "run_missing",
        "run",
        "run does not exist",
    )
}

/// Parse standard forge CLI arguments (excluding `argv[0]`).
pub fn parse_forge_cli_args(
    schema: &ForgeCliSchema,
    args: impl IntoIterator<Item = String>,
) -> PortResult<ForgeCliCommand> {
    let mut args = args.into_iter();
    let first = args.next();
    if first.as_deref() == Some("--help") && args.next().is_none() {
        return Ok(ForgeCliCommand::Help);
    }
    let mode = match first.as_deref() {
        Some("--profile") => "serve",
        Some("status") => "status",
        Some("reconcile") => "reconcile",
        Some("export") => "export",
        _ => return Err(cli_arguments_error(schema)),
    };
    if mode != "serve" && args.next().as_deref() != Some("--profile") {
        return Err(cli_arguments_error(schema));
    }
    let profile = args
        .next()
        .map(PathBuf::from)
        .ok_or_else(|| cli_arguments_error(schema))?;
    let run_identity = if mode == "serve" {
        None
    } else {
        if args.next().as_deref() != Some("--run") {
            return Err(cli_arguments_error(schema));
        }
        Some(ContentId::from_blake3_hex(
            args.next().ok_or_else(|| cli_arguments_error(schema))?,
        )?)
    };
    let output = if mode == "export" {
        if args.next().as_deref() != Some("--output") {
            return Err(cli_arguments_error(schema));
        }
        Some(
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| cli_arguments_error(schema))?,
        )
    } else {
        None
    };
    let database_snapshot = match args.next().as_deref() {
        Some("--database-snapshot") if mode == "export" => Some(
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| cli_arguments_error(schema))?,
        ),
        None => None,
        _ => return Err(cli_arguments_error(schema)),
    };
    if args.next().is_some() {
        return Err(cli_arguments_error(schema));
    }
    match (mode, run_identity, output) {
        ("serve", None, None) => Ok(ForgeCliCommand::Serve { profile }),
        ("status", Some(run), None) => Ok(ForgeCliCommand::Status { profile, run }),
        ("reconcile", Some(run), None) => Ok(ForgeCliCommand::Reconcile { profile, run }),
        ("export", Some(run), Some(output)) => Ok(ForgeCliCommand::Export {
            profile,
            run,
            output,
            database_snapshot,
        }),
        _ => Err(cli_arguments_error(schema)),
    }
}

/// Format one durable [`ForgeRunRecord`] into the CLI status JSON payload.
pub fn format_run_status_json<P: ForgeStatusPlan>(
    schema: &ForgeCliSchema,
    record: &ForgeRunRecord<P>,
) -> PortResult<String> {
    let value = serde_json::json!({
        "schema": schema.run_status_schema,
        "run_identity": record.run_identity,
        "run_id": record.run_id,
        "phase": record.phase,
        "outcome": record.outcome()?,
        "source": record.plan.source,
        "workflow_polls": record.workflow_polls,
        "statuses": record.statuses,
        "error_code": record.error_code,
    });
    serde_json::to_string(&value).map_err(|_| cli_arguments_error(schema))
}

/// Print one [`PortFailure`] to standard error using the canonical
/// `code: message` format.
pub fn report_port_failure(error: &PortFailure) {
    match error {
        PortFailure::Domain(detail) => eprintln!("{}: {}", detail.code, detail.message),
        PortFailure::Infrastructure(detail)
        | PortFailure::Retryable(detail)
        | PortFailure::TimedOut(detail)
        | PortFailure::Cancelled(detail)
        | PortFailure::Unknown(detail) => eprintln!("{}: {}", detail.code, detail.message),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use super::*;

    const GITEA_SCHEMA: ServerSchema = crate::server_schema!(
        prefix: "gitea",
        display_name: "Gitea",
        header_mode: WebhookHeaderMode::GiteaAliases,
    );
    const GITHUB_SCHEMA: ServerSchema = crate::server_schema!(
        prefix: "github",
        display_name: "GitHub",
        header_mode: WebhookHeaderMode::GithubStrict,
    );

    fn test_config(addr: SocketAddr) -> WebhookServerConfig {
        WebhookServerConfig {
            listen_address: addr,
            webhook_path: "/webhook".to_owned(),
            maximum_header_bytes: 4_096,
            maximum_body_bytes: 1_024,
            read_timeout_ms: 2_000,
            write_timeout_ms: 2_000,
            maximum_connections: 2,
            worker_poll_interval_ms: 50,
        }
    }

    fn roundtrip_request(
        schema: &ServerSchema,
        raw: &[u8],
    ) -> (PortResult<WebhookRequest>, String) {
        let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .unwrap_or_else(|_| unreachable!());
        let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
        let config = test_config(addr);
        let raw_owned = raw.to_vec();
        let client = std::thread::spawn(move || {
            let mut stream = TcpStream::connect(addr).unwrap_or_else(|_| unreachable!());
            stream
                .write_all(&raw_owned)
                .unwrap_or_else(|_| unreachable!());
            let _ = stream.shutdown(std::net::Shutdown::Write);
            let mut response = String::new();
            let _ = stream.read_to_string(&mut response);
            response
        });
        let (mut server_stream, _) = listener.accept().unwrap_or_else(|_| unreachable!());
        let req = read_request(&mut server_stream, schema, &config, Instant::now());
        let _ = respond(
            &mut server_stream,
            202,
            "Accepted",
            &serde_json::json!({"accepted": true}),
            schema,
        );
        drop(server_stream);
        let response = client.join().unwrap_or_else(|_| unreachable!());
        (req, response)
    }

    #[test]
    fn gitea_and_github_header_modes_enforce_alias_and_duplicate_rules() {
        let gitea_alias_req = b"POST /webhook HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\nX-Gitea-Delivery: d1\r\nX-Forgejo-Delivery: d1\r\nX-Gitea-Event: push\r\nX-Gitea-Signature: sig1\r\n\r\n{}";
        let (parsed, response) = roundtrip_request(&GITEA_SCHEMA, gitea_alias_req);
        let parsed = parsed.unwrap_or_else(|err| unreachable!("valid gitea request: {err:?}"));
        assert_eq!(parsed.headers.delivery, "d1");
        assert_eq!(parsed.body(), b"{}");
        assert!(response.starts_with("HTTP/1.1 202 Accepted\r\n"));

        let disagreeing_alias = b"POST /webhook HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\nX-Gitea-Delivery: d1\r\nX-Forgejo-Delivery: d2\r\nX-Gitea-Event: push\r\nX-Gitea-Signature: sig1\r\n\r\n{}";
        let (err, _) = roundtrip_request(&GITEA_SCHEMA, disagreeing_alias);
        assert_eq!(
            error_code(&err.err().unwrap_or_else(|| unreachable!())),
            "gitea_http_duplicate_header"
        );

        let github_valid = b"POST /webhook HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 2\r\nX-Custom: a\r\nX-Custom: b\r\nX-GitHub-Delivery: d1\r\nX-GitHub-Event: push\r\nX-Hub-Signature-256: sha256=abc\r\n\r\n{}";
        let (parsed, _) = roundtrip_request(&GITHUB_SCHEMA, github_valid);
        let parsed = parsed.unwrap_or_else(|err| unreachable!("valid github request: {err:?}"));
        assert_eq!(parsed.headers.signature, "sha256=abc");

        let bad_method = b"GET /webhook HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let (err, _) = roundtrip_request(&GITHUB_SCHEMA, bad_method);
        assert_eq!(
            error_code(&err.err().unwrap_or_else(|| unreachable!())),
            "github_http_method"
        );

        let oversized_body = b"POST /webhook HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 99999\r\nX-GitHub-Delivery: d1\r\nX-GitHub-Event: push\r\nX-Hub-Signature-256: sha256=abc\r\n\r\n{}";
        let (err, _) = roundtrip_request(&GITHUB_SCHEMA, oversized_body);
        assert_eq!(
            error_code(&err.err().unwrap_or_else(|| unreachable!())),
            "github_http_body_bound"
        );
    }

    #[test]
    fn serve_on_handles_request_and_shuts_down_cleanly() {
        let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .unwrap_or_else(|_| unreachable!());
        let addr = listener.local_addr().unwrap_or_else(|_| unreachable!());
        let config = test_config(addr);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = Arc::clone(&stop);
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_worker = Arc::clone(&ticks);
        let handle = std::thread::spawn(move || {
            run_server(ServeContext {
                schema: GITHUB_SCHEMA,
                config,
                stop: stop_server,
                listener,
                active: Arc::new(AtomicUsize::new(0)),
                tick_worker: move || {
                    ticks_worker.fetch_add(1, Ordering::AcqRel);
                    Ok(())
                },
                open_intake_store: || Ok(0_usize),
                handle_intake: |request: &WebhookRequest, count: &mut usize| {
                    *count += 1;
                    Ok(
                        serde_json::json!({"accepted": true, "delivery": request.headers.delivery, "count": *count}),
                    )
                },
            })
        });
        let mut client = TcpStream::connect(addr).unwrap_or_else(|_| unreachable!());
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap_or_else(|_| unreachable!());
        client
            .write_all(b"POST /webhook HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 2\r\nX-GitHub-Delivery: d1\r\nX-GitHub-Event: push\r\nX-Hub-Signature-256: sha256=abc\r\n\r\n{}")
            .unwrap_or_else(|_| unreachable!());
        let mut response = String::new();
        client
            .read_to_string(&mut response)
            .unwrap_or_else(|_| unreachable!());
        stop.store(true, Ordering::Release);
        assert!(handle.join().unwrap_or_else(|_| unreachable!()).is_ok());
        assert!(response.contains("202 Accepted"));
        assert!(response.contains("\"delivery\":\"d1\""));
        assert!(ticks.load(Ordering::Acquire) >= 1);
    }

    #[test]
    fn cli_parser_handles_all_modes_and_rejects_malformed_flags() {
        const CLI: ForgeCliSchema = crate::forge_cli_schema!(
            prefix: "testforge",
            display_name: "TestForge",
            usage: "usage: testforge",
        );
        let run_hex = "a".repeat(64);
        assert_eq!(
            parse_forge_cli_args(&CLI, ["--help".to_owned()]).ok(),
            Some(ForgeCliCommand::Help)
        );
        assert_eq!(
            parse_forge_cli_args(&CLI, ["--profile".to_owned(), "/tmp/p.json".to_owned()]).ok(),
            Some(ForgeCliCommand::Serve {
                profile: PathBuf::from("/tmp/p.json")
            })
        );
        assert!(matches!(
            parse_forge_cli_args(
                &CLI,
                [
                    "export".to_owned(),
                    "--profile".to_owned(),
                    "/tmp/p.json".to_owned(),
                    "--run".to_owned(),
                    run_hex,
                    "--output".to_owned(),
                    "/tmp/out.json".to_owned(),
                    "--database-snapshot".to_owned(),
                    "/tmp/snap.sqlite".to_owned(),
                ]
            ),
            Ok(ForgeCliCommand::Export {
                database_snapshot: Some(_),
                ..
            })
        ));
        assert!(parse_forge_cli_args(&CLI, ["unknown".to_owned()]).is_err());
        assert!(
            parse_forge_cli_args(
                &CLI,
                [
                    "status".to_owned(),
                    "--profile".to_owned(),
                    "/tmp/p.json".to_owned(),
                    "--run".to_owned(),
                    "not-hex".to_owned()
                ]
            )
            .is_err()
        );
    }
}
