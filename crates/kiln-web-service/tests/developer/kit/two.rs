use std::io::{Read, Write};

pub(crate) type CapturedRequest = (String, String, Option<serde_json::Value>);
type CapturedRequests = std::sync::Arc<std::sync::Mutex<Vec<CapturedRequest>>>;

const CERT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/cert.pem"
));
const KEY: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/key.pem"
));

const MAX_ACCEPT_POLLS: usize = 2_000;
const MAX_READ_CHUNKS: usize = 64;
const MAX_REQUEST_BYTES: usize = 65_536;
const MAX_CAPTURED_REQUESTS: usize = 64;

pub(crate) struct TlsStub {
    pub(crate) addr: std::net::SocketAddr,
    captured: CapturedRequests,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: std::thread::JoinHandle<crate::kit::one::TestResult>,
}

impl TlsStub {
    pub(crate) fn finish(self) -> crate::kit::one::TestResult<Vec<CapturedRequest>> {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        self.handle
            .join()
            .map_err(|_| String::from("tls stub thread panicked"))??;
        let guard = self
            .captured
            .lock()
            .map_err(|err| format!("captured lock poisoned: {err}"))?;
        Ok(guard.clone())
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos.saturating_add(4))
}

fn parse_content_length(header: &str) -> usize {
    for line in header.lines() {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
            && let Ok(len) = value.trim().parse::<usize>()
        {
            return len;
        }
    }
    0
}

fn build_tls_config() -> crate::kit::one::TestResult<std::sync::Arc<rustls::ServerConfig>> {
    match rustls::crypto::ring::default_provider().install_default() {
        Ok(()) | Err(_) => {}
    }
    let certs = rustls_pemfile::certs(&mut std::io::Cursor::new(CERT))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("parse certs: {err}"))?;
    let key = rustls_pemfile::private_key(&mut std::io::Cursor::new(KEY))
        .map_err(|err| format!("parse key: {err}"))?
        .ok_or_else(|| String::from("missing tls private key"))?;
    let config = rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|err| format!("tls config: {err}"))?;
    Ok(std::sync::Arc::new(config))
}

fn read_until_headers<S: Read>(stream: &mut S) -> Option<(Vec<u8>, usize)> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    for _ in 0..MAX_READ_CHUNKS {
        if let Some(end) = find_header_end(&buf) {
            return Some((buf, end));
        }
        let Ok(n) = stream.read(&mut chunk) else {
            return None;
        };
        if n == 0 || buf.len().saturating_add(n) > MAX_REQUEST_BYTES {
            return None;
        }
        if let Some(slice) = chunk.get(..n) {
            buf.extend_from_slice(slice);
        }
    }
    None
}

fn read_body_remainder<S: Read>(stream: &mut S, mut buf: Vec<u8>, total_needed: usize) -> Vec<u8> {
    let mut chunk = [0u8; 4096];
    for _ in 0..MAX_READ_CHUNKS {
        if buf.len() >= total_needed {
            break;
        }
        let Ok(n) = stream.read(&mut chunk) else {
            break;
        };
        if n == 0 || buf.len().saturating_add(n) > MAX_REQUEST_BYTES {
            break;
        }
        if let Some(slice) = chunk.get(..n) {
            buf.extend_from_slice(slice);
        }
    }
    buf
}

fn read_http_request<S: Read>(stream: &mut S) -> Option<CapturedRequest> {
    let (buf, end) = read_until_headers(stream)?;
    let header_text = String::from_utf8_lossy(buf.get(..end).unwrap_or(&[])).into_owned();
    let content_length = parse_content_length(&header_text);
    let total_needed = end.saturating_add(content_length);
    if total_needed > MAX_REQUEST_BYTES {
        return None;
    }
    let buf = read_body_remainder(stream, buf, total_needed);
    let request_line = header_text.lines().next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let path = parts.next().unwrap_or("").to_owned();
    let body_json = if content_length > 0 {
        buf.get(end..total_needed)
            .and_then(|raw| serde_json::from_slice::<serde_json::Value>(raw).ok())
    } else {
        None
    };
    Some((method, path, body_json))
}

fn handle_tls_connection<F>(
    socket: std::net::TcpStream,
    tls_config: &std::sync::Arc<rustls::ServerConfig>,
    captured: &CapturedRequests,
    handler: &F,
) -> crate::kit::one::TestResult
where
    F: Fn(&str, &str, Option<&serde_json::Value>) -> crate::kit::one::StubResponse,
{
    if socket.set_nonblocking(false).is_err()
        || socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .is_err()
        || socket
            .set_write_timeout(Some(std::time::Duration::from_secs(2)))
            .is_err()
    {
        return Ok(());
    }
    let Ok(conn) = rustls::ServerConnection::new(std::sync::Arc::clone(tls_config)) else {
        return Ok(());
    };
    let mut stream = rustls::StreamOwned::new(conn, socket);
    let Some((method, path, body_json)) = read_http_request(&mut stream) else {
        return Ok(());
    };
    if let Ok(mut guard) = captured.lock()
        && guard.len() < MAX_CAPTURED_REQUESTS
    {
        guard.push((method.clone(), path.clone(), body_json.clone()));
    }
    let resp = handler(&method, &path, body_json.as_ref());
    let resp_bytes =
        serde_json::to_vec(&resp.body).map_err(|err| format!("serialize response: {err}"))?;
    let status_text = match resp.status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp.status,
        status_text,
        resp_bytes.len()
    );
    if stream.write_all(head.as_bytes()).is_ok() && stream.write_all(&resp_bytes).is_ok() {
        match stream.flush() {
            Ok(()) | Err(_) => {}
        }
    }
    Ok(())
}

pub(crate) fn spawn_tls_stub<F>(handler: F) -> crate::kit::one::TestResult<TlsStub>
where
    F: Fn(&str, &str, Option<&serde_json::Value>) -> crate::kit::one::StubResponse
        + Send
        + Sync
        + 'static,
{
    let listener = std::net::TcpListener::bind("127.0.0.1:0")
        .map_err(|err| format!("bind listener: {err}"))?;
    let addr = listener
        .local_addr()
        .map_err(|err| format!("local addr: {err}"))?;
    listener
        .set_nonblocking(true)
        .map_err(|err| format!("set nonblocking: {err}"))?;
    let captured: CapturedRequests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured_thread = std::sync::Arc::clone(&captured);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_thread = std::sync::Arc::clone(&stop);

    let handle = std::thread::spawn(move || -> crate::kit::one::TestResult {
        let tls_config = build_tls_config()?;
        for _ in 0..MAX_ACCEPT_POLLS {
            if stop_thread.load(std::sync::atomic::Ordering::Acquire) {
                break;
            }
            match listener.accept() {
                Ok((socket, _)) => {
                    handle_tls_connection(socket, &tls_config, &captured_thread, &handler)?;
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
        Ok(())
    });

    Ok(TlsStub {
        addr,
        captured,
        stop,
        handle,
    })
}
