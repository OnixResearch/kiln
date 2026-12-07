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
// r[impl kiln.aspen_molten.capability_auth]
pub(crate) fn authenticate_http(
    request: &super::framing::Request,
    context: &crate::server::boot::runtime::Context<'_>,
) -> Result<Option<crate::access::Principal>, crate::engine::ApiResponse> {
    let decision = context.credentials.authenticate_http_target(
        super::framing::header(request, "authorization"),
        super::framing::header(request, "x-kiln-proxy-key"),
        super::framing::header(request, "x-kiln-principal"),
        &request.method,
        &request.target,
        crate::host::wall_ms(),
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
            decision.audit_principal(),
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
    if matches!(decision, crate::auth::HttpAuthDecision::Unauthenticated)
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
    match decision {
        crate::auth::HttpAuthDecision::Admitted(principal) => Ok(Some(principal)),
        crate::auth::HttpAuthDecision::Unauthenticated => Ok(None),
        crate::auth::HttpAuthDecision::Forbidden {
            status,
            principal,
            code,
        } => {
            let mut response = crate::server::dispatch::bridge::denied(
                request,
                context,
                principal.as_ref(),
                status,
                code,
            );
            response
                .headers
                .push(("Cache-Control", "no-store".to_owned()));
            Err(response)
        }
    }
}
