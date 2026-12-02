//! Synchronous fallback TCP listeners for backward compatibility.

/// Bind every address before serving any, so a bad address fails start-up.
///
/// # Errors
/// Returns the first bind failure.
pub fn bind(addresses: &[std::net::SocketAddr]) -> Result<Vec<std::net::TcpListener>, String> {
    addresses
        .iter()
        .map(|address| {
            std::net::TcpListener::bind(address)
                .map_err(|error| format!("cannot listen on {address}: {error}"))
        })
        .collect()
}

/// Serve every listener on its own thread.
///
/// # Errors
/// Returns a diagnostic when a thread cannot be started.
pub fn spawn(
    listeners: Vec<std::net::TcpListener>,
    service: &std::sync::Arc<crate::api::Service>,
) -> Result<Vec<std::thread::JoinHandle<()>>, String> {
    let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    listeners
        .into_iter()
        .map(|listener| {
            let service = std::sync::Arc::clone(service);
            let active = std::sync::Arc::clone(&active);
            std::thread::Builder::new()
                .name("kiln-fleet-api".into())
                .spawn(move || serve_listener(&listener, &service, &active))
                .map_err(|error| format!("cannot start an API thread: {error}"))
        })
        .collect()
}

fn serve_listener(
    listener: &std::net::TcpListener,
    service: &std::sync::Arc<crate::api::Service>,
    active: &std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    if let Ok(address) = listener.local_addr() {
        crate::log::info(
            "api.listening",
            serde_json::json!({ "address": address.to_string() }),
        );
    }
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        if active.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= super::MAX_CONNECTIONS {
            active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            if crate::http::write_response(
                &mut stream,
                &crate::http::Response::error(503, "fleet_busy", "too many concurrent connections"),
            )
            .is_err()
            {
                // Client disconnected before reading the busy response.
            }
            continue;
        }
        let service = std::sync::Arc::clone(service);
        let counter = std::sync::Arc::clone(active);
        let spawned = std::thread::Builder::new()
            .name("kiln-fleet-conn".into())
            .spawn(move || {
                handle_connection(stream, &service);
                counter.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            });
        if spawned.is_err() {
            active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

fn handle_connection(mut stream: std::net::TcpStream, service: &crate::api::Service) {
    let timeout = Some(std::time::Duration::from_millis(
        super::CONNECTION_TIMEOUT_MS,
    ));
    if stream.set_read_timeout(timeout).is_err() {
        return;
    }
    if stream.set_write_timeout(timeout).is_err() {
        return;
    }
    let Ok(peer) = stream.peer_addr() else {
        return;
    };
    crate::http::serve_stream(&mut stream, true, |request| {
        service.handle(peer.ip(), request)
    });
}
