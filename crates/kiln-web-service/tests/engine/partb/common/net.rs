use std::io::BufRead as _;
use std::io::Read as _;
use std::io::Write as _;

const CERT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/cert.pem"
));
const KEY: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/key.pem"
));
pub const CA: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/ca-cert.pem"
));

const ACCEPT_ATTEMPTS: usize = 2_000;
const ACCEPT_POLL_MS: u64 = 5;
const IO_TIMEOUT_SECS: u64 = 5;
const MAX_BODY_BYTES: usize = 65_536;
const MAX_HEADER_LINES: usize = 128;
const HEADER_LINE_CAPACITY: usize = 256;

pub type ReceiverGate = (
    std::sync::mpsc::SyncSender<()>,
    std::sync::mpsc::Receiver<()>,
);
pub type ReceiverHandle = std::thread::JoinHandle<crate::support::TestResult<serde_json::Value>>;

fn build_tls() -> crate::support::TestResult<std::sync::Arc<rustls::ServerConfig>> {
    match rustls::crypto::ring::default_provider().install_default() {
        Ok(()) | Err(_) => {}
    }
    let certificates = rustls_pemfile::certs(&mut std::io::Cursor::new(CERT))
        .collect::<Result<Vec<_>, _>>()
        .map_err(crate::support::err)?;
    let private_key = rustls_pemfile::private_key(&mut std::io::Cursor::new(KEY))
        .map_err(crate::support::err)?
        .ok_or_else(|| "TLS key missing".to_owned())?;
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certificates, private_key)
        .map_err(crate::support::err)?;
    Ok(std::sync::Arc::new(config))
}

fn accept_connection(
    listener: &std::net::TcpListener,
) -> crate::support::TestResult<std::net::TcpStream> {
    for _ in 0..ACCEPT_ATTEMPTS {
        match listener.accept() {
            Ok((socket, _)) => return Ok(socket),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(ACCEPT_POLL_MS));
            }
            Err(error) => return Err(format!("receiver accept: {error}")),
        }
    }
    Err("receiver accept timed out".to_owned())
}

fn parse_header_line(
    line: &str,
    length: &mut Option<usize>,
    idempotency_key: &mut Option<String>,
) -> crate::support::TestResult {
    let (name, value) = line
        .split_once(':')
        .ok_or_else(|| "HTTP header missing colon".to_owned())?;
    if name.eq_ignore_ascii_case("content-length") {
        *length = Some(value.trim().parse::<usize>().map_err(crate::support::err)?);
    }
    if name.eq_ignore_ascii_case("idempotency-key") {
        *idempotency_key = Some(value.trim().to_owned());
    }
    Ok(())
}

fn read_headers(
    reader: &mut std::io::BufReader<
        &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
    >,
) -> crate::support::TestResult<(usize, Option<String>)> {
    let mut line = String::with_capacity(HEADER_LINE_CAPACITY);
    reader.read_line(&mut line).map_err(crate::support::err)?;
    assert_eq!(line, "POST /completion HTTP/1.1\r\n");
    let mut length = None;
    let mut idempotency_key = None;
    for _ in 0..MAX_HEADER_LINES {
        line.clear();
        let read = reader.read_line(&mut line).map_err(crate::support::err)?;
        assert!(read > 0, "HTTP headers ended early");
        if line == "\r\n" {
            let size = length.ok_or_else(|| "HTTP content length missing".to_owned())?;
            return Ok((size, idempotency_key));
        }
        parse_header_line(&line, &mut length, &mut idempotency_key)?;
    }
    Err("HTTP headers exceeded limit".to_owned())
}

fn read_request_body(
    stream: &mut rustls::StreamOwned<rustls::ServerConnection, std::net::TcpStream>,
) -> crate::support::TestResult<serde_json::Value> {
    let mut reader = std::io::BufReader::new(stream);
    let (size, idempotency_key) = read_headers(&mut reader)?;
    assert!(size <= MAX_BODY_BYTES);
    let mut body = vec![0; size];
    reader.read_exact(&mut body).map_err(crate::support::err)?;
    let value: serde_json::Value = serde_json::from_slice(&body).map_err(crate::support::err)?;
    assert_eq!(
        value
            .pointer("/idempotency_key/native_id")
            .unwrap_or(&serde_json::Value::Null)
            .as_str(),
        idempotency_key.as_deref()
    );
    Ok(value)
}

fn serve_receiver(
    listener: &std::net::TcpListener,
    tls: std::sync::Arc<rustls::ServerConfig>,
    response_status: Option<u16>,
    gate: Option<ReceiverGate>,
) -> crate::support::TestResult<serde_json::Value> {
    let socket = accept_connection(listener)?;
    let timeout = std::time::Duration::from_secs(IO_TIMEOUT_SECS);
    socket
        .set_read_timeout(Some(timeout))
        .map_err(crate::support::err)?;
    socket
        .set_write_timeout(Some(timeout))
        .map_err(crate::support::err)?;
    let conn = rustls::ServerConnection::new(tls).map_err(crate::support::err)?;
    let mut stream = rustls::StreamOwned::new(conn, socket);
    let value = read_request_body(&mut stream)?;
    if let Some((arrived, release)) = gate {
        arrived.send(()).map_err(crate::support::err)?;
        release.recv_timeout(timeout).map_err(crate::support::err)?;
    }
    if let Some(status) = response_status {
        let reply = format!(
            "HTTP/1.1 {status} Receiver result\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(reply.as_bytes())
            .map_err(crate::support::err)?;
        stream.flush().map_err(crate::support::err)?;
    }
    Ok(value)
}

pub fn receiver(response_status: Option<u16>) -> crate::support::TestResult<(u16, ReceiverHandle)> {
    receiver_gated(response_status, None)
}

pub fn receiver_gated(
    response_status: Option<u16>,
    gate: Option<ReceiverGate>,
) -> crate::support::TestResult<(u16, ReceiverHandle)> {
    let tls = build_tls()?;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(crate::support::err)?;
    listener
        .set_nonblocking(true)
        .map_err(crate::support::err)?;
    let port = listener.local_addr().map_err(crate::support::err)?.port();
    let thread = std::thread::spawn(move || serve_receiver(&listener, tls, response_status, gate));
    Ok((port, thread))
}

pub fn join_receiver(handle: ReceiverHandle) -> crate::support::TestResult<serde_json::Value> {
    handle
        .join()
        .map_err(|_| "receiver thread panicked".to_owned())?
}

pub fn notification(
    root: &std::path::Path,
    port: u16,
) -> crate::support::TestResult<kiln_web_service::automation::NotificationProfile> {
    let ca = root.join("receiver-ca.pem");
    std::fs::write(&ca, CA).map_err(crate::support::err)?;
    serde_json::from_value(serde_json::json!({
        "id": "completion",
        "project_id": "fixture",
        "enabled": true,
        "on_success": true,
        "on_failure": true,
        "host": "localhost",
        "port": port,
        "path": "/completion",
        "addresses": ["127.0.0.1"],
        "bearer_secret_file": null,
        "ca_certificate_file": ca,
        "allow_loopback": true,
        "allow_private": false,
        "timeout_ms": 5000,
        "max_request_bytes": 65536,
        "max_response_bytes": 65536,
        "max_resolver_candidates": 4
    }))
    .map_err(crate::support::err)
}
