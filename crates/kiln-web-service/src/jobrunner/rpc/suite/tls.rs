use std::io::BufRead;
use std::io::Read;
use std::io::Write;

const MAX_ACCEPT_POLLS: usize = 10_000;
const MAX_HEADER_LINES: usize = 64;
const MAX_RECORDED_REQUESTS: usize = 64;
const ACCEPT_POLL_MS: u64 = 1;
const SOCKET_IO_TIMEOUT_SECS: u64 = 3;

pub(super) type RecordedRequests = std::sync::Arc<std::sync::Mutex<Vec<(String, Vec<u8>)>>>;

pub(super) struct MockReceiver {
    pub(super) origin: String,
    pub(super) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(super) thread: std::thread::JoinHandle<Result<usize, String>>,
    pub(super) recorded: RecordedRequests,
}

impl MockReceiver {
    pub(super) fn finish(self) -> super::harness::TestResult<usize> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        let count = self.thread.join().map_err(|_| "mock receiver panicked")??;
        Ok(count)
    }
}

fn build_server_config() -> super::harness::TestResult<std::sync::Arc<rustls::ServerConfig>> {
    match rustls::crypto::ring::default_provider().install_default() {
        Ok(()) | Err(_) => {}
    }
    use rustls_pki_types::pem::PemObject as _;
    let certificates = rustls_pki_types::CertificateDer::pem_slice_iter(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/http-observation/tls/cert.pem"
    )))
    .collect::<Result<Vec<_>, _>>()?;
    let key = rustls_pki_types::PrivateKeyDer::from_pem_slice(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../fixtures/http-observation/tls/key.pem"
    )))?;
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certificates, key)?;
    Ok(std::sync::Arc::new(config))
}

// Send headers immediately but delay the body: the lookup budget must cover
// receiving and admitting the entire binding, not only establishing TLS.
pub(super) fn receiver(
    replies: Vec<(std::time::Duration, serde_json::Value)>,
) -> super::harness::TestResult<MockReceiver> {
    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let captured = recorded.clone();
    let config = build_server_config()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let origin = format!("https://localhost:{}", listener.local_addr()?.port());
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = std::thread::spawn(move || {
        let mut requests = 0usize;
        for (delay, body) in replies {
            let Some(socket) = accept_connection(&listener, &stopped)? else {
                return Ok(requests);
            };
            serve_one(socket, &config, &captured, delay, &body)?;
            requests = requests.saturating_add(1);
        }
        Ok(requests)
    });
    Ok(MockReceiver {
        origin,
        stop,
        thread,
        recorded,
    })
}

fn accept_connection(
    listener: &std::net::TcpListener,
    stopped: &std::sync::atomic::AtomicBool,
) -> Result<Option<std::net::TcpStream>, String> {
    for _ in 0..MAX_ACCEPT_POLLS {
        if stopped.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(None);
        }
        match listener.accept() {
            Ok((socket, _)) => return Ok(Some(socket)),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(ACCEPT_POLL_MS));
            }
            Err(error) => return Err(format!("TLS accept failed: {error}")),
        }
    }
    Err("fixture receiver timed out".into())
}

fn serve_one(
    socket: std::net::TcpStream,
    config: &std::sync::Arc<rustls::ServerConfig>,
    captured: &RecordedRequests,
    delay: std::time::Duration,
    body: &serde_json::Value,
) -> Result<(), String> {
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(SOCKET_IO_TIMEOUT_SECS)))
        .map_err(|error| format!("set read timeout: {error}"))?;
    socket
        .set_write_timeout(Some(std::time::Duration::from_secs(SOCKET_IO_TIMEOUT_SECS)))
        .map_err(|error| format!("set write timeout: {error}"))?;
    let connection =
        rustls::ServerConnection::new(config.clone()).map_err(|error| format!("TLS: {error}"))?;
    let mut stream = rustls::StreamOwned::new(connection, socket);
    let record = read_http_request(&mut stream)?;
    let mut entries = captured
        .lock()
        .map_err(|_| "recorded requests lock poisoned")?;
    if entries.len() < MAX_RECORDED_REQUESTS {
        entries.push(record);
    }
    drop(entries);
    let bytes = serde_json::to_vec(body).map_err(|error| format!("encode body: {error}"))?;
    write_delayed_reply(&mut stream, delay, &bytes);
    Ok(())
}

pub(in crate::jobrunner) fn read_http_request_bounded(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    max_header_lines: usize,
    fail_on_eof: bool,
) -> Result<(String, Vec<u8>), String> {
    let mut reader = std::io::BufReader::new(stream);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .map_err(|error| format!("read request line: {error}"))?;
    let mut line = String::new();
    let mut length = 0usize;
    for _ in 0..max_header_lines {
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| format!("read header: {error}"))?;
        if read == 0 {
            if fail_on_eof {
                return Err("request ended early".into());
            }
            break;
        }
        if line == "\r\n" {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value
                .trim()
                .parse::<usize>()
                .map_err(|error| format!("parse content-length: {error}"))?;
        }
    }
    let mut request_body = vec![0u8; length];
    reader
        .read_exact(&mut request_body)
        .map_err(|error| format!("read request body: {error}"))?;
    Ok((request_line, request_body))
}

fn read_http_request(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
) -> Result<(String, Vec<u8>), String> {
    read_http_request_bounded(stream, MAX_HEADER_LINES, true)
}

fn write_delayed_reply(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    delay: std::time::Duration,
    bytes: &[u8],
) {
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    // A deadline can close the socket before the headers or late body flush.
    // The client-side assertion covers the observed outcome.
    if stream.write_all(headers.as_bytes()).is_err() || stream.flush().is_err() {
        return;
    }
    std::thread::sleep(delay);
    if stream.write_all(bytes).is_err() || stream.flush().is_err() {}
}
