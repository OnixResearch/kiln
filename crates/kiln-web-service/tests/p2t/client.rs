use std::io::{Read, Write};

const CA: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/http-observation/tls/ca-cert.pem"
));
const MAX_READY_ATTEMPTS: usize = 400;
const MAX_RESPONSE_HEADERS: usize = 128;

pub struct Service(pub std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _killed = self.0.kill().is_ok();
        let _waited = self.0.wait().is_ok();
    }
}

pub struct HttpReply {
    pub status: u16,
    pub headers: std::collections::BTreeMap<String, String>,
    pub body: Vec<u8>,
}

pub struct HttpSpec<'a> {
    pub addr: std::net::SocketAddr,
    pub method: &'a str,
    pub target: &'a str,
    pub token: Option<&'a str>,
    pub extra_headers: &'a [(&'a str, &'a str)],
    pub body: &'a [u8],
}

pub fn free_addr() -> Result<std::net::SocketAddr, Box<dyn std::error::Error>> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?)
}

pub fn wait_ready(addr: std::net::SocketAddr) -> Result<(), Box<dyn std::error::Error>> {
    for _ in 0..MAX_READY_ATTEMPTS {
        if std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(100))
            .is_ok()
        {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    Err(format!("service at {addr} did not become ready").into())
}

fn tls_connect(
    addr: std::net::SocketAddr,
    timeout: std::time::Duration,
) -> Result<
    rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>,
    Box<dyn std::error::Error>,
> {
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

fn format_request(spec: &HttpSpec<'_>) -> String {
    let mut req = format!(
        "{} {} HTTP/1.1\r\nHost: localhost:{}\r\n",
        spec.method,
        spec.target,
        spec.addr.port()
    );
    if let Some(tok) = spec.token {
        req.push_str(&format!("Authorization: Bearer {tok}\r\n"));
    }
    if spec.method == "POST" {
        req.push_str(&format!(
            "Origin: https://localhost:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            spec.addr.port(),
            spec.body.len()
        ));
    }
    for (k, v) in spec.extra_headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    req
}

pub fn http_raw(spec: &HttpSpec<'_>) -> Result<HttpReply, Box<dyn std::error::Error>> {
    let mut stream = tls_connect(spec.addr, std::time::Duration::from_secs(4))?;
    let req = format_request(spec);
    stream.write_all(req.as_bytes())?;
    stream.write_all(spec.body)?;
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
    let mut lines = head.lines();
    let status: u16 = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .ok_or("missing status")?
        .parse()?;
    let mut headers = std::collections::BTreeMap::new();
    for line in lines {
        if headers.len() >= MAX_RESPONSE_HEADERS {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            let _prev = headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_owned());
        }
    }
    Ok(HttpReply {
        status,
        headers,
        body: raw.get(split + 4..).ok_or("missing body bytes")?.to_vec(),
    })
}

pub fn http_json(
    addr: std::net::SocketAddr,
    method: &str,
    target: &str,
    token: &str,
    payload: Option<&serde_json::Value>,
) -> Result<(u16, serde_json::Value), Box<dyn std::error::Error>> {
    let body = payload
        .map(serde_json::to_vec)
        .transpose()?
        .unwrap_or_default();
    let reply = http_raw(&HttpSpec {
        addr,
        method,
        target,
        token: Some(token),
        extra_headers: &[],
        body: &body,
    })?;
    let parsed: serde_json::Value = serde_json::from_slice(&reply.body)?;
    Ok((reply.status, parsed))
}
