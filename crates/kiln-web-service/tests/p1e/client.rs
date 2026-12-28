use std::io::{BufRead, Read, Write};

const CA: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/ca-cert.pem"
));
const MAX_SSE_LINES: usize = 512;
const MAX_SSE_EVENTS: usize = 64;

pub type TlsStream = rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>;

pub fn tls_connect(
    addr: std::net::SocketAddr,
    timeout: std::time::Duration,
) -> Result<TlsStream, Box<dyn std::error::Error>> {
    let mut roots = rustls::RootCertStore::empty();
    use rustls_pki_types::pem::PemObject as _;
    let certs =
        rustls_pki_types::CertificateDer::pem_slice_iter(CA).collect::<Result<Vec<_>, _>>()?;
    roots.add_parsable_certificates(certs);
    let _installed = rustls::crypto::ring::default_provider()
        .install_default()
        .is_ok();
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost")?;
    let conn = rustls::ClientConnection::new(std::sync::Arc::new(tls), name)?;
    let sock = std::net::TcpStream::connect_timeout(&addr, timeout)?;
    sock.set_read_timeout(Some(timeout))?;
    sock.set_write_timeout(Some(timeout))?;
    let mut stream = rustls::StreamOwned::new(conn, sock);
    let _io = stream.conn.complete_io(&mut stream.sock)?;
    Ok(stream)
}

pub fn http_json(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    token: &str,
    payload: Option<&serde_json::Value>,
) -> Result<(u16, serde_json::Value), Box<dyn std::error::Error>> {
    let mut stream = tls_connect(addr, std::time::Duration::from_secs(4))?;
    let body = payload
        .map(serde_json::to_vec)
        .transpose()?
        .unwrap_or_default();
    let req = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {token}\r\nOrigin: https://localhost:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        addr.port(),
        addr.port(),
        body.len()
    );
    stream.write_all(req.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()?;
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(slice) = chunk.get(..n) {
                    raw.extend_from_slice(slice);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(error) => return Err(error.into()),
        }
    }
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("missing header terminator")?;
    let head = std::str::from_utf8(raw.get(..split).ok_or("missing header bytes")?)?;
    let status: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or("missing status")?
        .parse()?;
    let parsed: serde_json::Value =
        serde_json::from_slice(raw.get(split + 4..).ok_or("missing body bytes")?)?;
    Ok((status, parsed))
}

struct SseAccumulator {
    seen: Vec<(String, serde_json::Value)>,
    current_event: String,
    current_data: String,
}

impl SseAccumulator {
    fn new() -> Self {
        Self {
            seen: Vec::with_capacity(MAX_SSE_EVENTS),
            current_event: String::new(),
            current_data: String::new(),
        }
    }

    fn push_line(
        &mut self,
        trimmed: &str,
        wanted_events: &[&str],
    ) -> Result<bool, Box<dyn std::error::Error>> {
        if trimmed.is_empty() {
            return self.flush_event(wanted_events);
        }
        if let Some(ev) = trimmed.strip_prefix("event:") {
            self.current_event = ev.trim().to_owned();
            return Ok(false);
        }
        if let Some(data) = trimmed.strip_prefix("data:") {
            if !self.current_data.is_empty() {
                self.current_data.push('\n');
            }
            self.current_data.push_str(data.trim_start());
        }
        Ok(false)
    }

    fn flush_event(&mut self, wanted_events: &[&str]) -> Result<bool, Box<dyn std::error::Error>> {
        if !self.current_event.is_empty()
            && !self.current_data.is_empty()
            && self.seen.len() < MAX_SSE_EVENTS
        {
            let parsed: serde_json::Value = serde_json::from_str(&self.current_data)?;
            self.seen.push((self.current_event.clone(), parsed));
        }
        self.current_event.clear();
        self.current_data.clear();
        let is_complete = wanted_events
            .iter()
            .all(|wanted| self.seen.iter().any(|(ev, _)| ev == wanted));
        Ok(is_complete)
    }
}

pub fn read_sse_until(
    reader: &mut std::io::BufReader<TlsStream>,
    wanted_events: &[&str],
) -> Result<Vec<(String, serde_json::Value)>, Box<dyn std::error::Error>> {
    let mut acc = SseAccumulator::new();
    for _ in 0..MAX_SSE_LINES {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if acc.push_line(trimmed, wanted_events)? {
            return Ok(acc.seen);
        }
    }
    Err(format!(
        "timed out waiting for SSE events {wanted_events:?}; got {:?}",
        acc.seen
    )
    .into())
}
