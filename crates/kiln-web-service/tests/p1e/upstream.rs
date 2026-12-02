use std::io::{Read, Write};

pub struct Service(pub std::process::Child);

impl Drop for Service {
    fn drop(&mut self) {
        let _killed = self.0.kill().is_ok();
        let _waited = self.0.wait().is_ok();
    }
}

pub struct MockFleet {
    pub addr: std::net::SocketAddr,
    pub snapshot_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub version: std::sync::Arc<std::sync::Mutex<String>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for MockFleet {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _joined = handle.join().is_ok();
        }
    }
}

struct MockFleetState {
    snapshot_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    version: std::sync::Arc<std::sync::Mutex<String>>,
    attempt_id: String,
    decision_id: String,
    session_id: String,
}

fn mock_fleet_body(path: &str, state: &MockFleetState) -> String {
    match path {
        "/v1/version" => {
            let version = state
                .version
                .lock()
                .map(|guard| guard.clone())
                .unwrap_or_default();
            format!("{{\"version\":\"{version}\"}}")
        }
        "/v1/health" => {
            state
                .snapshot_calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            "{\"api\":\"v1\",\"machine\":\"local\",\"version\":\"0.1.0\"}".to_owned()
        }
        "/v1/claims?include=foreign,expired" | "/v1/claims" => {
            "{\"claims\":[],\"foreign_claims\":[]}".to_owned()
        }
        "/v1/work" => "{\"ready_unclaimed\":0,\"ranked\":[],\"blocked\":[]}".to_owned(),
        "/v1/attempts" => "{\"attempts\":[]}".to_owned(),
        "/v1/decisions" => serde_json::json!({
            "decisions": [{
                "identity": state.decision_id,
                "session": state.session_id,
                "attempt": state.attempt_id,
                "question": "Approve workspace edit?",
                "raised_ms": 1_000,
                "answer": null,
                "closed_ms": null
            }]
        })
        .to_string(),
        "/v1/machines" => "{\"machines\":[]}".to_owned(),
        _ => "{\"error\":\"not_found\"}".to_owned(),
    }
}

fn serve_mock_connection(mut sock: std::net::TcpStream, state: &MockFleetState) {
    if sock.set_nonblocking(false).is_err() {
        return;
    }
    let mut buf = [0_u8; 2048];
    let n = sock.read(&mut buf).unwrap_or(0);
    let req = String::from_utf8_lossy(buf.get(..n).unwrap_or(&[]));
    let path = req
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let body = mock_fleet_body(path, state);
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    if sock.write_all(resp.as_bytes()).is_ok() {
        let _flushed = sock.flush().is_ok();
    }
}

impl MockFleet {
    pub fn start(decision_attempt: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let snapshot_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let version = std::sync::Arc::new(std::sync::Mutex::new("a".repeat(64)));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let state = MockFleetState {
            snapshot_calls: std::sync::Arc::clone(&snapshot_calls),
            version: std::sync::Arc::clone(&version),
            attempt_id: decision_attempt.to_owned(),
            decision_id: "e".repeat(64),
            session_id: "f".repeat(64),
        };
        let stop_flag = std::sync::Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                match listener.accept() {
                    Ok((sock, _)) => serve_mock_connection(sock, &state),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            addr,
            snapshot_calls,
            version,
            stop,
            handle: Some(handle),
        })
    }
}
