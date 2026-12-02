const MAX_SCRIPTED_POLL_ATTEMPTS: usize = 500;

type ScriptedLog = std::sync::Arc<std::sync::Mutex<Vec<(String, Option<u64>)>>>;

fn handle_scripted_stream(
    mut stream: std::net::TcpStream,
    claim_id: &str,
    t0: u64,
    renew_count: &mut u64,
    log: &ScriptedLog,
) {
    let Ok(req) = kiln_fleet::http::read_request(&mut stream) else {
        return;
    };
    let body = serde_json::from_slice::<serde_json::Value>(&req.body).ok();
    let sent_fence = body
        .as_ref()
        .and_then(|value| value.get("fence"))
        .and_then(serde_json::Value::as_u64);
    let response = if req.path == "/v1/claims" {
        kiln_fleet::http::Response::new(
            201,
            serde_json::json!({
                "outcome": "granted",
                "claim": {
                    "identity": claim_id,
                    "fence": 1,
                    "granted_ms": t0,
                    "expires_ms": t0 + 180_000,
                }
            }),
        )
    } else if req.path.ends_with("/renew") {
        *renew_count += 1;
        let next_fence = *renew_count + 1;
        kiln_fleet::http::Response::new(
            200,
            serde_json::json!({
                "outcome": "renewed",
                "claim": {
                    "identity": claim_id,
                    "fence": next_fence,
                    "expires_ms": t0 + (*renew_count + 3) * 60_000,
                }
            }),
        )
    } else {
        kiln_fleet::http::Response::new(200, serde_json::json!({ "outcome": "released" }))
    };
    if kiln_fleet::http::write_response(&mut stream, &response).is_err() {
        return;
    }
    if let Ok(mut guard) = log.lock() {
        guard.push((req.path, sent_fence));
    }
}

fn spawn_scripted_coordinator(
    claim_id: String,
    t0: u64,
) -> crate::support::harness::TestResult<(
    std::net::SocketAddr,
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    ScriptedLog,
    std::thread::JoinHandle<()>,
)> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_thread = std::sync::Arc::clone(&stop);
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log_thread = std::sync::Arc::clone(&log);
    let handle = std::thread::spawn(move || {
        let mut renew_count: u64 = 0;
        while !stop_thread.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    handle_scripted_stream(stream, &claim_id, t0, &mut renew_count, &log_thread);
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    Ok((addr, stop, log, handle))
}

fn wait_scripted(log: &ScriptedLog, count: usize) -> crate::support::harness::TestResult {
    for _ in 0..MAX_SCRIPTED_POLL_ATTEMPTS {
        if let Ok(guard) = log.lock()
            && guard.len() >= count
        {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    Err("timed out waiting for scripted request".into())
}

pub(super) fn run_scripted_fence_bump(
    directory: &std::path::Path,
    t0: u64,
) -> crate::support::harness::TestResult {
    let stop_file = directory.join("stop-part-b");
    let claim_id = "a".repeat(64);
    let (addr, stop, log, server_handle) = spawn_scripted_coordinator(claim_id.clone(), t0)?;

    let clock_b = crate::support::relay::FakeHoldClock::new(t0);
    let client_b = kiln_fleet::client::ApiClient::new(&format!("http://{addr}"))?;
    let spec_b = kiln_fleet::hold::HoldSpec {
        scope: "OnixResearch/kiln docs".to_owned(),
        tool: "codex".to_owned(),
        session: "fence-bump".to_owned(),
        purpose: "track bumped fence".to_owned(),
        lease_minutes: 3,
        command: vec![
            "/bin/sh".to_owned(),
            "-c".to_owned(),
            "while [ ! -f \"$1\" ]; do sleep 0.02; done".to_owned(),
            "_".to_owned(),
            stop_file.to_string_lossy().into_owned(),
        ],
    };
    let clock_b_thread = clock_b.handle();
    let handle_b = std::thread::spawn(move || {
        let signals = kiln_fleet::hold::HoldSignals::new();
        kiln_fleet::hold::run_with(&client_b, &spec_b, &clock_b_thread, &signals)
    });

    wait_scripted(&log, 1)?;
    clock_b.wait_sleep_advance()?;
    clock_b
        .now_ms
        .store(t0 + 60_000, std::sync::atomic::Ordering::SeqCst);
    wait_scripted(&log, 2)?;
    clock_b.wait_sleep_advance()?;
    clock_b
        .now_ms
        .store(t0 + 120_000, std::sync::atomic::Ordering::SeqCst);
    wait_scripted(&log, 3)?;
    clock_b.wait_sleep_advance()?;
    std::fs::write(&stop_file, b"done")?;
    assert_eq!(handle_b.join().map_err(|_| "panic")?, 0);
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    server_handle
        .join()
        .map_err(|_| "scripted server panicked")?;

    let fences = log.lock().map_err(|_| "lock poisoned")?.clone();
    assert_eq!(
        fences,
        vec![
            ("/v1/claims".to_owned(), None),
            (format!("/v1/claims/{claim_id}/renew"), Some(1)),
            (format!("/v1/claims/{claim_id}/renew"), Some(2)),
            (format!("/v1/claims/{claim_id}/release"), Some(3)),
        ]
    );
    Ok(())
}
