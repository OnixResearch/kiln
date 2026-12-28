//! The networked half of the lockstep contract fixture. No production client is implied.
use std::io::Write;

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

pub const HEADER_LIMIT: usize = 8 * 1024;
pub const READ_CHUNK: usize = 8192;
pub const TOKEN_LENGTH: usize = 64;

#[derive(Clone, Copy)]
pub struct Deadlines {
    pub connect: std::time::Duration,
    pub total: std::time::Duration,
    pub body_idle: std::time::Duration,
    pub max_reads: usize,
}

pub const SERVED_DEADLINES: Deadlines = Deadlines {
    connect: std::time::Duration::from_secs(3),
    total: std::time::Duration::from_secs(10),
    body_idle: std::time::Duration::from_secs(3),
    max_reads: 256,
};

pub const STUB_DEADLINES: Deadlines = Deadlines {
    connect: std::time::Duration::from_millis(400),
    total: std::time::Duration::from_millis(900),
    body_idle: std::time::Duration::from_millis(250),
    max_reads: 20,
};

pub struct RequestSpec<'a> {
    pub deadlines: Deadlines,
    pub addr: std::net::SocketAddr,
    pub method: &'a str,
    pub target: &'a str,
    pub token: &'a str,
    pub payload: Option<&'a serde_json::Value>,
}

pub struct ContractSpec<'a> {
    pub schema: &'a serde_json::Value,
    pub components: &'a serde_json::Value,
}

#[derive(Debug)]
pub struct Observed {
    pub class: &'static str,
    pub status: Option<u16>,
    pub body: Vec<u8>,
}

impl Observed {
    pub fn json(&self) -> crate::harness::TestResult<serde_json::Value> {
        Ok(serde_json::from_slice(&self.body)?)
    }

    pub fn assert_error(&self, class: &str, status: u16, code: &str) -> crate::harness::TestResult {
        assert_eq!(self.class, class, "{self:?}");
        assert_eq!(self.status, Some(status));
        assert_eq!(
            self.json()?.get("code").and_then(serde_json::Value::as_str),
            Some(code)
        );
        Ok(())
    }
}

fn transport_failure() -> Observed {
    Observed {
        class: "transport",
        status: None,
        body: Vec::new(),
    }
}

fn open_tls_stream(
    addr: std::net::SocketAddr,
    connect_timeout: std::time::Duration,
) -> Option<rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>> {
    let socket = std::net::TcpStream::connect_timeout(&addr, connect_timeout).ok()?;
    // Use the same committed fixture CA as the real service; never disable verification.
    let mut roots = rustls::RootCertStore::empty();
    use rustls_pki_types::pem::PemObject as _;
    let certs = rustls_pki_types::CertificateDer::pem_slice_iter(CA)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if roots.add_parsable_certificates(certs).0 == 0 {
        return None;
    }
    // Workspace feature unification enables more than one rustls provider;
    // select ring as the service and other TLS tests do.
    if rustls::crypto::ring::default_provider()
        .install_default()
        .is_err()
    {
        // Already installed in this test process.
    }
    let tls = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost").ok()?;
    let connection = rustls::ClientConnection::new(std::sync::Arc::new(tls), name).ok()?;
    let mut stream = rustls::StreamOwned::new(connection, socket);
    stream.sock.set_read_timeout(Some(connect_timeout)).ok()?;
    stream.sock.set_write_timeout(Some(connect_timeout)).ok()?;
    let _io_counts = stream.conn.complete_io(&mut stream.sock).ok()?;
    Some(stream)
}

fn send_http_request(
    stream: &mut rustls::StreamOwned<rustls::ClientConnection, std::net::TcpStream>,
    spec: &RequestSpec<'_>,
) -> Option<()> {
    let body = match spec.payload {
        Some(value) => serde_json::to_vec(value).ok()?,
        None => Vec::new(),
    };
    let head = format!(
        "{} {} HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {}\r\nOrigin: https://localhost:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        spec.method,
        spec.target,
        spec.addr.port(),
        spec.token,
        spec.addr.port(),
        body.len()
    );
    stream
        .sock
        .set_write_timeout(Some(spec.deadlines.body_idle))
        .ok()?;
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(&body).ok()?;
    stream.flush().ok()?;
    Some(())
}

// r[impl kiln.web.http_contract.client_bounds]
/// One TCP/TLS attempt, one HTTP request, one bounded incremental read for every status.
/// Reading to connection close (requested explicitly) also detects Content-Length that
/// understates the actual bytes; blindly trusting the header cannot do that.
pub fn request(spec: &RequestSpec<'_>, contract: &ContractSpec<'_>) -> Observed {
    let Some(mut stream) = open_tls_stream(spec.addr, spec.deadlines.connect) else {
        return transport_failure();
    };
    if send_http_request(&mut stream, spec).is_none() {
        return transport_failure();
    }
    let Some((bytes, end)) = super::partd::read_bounded_response(&mut stream, spec.deadlines)
    else {
        return transport_failure();
    };
    let Some(header_slice) = bytes.get(..end.saturating_sub(4)) else {
        return transport_failure();
    };
    let Some((status, content_length, is_chunked)) = super::partd::parse_headers(header_slice)
    else {
        return transport_failure();
    };
    let Some(raw) = bytes.get(end..) else {
        return transport_failure();
    };
    let response_body = if is_chunked {
        if content_length.is_some() {
            return transport_failure();
        }
        let Some(decoded) = super::partd::decode_chunked(raw) else {
            return transport_failure();
        };
        decoded
    } else {
        if content_length != Some(raw.len()) {
            return transport_failure();
        }
        raw.to_vec()
    };
    let class = crate::rules::classify(&crate::rules::ClassifyInput {
        status,
        body: &response_body,
        is_truncated: false,
        schema: contract.schema,
        components: contract.components,
    });
    Observed {
        class,
        status: Some(status),
        body: response_body,
    }
}
