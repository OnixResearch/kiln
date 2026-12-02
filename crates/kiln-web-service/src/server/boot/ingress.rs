use std::io::Write as _;

// r[impl kiln.web.network.boundaries]
/// Private nginx auth_request endpoint. Its credential is never returned to a browser.
/// The trusted nginx caller must overwrite X-Kiln-Peer from the TCP peer socket.
pub fn proxy_auth(path: &std::path::Path) -> Result<(), String> {
    let access = crate::access::AccessProfile::load(path)?;
    let profile = access
        .proxy
        .as_ref()
        .ok_or("proxy identity policy is not configured")?;
    let secret = zeroize::Zeroizing::new(crate::cfgmodel::read_token(&profile.credential_file)?);
    let verifier = crate::auth::TokenVerifier::new(&secret)?;
    let resolver = crate::accessmod::IdentityResolver::new(profile)?;
    let listener = std::net::TcpListener::bind(profile.listen_address)
        .map_err(|_| "private proxy listener unavailable")?;
    listener
        .set_nonblocking(true)
        .map_err(|_| "private proxy listener mode failed")?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, std::sync::Arc::clone(&stop))
            .map_err(|_| "proxy shutdown handler unavailable")?;
    }
    super::notify::ready()?;
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        let stream = match listener.accept() {
            Ok((stream, peer)) if peer.ip().is_loopback() => stream,
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(super::runtime::ACCEPT_INTERVAL);
                continue;
            }
            Err(_) => return Err("private proxy listener failed".into()),
        };
        handle_proxy_connection(stream, profile, &verifier, &resolver);
    }
    Ok(())
}

fn handle_proxy_connection(
    stream: std::net::TcpStream,
    profile: &crate::access::ProxyProfile,
    verifier: &crate::auth::TokenVerifier,
    resolver: &crate::accessmod::IdentityResolver,
) {
    const PROXY_TIMEOUT_MS: u64 = 5_000;
    let mut stream = crate::server::wire::syncio::DeadlineStream {
        stream,
        deadline_ms: crate::host::mono_ms().saturating_add(PROXY_TIMEOUT_MS),
    };
    let request = crate::server::wire::framing::read_request(
        &mut std::io::BufReader::new(&mut stream),
        8192,
        0,
    );
    let principal = request
        .ok()
        .filter(|request| {
            request.method == "GET"
                && request.target == "/verify"
                && crate::server::wire::framing::header(request, "host") == Some("kiln-proxy-auth")
                && crate::server::wire::framing::header(request, "authorization").is_none()
                && crate::server::wire::framing::header(request, "origin").is_none()
                && crate::server::wire::framing::header(request, "x-kiln-principal").is_none()
                && crate::server::wire::framing::header(request, "x-kiln-proxy-key")
                    .is_some_and(|key| key.len() == 64 && verifier.matches(key.as_bytes()))
        })
        .and_then(|request| {
            crate::server::wire::framing::header(&request, "x-kiln-peer")
                .and_then(|peer| resolver.resolve(profile, peer).ok())
        });
    // Never put labels, roles, credentials or error details in the auth response.
    if let Some(principal) = principal {
        if write!(
            stream,
            "HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\nCache-Control: no-store\r\nX-Kiln-Principal: {}\r\n\r\n",
            principal.id
        )
        .is_ok()
            && stream.flush().is_err()
        {
            // Peer closed before flush completed.
        }
    } else if crate::server::wire::framing::write_response(
        &mut stream,
        crate::server::wire::framing::error_response(403, "peer_denied"),
    )
    .is_err()
    {
        // Peer closed before denial response completed.
    }
}
