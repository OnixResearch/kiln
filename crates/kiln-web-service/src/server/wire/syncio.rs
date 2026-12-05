pub(crate) struct ConnectionInput<'a> {
    pub(crate) stream: std::net::TcpStream,
    pub(crate) tls: std::sync::Arc<rustls::ServerConfig>,
    pub(crate) context: &'a crate::server::boot::runtime::Context<'a>,
    pub(crate) repository_catalog: &'a crate::repository_catalog::CatalogService,
    pub(crate) http_permit: crate::server::boot::runtime::Permit<'a>,
    pub(crate) sse_active: &'a std::sync::atomic::AtomicUsize,
}

struct SyncSseState<'a> {
    request: &'a super::framing::Request,
    request_path: &'a str,
    context: &'a crate::server::boot::runtime::Context<'a>,
    http_permit: crate::server::boot::runtime::Permit<'a>,
    sse_active: &'a std::sync::atomic::AtomicUsize,
}

pub(crate) fn connection(input: ConnectionInput<'_>) -> std::io::Result<()> {
    let timeout_ms = input
        .context
        .profile
        .bounds
        .timeout_seconds
        .checked_mul(1_000)
        .ok_or_else(|| std::io::Error::other("connection deadline invalid"))?;
    let deadline_ms = crate::host::mono_ms()
        .checked_add(timeout_ms)
        .ok_or_else(|| std::io::Error::other("connection deadline invalid"))?;
    let stream = DeadlineStream {
        stream: input.stream,
        deadline_ms,
    };
    let tls_conn = rustls::ServerConnection::new(input.tls).map_err(std::io::Error::other)?;
    let mut stream = rustls::StreamOwned::new(tls_conn, stream);
    let request = match super::framing::read_request(
        &mut std::io::BufReader::new(&mut stream),
        input.context.profile.bounds.max_header_bytes,
        input.context.profile.bounds.max_request_bytes,
    ) {
        Ok(request) => request,
        Err(status) => {
            return super::framing::write_response(
                &mut stream,
                super::framing::error_response(status, "request_rejected"),
            );
        }
    };
    let request_path = request
        .target
        .split_once('?')
        .map_or(request.target.as_str(), |(path, _)| path);
    if request.method == "GET"
        && (request_path == "/api/fleet/events"
            || request_path == "/api/events"
            || request_path == crate::cockpit::EVENTS_ROUTE)
    {
        return handle_sync_sse(
            &mut stream,
            SyncSseState {
                request: &request,
                request_path,
                context: input.context,
                http_permit: input.http_permit,
                sse_active: input.sse_active,
            },
        );
    }
    let _http_permit = input.http_permit;
    let is_head = request.method == "HEAD";
    let is_post = request.method == "POST";
    let is_repo_mutation = is_post
        && (request_path == "/api/repositories" || request_path.starts_with("/api/repositories/"));
    let response =
        crate::server::dispatch::entry::route(request, input.context, input.repository_catalog);
    if is_post && (200..300).contains(&response.status) {
        notify_mutation_events(input.context, input.repository_catalog, is_repo_mutation);
    }
    super::framing::write_response_with_body(&mut stream, response, !is_head)
}

fn handle_sync_sse(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, DeadlineStream>,
    state: SyncSseState<'_>,
) -> std::io::Result<()> {
    // Release the short-lived HTTP slot immediately and move onto the dedicated SSE budget.
    drop(state.http_permit);
    if state
        .sse_active
        .fetch_update(
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
            |count| {
                (count < crate::server::boot::runtime::MAX_SSE_CONNECTIONS).then_some(count + 1)
            },
        )
        .is_err()
    {
        return super::framing::write_response(
            stream,
            super::framing::error_response(503, "sse_capacity_exceeded"),
        );
    }
    let _sse_permit = crate::server::boot::runtime::Permit(state.sse_active);
    stream.get_mut().deadline_ms = crate::host::mono_ms()
        .checked_add(crate::server::bus::model::SSE_STREAM_LIFETIME_MS)
        .ok_or_else(|| std::io::Error::other("stream deadline invalid"))?;
    let mut disconnect_check =
        |tls_stream: &mut rustls::StreamOwned<rustls::ServerConnection, DeadlineStream>| {
            crate::server::bus::sse::is_tls_peer_disconnected(tls_stream)
        };
    if state.request_path == "/api/events" {
        crate::server::bus::sse::events_stream(
            stream,
            state.request,
            state.context,
            &mut disconnect_check,
        )
    } else if state.request_path == crate::cockpit::EVENTS_ROUTE {
        crate::server::bus::sse::cockpit_events_stream(
            stream,
            state.request,
            state.context,
            &mut disconnect_check,
        )
    } else {
        crate::server::bus::relay::fleet_stream(
            stream,
            state.request,
            state.context,
            &mut disconnect_check,
        )
    }
}

fn notify_mutation_events(
    context: &crate::server::boot::runtime::Context<'_>,
    repository_catalog: &crate::repository_catalog::CatalogService,
    is_repo_mutation: bool,
) {
    let Some(hub) = context.events else {
        return;
    };
    if is_repo_mutation {
        let version = repository_catalog.catalog_digest();
        let payload = serde_json::json!({
            "invalidated": true,
            "version": version,
        })
        .to_string()
        .into_bytes();
        hub.publish_repositories(version, payload);
    }
    hub.wake_watcher();
}

pub(crate) struct DeadlineStream {
    pub(crate) stream: std::net::TcpStream,
    pub(crate) deadline_ms: u64,
}

impl DeadlineStream {
    fn remaining(&self) -> std::io::Result<std::time::Duration> {
        self.deadline_ms
            .checked_sub(crate::host::mono_ms())
            .filter(|ms| *ms > 0)
            .map(std::time::Duration::from_millis)
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "connection deadline elapsed")
            })
    }
}

impl std::io::Read for DeadlineStream {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        self.stream.set_read_timeout(Some(self.remaining()?))?;
        self.stream.read(bytes)
    }
}

impl std::io::Write for DeadlineStream {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.set_write_timeout(Some(self.remaining()?))?;
        self.stream.flush()
    }
}

// r[impl kiln.web.authentication]
pub(crate) fn authenticate_http(
    request: &super::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
) -> Result<Option<crate::access::Principal>, crate::engine::ApiResponse> {
    let principal = context.credentials.authenticate_request(
        super::framing::header(request, "authorization"),
        super::framing::header(request, "x-kiln-proxy-key"),
        super::framing::header(request, "x-kiln-principal"),
    );
    let host = context
        .profile
        .origin
        .strip_prefix("https://")
        .unwrap_or("");
    if super::framing::header(request, "host") != Some(host)
        || super::framing::header(request, "origin")
            .is_some_and(|origin| origin != context.profile.origin)
    {
        return Err(crate::server::dispatch::bridge::denied(
            request,
            context,
            principal.as_ref(),
            403,
            "origin_denied",
        ));
    }
    if super::framing::forbidden_identity(request) {
        return Err(crate::server::dispatch::bridge::denied(
            request,
            context,
            None,
            403,
            "identity_header_denied",
        ));
    }
    if principal.is_none()
        && (super::framing::header(request, "x-kiln-proxy-key").is_some()
            || super::framing::header(request, "x-kiln-principal").is_some())
    {
        return Err(crate::server::dispatch::bridge::denied(
            request,
            context,
            None,
            401,
            "proxy_identity_denied",
        ));
    }
    Ok(principal)
}
