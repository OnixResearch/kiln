use std::io::Read as _;

struct ServiceGuard(std::process::Child);

impl Drop for ServiceGuard {
    fn drop(&mut self) {
        if let Err(err) = self.0.kill() {
            drop(err);
        }
        if let Err(err) = self.0.wait() {
            drop(err);
        }
    }
}

fn spawn_and_wait_ready(
    dir: &std::path::Path,
    profile_path: &std::path::Path,
    access_path: &std::path::Path,
    runbooks_path: &std::path::Path,
    impl_db: &std::path::Path,
) -> super::super::kit::TestResult<ServiceGuard> {
    let notify_path = dir.join("notify.sock");
    let receiver = std::os::unix::net::UnixDatagram::bind(&notify_path)?;
    receiver.set_read_timeout(Some(std::time::Duration::from_secs(8)))?;
    let mut child = ServiceGuard(
        std::process::Command::new(env!("CARGO_BIN_EXE_kiln-web-service"))
            .args([
                "serve",
                "--profile",
                &profile_path.to_string_lossy(),
                "--access",
                &access_path.to_string_lossy(),
                "--runbooks",
                &runbooks_path.to_string_lossy(),
                "--implementation-work",
                &impl_db.to_string_lossy(),
            ])
            .env("NOTIFY_SOCKET", &notify_path)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()?,
    );
    let mut notification = [0_u8; 32];
    match receiver.recv(&mut notification) {
        Ok(count) => {
            assert_eq!(notification.get(..count), Some(b"READY=1".as_slice()));
            Ok(child)
        }
        Err(err) => {
            let exit = child.0.try_wait()?;
            let mut stderr = String::new();
            if let Some(mut pipe) = child.0.stderr.take()
                && pipe.read_to_string(&mut stderr).is_err()
            {}
            Err(format!("serve readiness failed: {err}; exit={exit:?}; stderr={stderr}").into())
        }
    }
}

fn fetch_and_check_served_rollup(
    addr: std::net::SocketAddr,
    run_id: &str,
) -> super::super::kit::TestResult {
    let ca_bytes = super::super::setup::tls_fixture_bytes("ca-cert.pem")?;
    let ca_cert = reqwest::Certificate::from_pem(&ca_bytes)?;
    let client = reqwest::blocking::Client::builder()
        .add_root_certificate(ca_cert)
        .https_only(true)
        .no_proxy()
        .resolve("localhost", addr)
        .build()?;
    let resp = client
        .get(format!(
            "https://localhost:{}/api/runbooks/dispatches/{run_id}/rollup",
            addr.port()
        ))
        .header("Authorization", format!("Bearer {}", "c".repeat(64)))
        .send()?;
    assert_eq!(resp.status().as_u16(), 200);
    let rollup: serde_json::Value = resp.json()?;

    for (path, expected) in [
        ("/targets/0/verification_receipt/state", "present"),
        (
            "/targets/0/verification_receipt/implementation_observation_status",
            "available",
        ),
        (
            "/targets/0/verification_receipt/implementation_verification/run_id",
            "verify-run-77",
        ),
        ("/targets/0/verification_receipt/outcome", "Unknown"),
        ("/targets/0/pull_request_state", "observed"),
        (
            "/targets/0/pull_requests/0/url",
            "https://github.com/onixresearch/kiln/pull/100",
        ),
        ("/targets/0/pull_requests/0/state", "open"),
    ] {
        assert_eq!(
            rollup.pointer(path).and_then(serde_json::Value::as_str),
            Some(expected)
        );
    }
    Ok(())
}

#[test]
fn served_rollup_enriches_with_read_only_implementation_work_outside_engine_lock()
-> super::super::kit::TestResult {
    let dir = tempfile::tempdir()?;
    let (p1, sha1) =
        super::super::setup::project_profile(dir.path(), "kiln", "onixresearch/kiln", 1)?;
    let service_profile = super::super::setup::make_service_profile(dir.path(), vec![p1])?;
    let impl_db = dir.path().join("implementation-work.sqlite");
    super::four::populate_impl_work_db(&impl_db, &sha1)?;

    let backends = std::sync::Arc::new(parking_lot::Mutex::new(std::collections::BTreeMap::new()));
    backends.lock().insert(
        "kiln".into(),
        super::super::kit::ProjectBackend {
            outcome: Some(kiln_ci_core::domain::Outcome::Success),
            should_fail_unknown: false,
            sequence: 0,
            plans: std::collections::BTreeMap::new(),
        },
    );
    let mut engine = super::super::setup::open_engine(service_profile.clone(), backends)?;
    let enroll = super::super::setup::post(
        &mut engine,
        "/api/projects",
        serde_json::json!({ "project_id": "kiln", "request_id": "enroll-kiln" }),
    )?;
    assert_eq!(enroll.status, 200);
    let registry = super::super::setup::make_registry(&[("onixresearch/kiln", "kiln")], Vec::new());
    engine.configure_runbooks(registry.clone())?;
    let disp = super::super::setup::post(
        &mut engine,
        "/api/runbooks/audit-rollup/dispatch",
        serde_json::json!({
            "request_id": "disp-serve-1",
            "target": "onixresearch/kiln@refs/heads/main",
            "params": {}
        }),
    )?;
    assert_eq!(disp.status, 201);
    let disp_val = super::super::setup::json_body(&disp)?;
    let run_id = super::super::setup::ptr_str(&disp_val, "/run_id")?.to_owned();
    drop(engine);

    let addr = service_profile.listen_address;
    let profile_path = dir.path().join("service.json");
    let access_path = dir.path().join("access.json");
    let runbooks_path = dir.path().join("runbooks.json");
    std::fs::write(&profile_path, serde_json::to_vec(&service_profile)?)?;
    std::fs::write(&runbooks_path, serde_json::to_vec(&registry)?)?;

    let child = spawn_and_wait_ready(
        dir.path(),
        &profile_path,
        &access_path,
        &runbooks_path,
        &impl_db,
    )?;
    fetch_and_check_served_rollup(addr, &run_id)?;
    drop(child);
    Ok(())
}
