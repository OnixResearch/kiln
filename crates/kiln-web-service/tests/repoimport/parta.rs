use std::io::BufRead as _;
use std::io::Read as _;
use std::io::Write as _;

pub type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const READY_POLL_ATTEMPTS: usize = 400;
const READY_POLL_SLEEP_MS: u64 = 25;
const CONNECT_TIMEOUT_MS: u64 = 100;
const HTTP_TIMEOUT_SECS: u64 = 4;
const MAX_HTTP_RESPONSE_BYTES: usize = 1_048_576;
const MAX_SSE_DATA_BYTES: usize = 65_536;
const SSE_POLL_SLEEP_MS: u64 = 10;

pub struct HttpReply {
    pub status: u16,
    pub body: Vec<u8>,
}

pub fn tls_fixture_bytes(name: &str) -> TestResult<Vec<u8>> {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or("workspace root not found")?;
    let path = workspace_root
        .join("fixtures")
        .join("http-observation")
        .join("tls")
        .join(name);
    Ok(std::fs::read(path)?)
}

pub fn free_addr() -> TestResult<std::net::SocketAddr> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?)
}

pub fn wait_ready(addr: std::net::SocketAddr) -> TestResult {
    let timeout = std::time::Duration::from_millis(CONNECT_TIMEOUT_MS);
    let pause = std::time::Duration::from_millis(READY_POLL_SLEEP_MS);
    for _ in 0..READY_POLL_ATTEMPTS {
        if std::net::TcpStream::connect_timeout(&addr, timeout).is_ok() {
            return Ok(());
        }
        std::thread::sleep(pause);
    }
    Err(format!("service at {addr} did not become ready").into())
}

pub fn tls_connect(
    addr: std::net::SocketAddr,
    timeout: std::time::Duration,
) -> TestResult<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>> {
    let ca_bytes = tls_fixture_bytes("ca-cert.pem")?;
    let mut roots = rustls::RootCertStore::empty();
    use rustls_pki_types::pem::PemObject as _;
    let certs = rustls_pki_types::CertificateDer::pem_slice_iter(&ca_bytes)
        .collect::<Result<Vec<_>, _>>()?;
    roots.add_parsable_certificates(certs);
    if let Err(provider) = rustls::crypto::ring::default_provider().install_default() {
        drop(provider);
    }
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost")?;
    let conn = rustls::ClientConnection::new(std::sync::Arc::new(tls), name)?;
    let sock = std::net::TcpStream::connect_timeout(&addr, timeout)?;
    sock.set_read_timeout(Some(timeout))?;
    sock.set_write_timeout(Some(timeout))?;
    let mut stream = rustls::StreamOwned::new(conn, sock);
    stream.conn.complete_io(&mut stream.sock)?;
    Ok(stream)
}

fn build_http_request(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    token: Option<&str>,
    body_len: usize,
) -> String {
    let mut req = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost:{}\r\n",
        addr.port()
    );
    if let Some(tok) = token {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if method == "POST" {
        req.push_str(&format!(
            "Origin: https://localhost:{}\r\nContent-Type: application/json\r\nContent-Length: {body_len}\r\n",
            addr.port()
        ));
    }
    req.push_str("Connection: close\r\n\r\n");
    req
}

fn parse_http_reply(raw: &[u8]) -> TestResult<HttpReply> {
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("missing header terminator")?;
    let head = std::str::from_utf8(raw.get(..split).ok_or("header slice invalid")?)?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or("missing status")?
        .parse()?;
    Ok(HttpReply {
        status,
        body: raw
            .get(split.saturating_add(4)..)
            .ok_or("body slice invalid")?
            .to_vec(),
    })
}

pub fn http_raw(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    token: Option<&str>,
    body: &[u8],
) -> TestResult<HttpReply> {
    let mut stream = tls_connect(addr, std::time::Duration::from_secs(HTTP_TIMEOUT_SECS))?;
    let req = build_http_request(addr, method, target, token, body.len());
    stream.write_all(req.as_bytes())?;
    stream.write_all(body)?;
    stream.flush()?;

    let mut raw = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                if raw.len().saturating_add(count) > MAX_HTTP_RESPONSE_BYTES {
                    return Err("HTTP response exceeded test byte limit".into());
                }
                let slice = chunk.get(..count).ok_or("chunk slice invalid")?;
                raw.extend_from_slice(slice);
            }
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(err.into()),
        }
    }
    parse_http_reply(&raw)
}

pub fn http_json(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    token: &str,
    payload: Option<&serde_json::Value>,
) -> TestResult<(u16, serde_json::Value)> {
    let body = match payload {
        Some(val) => serde_json::to_vec(val)?,
        None => Vec::new(),
    };
    let reply = http_raw(addr, method, target, Some(token), &body)?;
    let parsed: serde_json::Value = serde_json::from_slice(&reply.body)?;
    Ok((reply.status, parsed))
}

struct SseState {
    event: String,
    data: String,
}

fn handle_sse_line(
    trimmed: &str,
    wanted_event: &str,
    state: &mut SseState,
) -> TestResult<Option<serde_json::Value>> {
    if trimmed.is_empty() {
        if state.event == wanted_event && !state.data.is_empty() {
            return Ok(Some(serde_json::from_str(&state.data)?));
        }
        state.event.clear();
        state.data.clear();
        return Ok(None);
    }
    if let Some(ev) = trimmed.strip_prefix("event:") {
        state.event = ev.trim().to_owned();
        return Ok(None);
    }
    if let Some(data) = trimmed.strip_prefix("data:") {
        let piece = data.trim();
        let next_len = state
            .data
            .len()
            .saturating_add(piece.len().saturating_add(1));
        if next_len > MAX_SSE_DATA_BYTES {
            return Err("SSE data exceeded test byte limit".into());
        }
        if !state.data.is_empty() {
            state.data.push('\n');
        }
        state.data.push_str(piece);
    }
    Ok(None)
}

pub fn read_sse_event(
    stream: &mut rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>,
    wanted_event: &str,
    max_attempts: u32,
) -> TestResult<serde_json::Value> {
    let mut reader = std::io::BufReader::new(stream);
    let mut state = SseState {
        event: String::new(),
        data: String::new(),
    };
    let pause = std::time::Duration::from_millis(SSE_POLL_SLEEP_MS);

    for _ in 0..max_attempts {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                if let Some(parsed) = handle_sse_line(trimmed, wanted_event, &mut state)? {
                    return Ok(parsed);
                }
            }
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                std::thread::sleep(pause);
            }
            Err(err) => return Err(err.into()),
        }
    }
    Err(format!("timed out waiting for SSE event `{wanted_event}`").into())
}
