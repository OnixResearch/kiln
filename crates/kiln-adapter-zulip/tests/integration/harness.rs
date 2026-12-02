//! Shared loopback mock HTTP server, stub Kiln Fleet transport, and config builders.

use std::io::{Read as _, Write as _};

const MAX_MOCK_HEADERS: usize = 64;
const MAX_READ_ITERATIONS: usize = 256;

#[derive(Clone, Debug)]
pub(crate) struct RecordedRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: std::collections::BTreeMap<String, String>,
    pub(crate) body: String,
}

#[derive(Clone, Debug)]
pub(crate) struct MockResponse {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: String,
}

impl MockResponse {
    pub(crate) fn json(status: u16, value: &serde_json::Value) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "application/json".to_owned())],
            body: value.to_string(),
        }
    }

    pub(crate) fn raw(status: u16, body: impl Into<String>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".to_owned(), "text/plain".to_owned())],
            body: body.into(),
        }
    }

    pub(crate) fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
}

pub(crate) type HandlerFn = Box<dyn Fn(&RecordedRequest) -> MockResponse + Send + Sync>;

pub(crate) struct MockHttpServer {
    addr: String,
    requests: std::sync::Arc<std::sync::Mutex<Vec<RecordedRequest>>>,
    shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockHttpServer {
    pub(crate) fn start(handler: HandlerFn) -> Self {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|_| unreachable!());
        listener
            .set_nonblocking(true)
            .unwrap_or_else(|_| unreachable!());
        let addr = format!(
            "http://{}",
            listener.local_addr().unwrap_or_else(|_| unreachable!())
        );
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let shutdown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        let req_log = std::sync::Arc::clone(&requests);
        let stop = std::sync::Arc::clone(&shutdown);
        let handle = std::thread::spawn(move || serve_loop(&listener, &handler, &req_log, &stop));

        Self {
            addr,
            requests,
            shutdown,
            handle: Some(handle),
        }
    }

    pub(crate) fn url(&self) -> &str {
        &self.addr
    }

    pub(crate) fn recorded(&self) -> Vec<RecordedRequest> {
        self.requests.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        self.shutdown
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take()
            && let Err(err) = handle.join()
        {
            eprintln!("mock server thread panicked: {err:?}");
        }
    }
}

fn serve_loop(
    listener: &std::net::TcpListener,
    handler: &HandlerFn,
    req_log: &std::sync::Arc<std::sync::Mutex<Vec<RecordedRequest>>>,
    stop: &std::sync::Arc<std::sync::atomic::AtomicBool>,
) {
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                if stream.set_nonblocking(false).is_err()
                    || stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                        .is_err()
                {
                    continue;
                }
                if let Some(req) = read_http_request(&mut stream) {
                    if let Ok(mut guard) = req_log.lock() {
                        guard.push(req.clone());
                    }
                    let resp = handler(&req);
                    if let Err(err) = write_http_response(&mut stream, &resp) {
                        eprintln!("mock server write error: {err}");
                    }
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(_) => break,
        }
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Option<RecordedRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let mut header_end = None;
    let mut content_length: usize = 0;

    for _ in 0..MAX_READ_ITERATIONS {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
        if header_end.is_none()
            && let Some(pos) = find_subslice(&buf, b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let head_text = String::from_utf8_lossy(buf.get(..pos).unwrap_or(&[]));
            for line in head_text.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_length = v.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }
        if let Some(end) = header_end
            && buf.len() >= end.saturating_add(content_length)
        {
            break;
        }
    }

    parse_recorded_request(&buf, header_end?, content_length)
}

fn parse_recorded_request(
    buf: &[u8],
    end: usize,
    content_length: usize,
) -> Option<RecordedRequest> {
    let head = String::from_utf8_lossy(buf.get(..end).unwrap_or(&[]));
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let mut headers = std::collections::BTreeMap::new();
    for line in lines {
        if headers.len() >= MAX_MOCK_HEADERS {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let body_slice = buf
        .get(end..end.saturating_add(content_length).min(buf.len()))
        .unwrap_or(&[]);
    let body = String::from_utf8_lossy(body_slice).into_owned();
    Some(RecordedRequest {
        method,
        path,
        headers,
        body,
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn write_http_response(
    stream: &mut std::net::TcpStream,
    resp: &MockResponse,
) -> std::io::Result<()> {
    let reason = match resp.status {
        200 => "OK",
        201 => "Created",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        410 => "Gone",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut out = format!(
        "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        resp.status,
        resp.body.len()
    );
    for (k, v) in &resp.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    stream.write_all(out.as_bytes())?;
    stream.write_all(resp.body.as_bytes())?;
    stream.flush()
}
