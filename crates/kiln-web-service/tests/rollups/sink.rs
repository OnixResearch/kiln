use std::io::BufRead as _;
use std::io::Write as _;

const MAX_WEBHOOK_HEADERS: usize = 64;
const MAX_CAPTURED_HOOKS: usize = 32;
const MAX_WEBHOOK_BODY_BYTES: usize = 65_536;
const ACCEPT_SLEEP_MS: u64 = 10;
const IO_TIMEOUT_SECS: u64 = 3;

#[derive(Clone, Debug)]
pub struct CapturedWebhook {
    pub headers: std::collections::BTreeMap<String, String>,
    pub body: serde_json::Value,
}

pub struct WebhookReceiver {
    pub port: u16,
    pub captured: std::sync::Arc<parking_lot::Mutex<Vec<CapturedWebhook>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl WebhookReceiver {
    pub fn stop_and_join(&mut self) -> super::kit::TestResult {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle
                .join()
                .map_err(|_| "webhook receiver thread panicked")?;
        }
        Ok(())
    }
}

impl Drop for WebhookReceiver {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {}
    }
}

pub struct HookSpec<'a> {
    pub id: &'a str,
    pub port: u16,
    pub is_on_success: bool,
    pub is_on_failure: bool,
    pub is_on_unknown: bool,
    pub bearer_secret_file: Option<std::path::PathBuf>,
    pub ca_path: std::path::PathBuf,
}

pub fn make_hook_profile(
    spec: HookSpec<'_>,
) -> super::kit::TestResult<kiln_web_service::runbooks::RunbookNotificationProfile> {
    Ok(kiln_web_service::runbooks::RunbookNotificationProfile {
        id: spec.id.into(),
        enabled: true,
        runbooks: vec!["audit-rollup".into()],
        on_success: spec.is_on_success,
        on_failure: spec.is_on_failure,
        on_unknown: spec.is_on_unknown,
        host: "localhost".into(),
        port: spec.port,
        path: "/summary".into(),
        addresses: vec!["127.0.0.1".parse()?],
        bearer_secret_file: spec.bearer_secret_file,
        ca_certificate_file: Some(spec.ca_path),
        allow_loopback: true,
        allow_private: false,
        timeout_ms: 5000,
        max_request_bytes: 65_536,
        max_response_bytes: 65_536,
        max_resolver_candidates: 4,
    })
}

fn capture_webhook_body<R: std::io::Read>(
    reader: &mut R,
    content_length: usize,
    headers: std::collections::BTreeMap<String, String>,
    captured: &std::sync::Arc<parking_lot::Mutex<Vec<CapturedWebhook>>>,
) {
    if content_length > MAX_WEBHOOK_BODY_BYTES {
        return;
    }
    let mut body_bytes = vec![0_u8; content_length];
    if reader.read_exact(&mut body_bytes).is_err() {
        return;
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(&body_bytes) else {
        return;
    };
    let mut guard = captured.lock();
    if guard.len() < MAX_CAPTURED_HOOKS {
        guard.push(CapturedWebhook { headers, body });
    }
}

fn handle_webhook_conn(
    stream: std::net::TcpStream,
    tls_cfg: &std::sync::Arc<rustls::ServerConfig>,
    captured: &std::sync::Arc<parking_lot::Mutex<Vec<CapturedWebhook>>>,
    status_line: &str,
) {
    let timeout = Some(std::time::Duration::from_secs(IO_TIMEOUT_SECS));
    if stream.set_read_timeout(timeout).is_err() || stream.set_write_timeout(timeout).is_err() {
        return;
    }
    let Ok(conn) = rustls::ServerConnection::new(std::sync::Arc::clone(tls_cfg)) else {
        return;
    };
    let mut tls = rustls::StreamOwned::new(conn, stream);
    let mut reader = std::io::BufReader::new(&mut tls);
    let mut headers = std::collections::BTreeMap::new();
    let mut content_length = 0_usize;
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    for _ in 0..MAX_WEBHOOK_HEADERS {
        line.clear();
        if reader.read_line(&mut line).is_err() || line == "\r\n" || line.is_empty() {
            break;
        }
        if let Some((key_raw, val_raw)) = line.split_once(':') {
            let key = key_raw.trim().to_ascii_lowercase();
            let val = val_raw.trim().to_owned();
            if key == "content-length"
                && let Ok(parsed) = val.parse()
            {
                content_length = parsed;
            }
            if headers.len() < MAX_WEBHOOK_HEADERS {
                headers.insert(key, val);
            }
        }
    }
    capture_webhook_body(&mut reader, content_length, headers, captured);
    let resp =
        format!("HTTP/1.1 {status_line}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}");
    if tls.write_all(resp.as_bytes()).is_err() {
        return;
    }
    if let Err(err) = tls.flush() {
        drop(err);
    }
}

pub fn start_tls_webhook_receiver(
    status_line: &'static str,
) -> super::kit::TestResult<WebhookReceiver> {
    if let Err(provider) = rustls::crypto::ring::default_provider().install_default() {
        drop(provider);
    }
    let cert_pem = super::setup::tls_fixture_bytes("cert.pem")?;
    let key_pem = super::setup::tls_fixture_bytes("key.pem")?;
    let certs: Vec<_> =
        rustls_pemfile::certs(&mut std::io::Cursor::new(cert_pem)).collect::<Result<_, _>>()?;
    let key = rustls_pemfile::private_key(&mut std::io::Cursor::new(key_pem))?
        .ok_or("missing TLS private key")?;
    let tls_cfg = std::sync::Arc::new(
        rustls::ServerConfig::builder_with_protocol_versions(&[&rustls::version::TLS13])
            .with_no_client_auth()
            .with_single_cert(certs, key)?,
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let captured = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
    let captured_ref = std::sync::Arc::clone(&captured);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_ref = std::sync::Arc::clone(&stop);
    let pause = std::time::Duration::from_millis(ACCEPT_SLEEP_MS);

    let handle = std::thread::spawn(move || {
        while !stop_ref.load(std::sync::atomic::Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, _)) => {
                    handle_webhook_conn(stream, &tls_cfg, &captured_ref, status_line);
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(pause);
                }
                Err(_) => break,
            }
        }
    });
    Ok(WebhookReceiver {
        port,
        captured,
        stop,
        handle: Some(handle),
    })
}
