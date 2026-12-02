use std::io::Read as _;
use std::io::Write as _;

const FLEET_ACCEPT_SLEEP_MS: u64 = 5;
const FLEET_OBSERVED_AT_MS: u64 = 1_700_000_000_000;

pub struct MockFleet {
    pub addr: std::net::SocketAddr,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockFleet {
    pub fn stop_and_join(&mut self) -> super::parta::TestResult {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take() {
            handle.join().map_err(|_| "mock fleet thread panicked")?;
        }
        Ok(())
    }
}

impl Drop for MockFleet {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {}
    }
}

fn repositories_payload(commit_a: &str, commit_b: &str) -> String {
    serde_json::json!({
        "schema": "kiln.fleet-repositories.v1",
        "observed_at_ms": FLEET_OBSERVED_AT_MS,
        "hosts": [
            {"machine": "britton-desktop", "health": "available", "error": null, "copy_count": 1},
            {"machine": "aspen3", "health": "available", "error": null, "copy_count": 1},
            {"machine": "aspen1", "health": "unavailable", "error": "host unreachable", "copy_count": 0}
        ],
        "copies": [
            {
                "machine": "britton-desktop",
                "path": "/home/brittonr/git/OnixResearch/kiln",
                "vcs": "jj",
                "head_commit": commit_a,
                "branch_or_bookmark": "main",
                "dirty": false,
                "ahead": 0,
                "behind": 0,
                "remotes": ["https://github.com/OnixResearch/kiln.git"],
                "cairn_count": 2,
                "observed_at_ms": FLEET_OBSERVED_AT_MS,
                "health": "available",
                "error": null
            },
            {
                "machine": "aspen3",
                "path": "/srv/git/kiln",
                "vcs": "git",
                "head_commit": commit_b,
                "branch_or_bookmark": "main",
                "dirty": true,
                "ahead": 1,
                "behind": 0,
                "remotes": ["rad:z3gqcJUoA1n9HaHKufZs5FCSGazv5"],
                "cairn_count": 1,
                "observed_at_ms": FLEET_OBSERVED_AT_MS,
                "health": "available",
                "error": null
            }
        ],
        "bounded": true,
        "truncated": false
    })
    .to_string()
}

fn fleet_response_body(path: &str, version_hex: &str, commit_a: &str, commit_b: &str) -> String {
    match path {
        "/v1/version" => serde_json::json!({"version": version_hex}).to_string(),
        "/v1/health" => {
            serde_json::json!({"api":"v1","machine":"britton-desktop","version":"0.1.0"})
                .to_string()
        }
        "/v1/claims?include=foreign,expired" | "/v1/claims" => {
            serde_json::json!({"claims":[],"foreign_claims":[]}).to_string()
        }
        "/v1/work" => serde_json::json!({"ready_unclaimed":0,"ranked":[],"blocked":[]}).to_string(),
        "/v1/attempts" => serde_json::json!({"attempts":[]}).to_string(),
        "/v1/decisions" => serde_json::json!({"decisions":[]}).to_string(),
        "/v1/machines" => serde_json::json!({"machines":[]}).to_string(),
        "/v1/repositories" => repositories_payload(commit_a, commit_b),
        _ => serde_json::json!({"error":"not_found"}).to_string(),
    }
}

fn handle_fleet_conn(
    mut sock: std::net::TcpStream,
    version_hex: &str,
    commit_a: &str,
    commit_b: &str,
) {
    if sock.set_nonblocking(false).is_err() {
        return;
    }
    let mut buf = [0_u8; 2048];
    let Ok(count) = sock.read(&mut buf) else {
        return;
    };
    let req = String::from_utf8_lossy(buf.get(..count).unwrap_or(&[]));
    let path = req
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let body = fleet_response_body(path, version_hex, commit_a, commit_b);
    let resp = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    if sock.write_all(resp.as_bytes()).is_err() {
        return;
    }
    if let Err(err) = sock.flush() {
        drop(err);
    }
}

pub fn start_mock_fleet(commit_a: String, commit_b: String) -> super::parta::TestResult<MockFleet> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let addr = listener.local_addr()?;
    listener.set_nonblocking(true)?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = std::sync::Arc::clone(&stop);
    let pause = std::time::Duration::from_millis(FLEET_ACCEPT_SLEEP_MS);

    let handle = std::thread::spawn(move || {
        let version_hex = "a".repeat(64);
        while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
            match listener.accept() {
                Ok((sock, _)) => handle_fleet_conn(sock, &version_hex, &commit_a, &commit_b),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(pause);
                }
                Err(_) => break,
            }
        }
    });

    Ok(MockFleet {
        addr,
        stop,
        handle: Some(handle),
    })
}
