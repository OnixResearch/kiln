const MAX_SLEEP_POLL_ATTEMPTS: usize = 1_000;
const MAX_RECORD_POLL_ATTEMPTS: usize = 500;
const MAX_PID_DEAD_ATTEMPTS: usize = 150;

#[derive(Clone, Debug)]
pub(crate) struct RecordedHoldRequest {
    pub(crate) at_ms: u64,
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) body: Option<serde_json::Value>,
}

pub(crate) struct FakeHoldClock {
    pub(crate) now_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
    pub(crate) sleeps: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl FakeHoldClock {
    pub(crate) fn new(t0: u64) -> Self {
        Self {
            now_ms: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(t0)),
            sleeps: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    pub(crate) fn handle(&self) -> Self {
        Self {
            now_ms: std::sync::Arc::clone(&self.now_ms),
            sleeps: std::sync::Arc::clone(&self.sleeps),
        }
    }

    pub(crate) fn wait_sleep_advance(&self) -> crate::support::harness::TestResult {
        let baseline = self.sleeps.load(std::sync::atomic::Ordering::SeqCst);
        for _ in 0..MAX_SLEEP_POLL_ATTEMPTS {
            if self.sleeps.load(std::sync::atomic::Ordering::SeqCst) > baseline {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err("timed out waiting for hold loop sleep tick".into())
    }
}

impl kiln_fleet::hold::HoldClock for FakeHoldClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn sleep_ms(&self, _ms: u64) {
        self.sleeps
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProxyMode {
    Forward,
    DropConnection,
    Return503,
    AdvanceClockOnRenew503(u64),
    AdvanceClockOnRenewDrop(u64),
}

pub(crate) type RecordedRequests = std::sync::Arc<std::sync::Mutex<Vec<RecordedHoldRequest>>>;

pub(crate) struct RecordingProxy {
    pub(crate) url: String,
    pub(crate) log: RecordedRequests,
    pub(crate) stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for RecordingProxy {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(handle) = self.handle.take()
            && handle.join().is_err()
        {
            // Worker thread panicked during teardown; nothing further to recover.
        }
    }
}

fn handle_proxy_stream(
    mut stream: std::net::TcpStream,
    service: &kiln_fleet::api::Service,
    clock_ms: &std::sync::atomic::AtomicU64,
    mode: &std::sync::Mutex<ProxyMode>,
    log: &std::sync::Mutex<Vec<RecordedHoldRequest>>,
) {
    if stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .is_err()
        || stream
            .set_write_timeout(Some(std::time::Duration::from_secs(2)))
            .is_err()
    {
        return;
    }
    let current_mode = mode
        .lock()
        .map(|guard| *guard)
        .unwrap_or(ProxyMode::Forward);
    if current_mode == ProxyMode::DropConnection {
        drop(stream);
        return;
    }
    let Ok(req) = kiln_fleet::http::read_request(&mut stream) else {
        return;
    };
    let body = if req.body.is_empty() {
        None
    } else {
        serde_json::from_slice::<serde_json::Value>(&req.body).ok()
    };
    let mut now_ms = clock_ms.load(std::sync::atomic::Ordering::SeqCst);
    if req.path.ends_with("/renew") {
        match current_mode {
            ProxyMode::AdvanceClockOnRenew503(advanced_ms)
            | ProxyMode::AdvanceClockOnRenewDrop(advanced_ms) => {
                clock_ms.store(advanced_ms, std::sync::atomic::Ordering::SeqCst);
                now_ms = advanced_ms;
            }
            ProxyMode::Forward | ProxyMode::DropConnection | ProxyMode::Return503 => {}
        }
    }
    if let Ok(mut guard) = log.lock() {
        guard.push(RecordedHoldRequest {
            at_ms: now_ms,
            method: req.method.clone(),
            path: req.path.clone(),
            body,
        });
    }
    write_proxy_reply(&mut stream, service, &req, current_mode, now_ms);
}

fn write_proxy_reply(
    stream: &mut std::net::TcpStream,
    service: &kiln_fleet::api::Service,
    req: &kiln_fleet::http::Request,
    current_mode: ProxyMode,
    now_ms: u64,
) {
    match current_mode {
        ProxyMode::AdvanceClockOnRenewDrop(_) if req.path.ends_with("/renew") => {}
        ProxyMode::Return503 | ProxyMode::AdvanceClockOnRenew503(_) => {
            let response =
                kiln_fleet::http::Response::error(503, "fleet_unavailable", "proxy simulated 503");
            if kiln_fleet::http::write_response(stream, &response).is_err() {}
        }
        ProxyMode::Forward | ProxyMode::DropConnection | ProxyMode::AdvanceClockOnRenewDrop(_) => {
            let response = service.route(crate::support::harness::COORDINATOR, req, now_ms);
            if kiln_fleet::http::write_response(stream, &response).is_err() {}
        }
    }
}

pub(crate) fn spawn_recording_proxy(
    service: std::sync::Arc<kiln_fleet::api::Service>,
    clock_ms: std::sync::Arc<std::sync::atomic::AtomicU64>,
    mode: std::sync::Arc<std::sync::Mutex<ProxyMode>>,
) -> crate::support::harness::TestResult<RecordingProxy> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let log_thread = std::sync::Arc::clone(&log);
    let stop_thread = std::sync::Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_thread.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    handle_proxy_stream(stream, &service, &clock_ms, &mode, &log_thread);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    Ok(RecordingProxy {
        url: format!("http://{addr}"),
        log,
        stop,
        handle: Some(handle),
    })
}

pub(crate) fn wait_for_recorded<F>(
    log: &RecordedRequests,
    predicate: F,
) -> crate::support::harness::TestResult
where
    F: Fn(&[RecordedHoldRequest]) -> bool,
{
    for _ in 0..MAX_RECORD_POLL_ATTEMPTS {
        if let Ok(guard) = log.lock()
            && predicate(&guard)
        {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err("timed out waiting for recorded hold request".into())
}

pub(crate) fn wait_for_path(path: &std::path::Path) -> crate::support::harness::TestResult {
    for _ in 0..MAX_RECORD_POLL_ATTEMPTS {
        if path.exists() {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("timed out waiting for {}", path.display()).into())
}

pub(crate) fn wait_for_pid_file(
    path: &std::path::Path,
) -> crate::support::harness::TestResult<i32> {
    for _ in 0..MAX_RECORD_POLL_ATTEMPTS {
        if let Ok(contents) = std::fs::read_to_string(path)
            && !contents.trim().is_empty()
        {
            return Ok(contents.trim().parse::<i32>()?);
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err(format!("timed out waiting for pid file {}", path.display()).into())
}

pub(crate) fn assert_pid_dead(raw_pid: i32) -> crate::support::harness::TestResult {
    let pid = nix::unistd::Pid::from_raw(raw_pid);
    for _ in 0..MAX_PID_DEAD_ATTEMPTS {
        if matches!(
            nix::sys::signal::kill(pid, None),
            Err(nix::errno::Errno::ESRCH)
        ) {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    Err(format!("process {raw_pid} is still alive").into())
}
