use std::io::Read as _;
use std::io::Write as _;

pub const CA: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/ca-cert.pem"
));
pub const CERT: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/cert.pem"
));
pub const KEY: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/key.pem"
));

const MAX_HTTP_RESPONSE_BYTES: usize = 1_048_576;
const CONNECT_TIMEOUT_SECS: u64 = 3;
const IO_TIMEOUT_SECS: u64 = 5;
const READ_BUFFER_BYTES: usize = 4096;

pub struct Service(pub std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        match self.0.kill() {
            Ok(()) | Err(_) => {}
        }
        match self.0.wait() {
            Ok(_) | Err(_) => {}
        }
    }
}

fn connect_https(
    addr: std::net::SocketAddr,
) -> super::TestResult<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>> {
    match rustls::crypto::ring::default_provider().install_default() {
        Ok(()) | Err(_) => {}
    }
    let mut roots = rustls::RootCertStore::empty();
    use rustls_pki_types::pem::PemObject as _;
    let certs =
        rustls_pki_types::CertificateDer::pem_slice_iter(CA).collect::<Result<Vec<_>, _>>()?;
    assert!(roots.add_parsable_certificates(certs).0 > 0);
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost")?;
    let conn = rustls::ClientConnection::new(std::sync::Arc::new(tls), name)?;
    let sock = std::net::TcpStream::connect_timeout(
        &addr,
        std::time::Duration::from_secs(CONNECT_TIMEOUT_SECS),
    )?;
    sock.set_read_timeout(Some(std::time::Duration::from_secs(IO_TIMEOUT_SECS)))?;
    sock.set_write_timeout(Some(std::time::Duration::from_secs(IO_TIMEOUT_SECS)))?;
    Ok(rustls::StreamOwned::new(conn, sock))
}

fn read_response(
    stream: &mut rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>,
) -> super::TestResult<(u16, serde_json::Value)> {
    let mut bytes = Vec::with_capacity(READ_BUFFER_BYTES);
    let mut buf = [0_u8; READ_BUFFER_BYTES];
    while bytes.len() < MAX_HTTP_RESPONSE_BYTES {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                let remaining = MAX_HTTP_RESPONSE_BYTES.saturating_sub(bytes.len());
                let take = n.min(remaining);
                let chunk = buf.get(..take).ok_or("read slice out of bounds")?;
                bytes.extend_from_slice(chunk);
                if n > remaining {
                    return Err("http response exceeded maximum bytes".into());
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(err) => return Err(Box::new(err)),
        }
    }
    parse_response(&bytes)
}

fn parse_response(bytes: &[u8]) -> super::TestResult<(u16, serde_json::Value)> {
    let split = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("missing HTTP header terminator")?;
    let head_bytes = bytes.get(..split).ok_or("missing HTTP header slice")?;
    let head = std::str::from_utf8(head_bytes)?;
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or("missing HTTP status code")?;
    let body_bytes = bytes
        .get(split.saturating_add(4)..)
        .ok_or("missing HTTP body slice")?;
    let body: serde_json::Value = serde_json::from_slice(body_bytes)?;
    Ok((status, body))
}

pub fn http_get(
    addr: std::net::SocketAddr,
    target: &str,
    token: &str,
) -> super::TestResult<(u16, serde_json::Value)> {
    let mut stream = connect_https(addr)?;
    let req = format!(
        "GET {target} HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    stream.write_all(req.as_bytes())?;
    stream.flush()?;
    read_response(&mut stream)
}

pub fn http_post(
    addr: std::net::SocketAddr,
    target: &str,
    token: &str,
    payload: &serde_json::Value,
) -> super::TestResult<(u16, serde_json::Value)> {
    let mut stream = connect_https(addr)?;
    let body = serde_json::to_vec(payload)?;
    let req = format!(
        "POST {target} HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {token}\r\nOrigin: https://localhost:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        addr.port(),
        addr.port(),
        body.len()
    );
    stream.write_all(req.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;
    read_response(&mut stream)
}
