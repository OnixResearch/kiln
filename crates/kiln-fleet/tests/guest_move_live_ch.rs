#![cfg(unix)]

use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use kiln_core::fleet::guest_move::{
    DestinationAdmission, DestinationPlacementGrant, GuestCompatibilityProfile, GuestMoveEffect,
    GuestMoveOutcome, GuestMovePlan, GuestMoveReconcileObservation, GuestMoveRequest,
    GuestMoveSource, GuestMoveStepKind, GuestMoveStepStatus, GuestMoveSubmit, GuestRunState,
    GuestSourceKind, ReconnectConfirmation,
};
use kiln_core::implementation::Enrollment;
use kiln_core::types::ContentId;
use kiln_fleet::api::Service;
use kiln_fleet::config::FleetConfig;
use kiln_fleet::guest_move::{
    CloudHypervisorEndpoint, CloudHypervisorGuestMoveProvider, GuestMoveProvider,
    ProviderStepReply, UnavailableGuestMoveProvider, guest_move_status, preview_with_provider,
    submit_with_provider,
};
use kiln_implementer::Implementer;

const MAX_MOCK_REQUEST_BYTES: usize = 64 * 1_024;
const MOCK_ACCEPT_POLL_INTERVAL: Duration = Duration::from_millis(5);
const MOCK_CONN_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Eq, PartialEq)]
struct RecordedRequest {
    method: String,
    path: String,
    body: Vec<u8>,
}

struct MockChServer {
    socket_path: PathBuf,
    recorded: Arc<Mutex<Vec<RecordedRequest>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockChServer {
    fn start(dir: &Path, name: &str, fail_restore: bool) -> Result<Self, String> {
        let socket_path = dir.join(format!("{name}.sock"));
        let listener = UnixListener::bind(&socket_path).map_err(|e| {
            format!(
                "cannot bind mock CH unix socket {}: {e}",
                socket_path.display()
            )
        })?;
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("cannot set mock CH listener nonblocking: {e}"))?;

        let recorded = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let recorded_bg = Arc::clone(&recorded);
        let shutdown_bg = Arc::clone(&shutdown);

        let handle = thread::spawn(move || {
            while !shutdown_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = handle_mock_connection(stream, &recorded_bg, fail_restore);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(MOCK_ACCEPT_POLL_INTERVAL);
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            socket_path,
            recorded,
            shutdown,
            handle: Some(handle),
        })
    }

    fn requests(&self) -> Result<Vec<RecordedRequest>, String> {
        let guard = self
            .recorded
            .lock()
            .map_err(|_| "mock CH server log lock poisoned".to_owned())?;
        Ok(guard.clone())
    }

    fn paths(&self) -> Result<Vec<(String, String)>, String> {
        Ok(self
            .requests()?
            .into_iter()
            .map(|req| (req.method, req.path))
            .collect())
    }
}

impl Drop for MockChServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|pos| pos.saturating_add(4))
}

fn handle_mock_connection(
    mut stream: UnixStream,
    recorded: &Arc<Mutex<Vec<RecordedRequest>>>,
    fail_restore: bool,
) -> Result<(), String> {
    stream
        .set_nonblocking(false)
        .map_err(|e| format!("set blocking failed: {e}"))?;
    stream
        .set_read_timeout(Some(MOCK_CONN_TIMEOUT))
        .map_err(|e| format!("set read timeout failed: {e}"))?;
    stream
        .set_write_timeout(Some(MOCK_CONN_TIMEOUT))
        .map_err(|e| format!("set write timeout failed: {e}"))?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4_096];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;

    loop {
        if let Some(end) = header_end {
            if raw.len() >= end.saturating_add(content_length) {
                break;
            }
        }
        let n = stream
            .read(&mut chunk)
            .map_err(|e| format!("mock CH read error: {e}"))?;
        if n == 0 {
            break;
        }
        let received = chunk
            .get(..n)
            .ok_or_else(|| "mock CH read slice bounds error".to_owned())?;
        raw.extend_from_slice(received);
        if raw.len() > MAX_MOCK_REQUEST_BYTES {
            let _ = stream.write_all(
                b"HTTP/1.1 413 Payload Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
            return Ok(());
        }
        if header_end.is_none() {
            if let Some(end) = find_header_end(&raw) {
                let header_bytes = raw
                    .get(..end)
                    .ok_or_else(|| "mock CH header slice bounds error".to_owned())?;
                let header_str = std::str::from_utf8(header_bytes)
                    .map_err(|_| "mock CH request headers not UTF-8".to_owned())?;
                for line in header_str.split("\r\n").skip(1) {
                    if let Some((name, val)) = line.split_once(':') {
                        if name.trim().eq_ignore_ascii_case("content-length") {
                            content_length = val.trim().parse::<usize>().unwrap_or(0);
                        }
                    }
                }
                header_end = Some(end);
            }
        }
    }

    let end = header_end.ok_or_else(|| "mock CH incomplete headers".to_owned())?;
    let header_bytes = raw
        .get(..end)
        .ok_or_else(|| "mock CH header bounds error".to_owned())?;
    let header_str = std::str::from_utf8(header_bytes)
        .map_err(|_| "mock CH request headers not UTF-8".to_owned())?;
    let request_line = header_str
        .split("\r\n")
        .next()
        .ok_or_else(|| "mock CH missing request line".to_owned())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "mock CH missing HTTP method".to_owned())?
        .to_owned();
    let path = parts
        .next()
        .ok_or_else(|| "mock CH missing HTTP path".to_owned())?
        .to_owned();
    let body_full = raw.get(end..).unwrap_or(&[]);
    let body = body_full
        .get(..content_length.min(body_full.len()))
        .unwrap_or(&[])
        .to_vec();

    if let Ok(mut guard) = recorded.lock() {
        guard.push(RecordedRequest {
            method: method.clone(),
            path: path.clone(),
            body: body.clone(),
        });
    }

    let response: Vec<u8> = match (method.as_str(), path.as_str()) {
        ("PUT", "/api/v1/vm.pause")
        | ("PUT", "/api/v1/vm.resume")
        | ("PUT", "/api/v1/vm.shutdown") => {
            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        }
        ("PUT", "/api/v1/vm.snapshot") => {
            let parsed: serde_json::Value = serde_json::from_slice(&body)
                .map_err(|e| format!("mock CH vm.snapshot invalid json: {e}"))?;
            let url = parsed
                .get("destination_url")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| "mock CH vm.snapshot missing destination_url".to_owned())?;
            let dir_str = url
                .strip_prefix("file://")
                .ok_or_else(|| format!("mock CH destination_url missing file:// prefix: {url}"))?;
            let snap_dir = Path::new(dir_str);
            fs::create_dir_all(snap_dir).map_err(|e| format!("mock CH mkdir snapshot dir: {e}"))?;
            fs::write(
                snap_dir.join("config.json"),
                br#"{"cpus":{"boot_vcpus":2},"memory":{"size":1073741824}}"#,
            )
            .map_err(|e| format!("mock CH write config.json: {e}"))?;
            fs::write(
                snap_dir.join("state.json"),
                br#"{"vm_state":"Paused","version":"v54.0"}"#,
            )
            .map_err(|e| format!("mock CH write state.json: {e}"))?;
            let mem_bytes: Vec<u8> = (0..4_096u32).map(|i| (i % 251) as u8).collect();
            fs::write(snap_dir.join("memory-ranges"), &mem_bytes)
                .map_err(|e| format!("mock CH write memory-ranges: {e}"))?;
            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        }
        ("PUT", "/api/v1/vm.restore") => {
            if fail_restore {
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 14\r\nConnection: close\r\n\r\nrestore failed".to_vec()
            } else {
                let parsed: serde_json::Value = serde_json::from_slice(&body)
                    .map_err(|e| format!("mock CH vm.restore invalid json: {e}"))?;
                let url = parsed
                    .get("source_url")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "mock CH vm.restore missing source_url".to_owned())?;
                let dir_str = url
                    .strip_prefix("file://")
                    .ok_or_else(|| format!("mock CH source_url missing file:// prefix: {url}"))?;
                let snap_dir = Path::new(dir_str);
                if snap_dir.join("config.json").is_file()
                    && snap_dir.join("state.json").is_file()
                    && snap_dir.join("memory-ranges").is_file()
                {
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec()
                } else {
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 17\r\nConnection: close\r\n\r\nmissing snapshots".to_vec()
                }
            }
        }
        ("GET", "/api/v1/vm.info") => {
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 19\r\nConnection: close\r\n\r\n{\"state\":\"Running\"}".to_vec()
        }
        _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found"
            .to_vec(),
    };

    stream
        .write_all(&response)
        .map_err(|e| format!("mock CH write reply failed: {e}"))?;
    let _ = stream.flush();
    Ok(())
}

fn id(ch: char) -> Result<ContentId, String> {
    ContentId::from_blake3_hex(ch.to_string().repeat(64)).map_err(|e| format!("{e:?}"))
}

fn test_profile() -> Result<GuestCompatibilityProfile, String> {
    Ok(GuestCompatibilityProfile {
        vmm_version: "v54.0".into(),
        vmm_binary: id('1')?,
        kernel: id('2')?,
        initrd: id('3')?,
        cpu_profile: id('4')?,
        memory_backing: id('5')?,
        devices: id('6')?,
        vcpus: 2,
        memory_mib: 1024,
    })
}

fn test_source(req: &GuestMoveRequest, source_host: &str) -> Result<GuestMoveSource, String> {
    Ok(GuestMoveSource {
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        vm: id('e')?,
        work: id('d')?,
        work_revision: 1,
        fence: req.fence,
        placement_version: req.placement_version,
        source_host: source_host.to_owned(),
        kind: GuestSourceKind::Guest,
        state: GuestRunState::Running,
        unresolved_prior_move: false,
        profile: test_profile()?,
    })
}

fn make_service(dir: &Path) -> Result<Service, String> {
    let enrollment = Enrollment {
        repositories: BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = dir.join("enrollment.json");
    fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let inventory_path = dir.join("inventory.json");
    fs::write(&inventory_path, br#"{"machines":[]}"#).map_err(|e| e.to_string())?;
    let db_path = dir.join("implementer.sqlite");
    let config_value = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "src-host",
        "listen": ["127.0.0.1:8095"],
        "peers": { "dst-host.local.": "dst-host" },
        "operators": ["src-host"],
        "tailscale": dir.join("tailscale"),
        "implementer": {
            "database": db_path,
            "enrollment": enrollment_path,
        },
        "inventory": inventory_path,
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "src-host",
    });
    let config: FleetConfig = serde_json::from_value(config_value).map_err(|e| e.to_string())?;
    Service::new(config)
}

#[test]
fn live_ch_provider_executes_full_seven_step_migration_over_unix_sockets() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let service = make_service(dir.path())?;
    let mut store = service.store.open(&Default::default())?;

    let src_snap = dir.path().join("snap-src");
    let dst_snap = dir.path().join("snap-dst");
    fs::create_dir_all(&src_snap).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dst_snap).map_err(|e| e.to_string())?;

    let src_server = MockChServer::start(dir.path(), "ch-src", false)?;
    let dst_server = MockChServer::start(dir.path(), "ch-dst", false)?;

    let req = GuestMoveRequest {
        attempt: id('a')?,
        session: id('b')?,
        fence: 5,
        placement_version: 1,
        destination: "dst-host".into(),
    };
    let source = test_source(&req, "src-host")?;

    let mut provider = CloudHypervisorGuestMoveProvider::new([
        CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: src_server.socket_path.clone(),
            snapshot_dir: src_snap.clone(),
            max_slots: 4,
        },
        CloudHypervisorEndpoint {
            machine: "dst-host".into(),
            api_socket: dst_server.socket_path.clone(),
            snapshot_dir: dst_snap.clone(),
            max_slots: 4,
        },
    ])?
    .with_source(source);

    let plan = preview_with_provider(&service, &mut store, req.clone(), 10_000, &provider)?;
    let submit = GuestMoveSubmit {
        plan: plan.identity.clone(),
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        fence: req.fence,
        placement_version: req.placement_version,
        destination: req.destination.clone(),
    };

    let status = submit_with_provider(&service, &mut store, submit, 10_001, &mut provider)?;
    assert_eq!(status.outcome, GuestMoveOutcome::Completed);
    assert!(status.source_retired);
    for step in &status.steps {
        assert_eq!(
            step.status,
            GuestMoveStepStatus::Observed,
            "step {:?} was not observed",
            step.kind
        );
    }

    assert_eq!(
        src_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.pause".into()),
            ("PUT".into(), "/api/v1/vm.snapshot".into()),
            ("PUT".into(), "/api/v1/vm.shutdown".into()),
        ]
    );
    assert_eq!(
        dst_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.restore".into()),
            ("PUT".into(), "/api/v1/vm.resume".into()),
        ]
    );

    // Destination snapshot exists with full files; source snapshot was retired and cleaned up.
    let dst_move_dir = dst_snap.join(plan.identity.as_str());
    assert!(dst_move_dir.join("config.json").is_file());
    assert!(dst_move_dir.join("state.json").is_file());
    assert!(dst_move_dir.join("memory-ranges").is_file());
    assert!(!src_snap.join(plan.identity.as_str()).exists());

    let persisted = guest_move_status(&service, &plan.identity)?;
    assert_eq!(persisted.outcome, GuestMoveOutcome::Completed);
    assert!(persisted.source_retired);
    Ok(())
}

#[test]
fn live_ch_provider_rolls_back_source_when_destination_restore_returns_500() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let service = make_service(dir.path())?;
    let mut store = service.store.open(&Default::default())?;

    let src_snap = dir.path().join("snap-src");
    let dst_snap = dir.path().join("snap-dst");
    fs::create_dir_all(&src_snap).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dst_snap).map_err(|e| e.to_string())?;

    let src_server = MockChServer::start(dir.path(), "ch-src-500", false)?;
    let dst_server = MockChServer::start(dir.path(), "ch-dst-500", true)?;

    let req = GuestMoveRequest {
        attempt: id('c')?,
        session: id('d')?,
        fence: 9,
        placement_version: 2,
        destination: "dst-host".into(),
    };
    let source = test_source(&req, "src-host")?;

    let mut provider = CloudHypervisorGuestMoveProvider::new([
        CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: src_server.socket_path.clone(),
            snapshot_dir: src_snap,
            max_slots: 4,
        },
        CloudHypervisorEndpoint {
            machine: "dst-host".into(),
            api_socket: dst_server.socket_path.clone(),
            snapshot_dir: dst_snap,
            max_slots: 4,
        },
    ])?
    .with_source(source);

    let plan = preview_with_provider(&service, &mut store, req.clone(), 20_000, &provider)?;
    let submit = GuestMoveSubmit {
        plan: plan.identity.clone(),
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        fence: req.fence,
        placement_version: req.placement_version,
        destination: req.destination.clone(),
    };

    let status = submit_with_provider(&service, &mut store, submit, 20_001, &mut provider)?;
    assert_eq!(status.outcome, GuestMoveOutcome::RestoreFailedPaused);
    assert!(!status.source_retired);

    let restore_step = status
        .steps
        .get(GuestMoveStepKind::Restore.index())
        .ok_or_else(|| "missing restore step".to_owned())?;
    assert_eq!(restore_step.status, GuestMoveStepStatus::Failed);
    let diag = restore_step
        .diagnostic
        .as_deref()
        .ok_or_else(|| "missing restore failure diagnostic".to_owned())?;
    assert!(diag.contains("500"), "unexpected diagnostic: {diag}");

    // Source must receive vm.resume rollback and NEVER vm.shutdown.
    assert_eq!(
        src_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.pause".into()),
            ("PUT".into(), "/api/v1/vm.snapshot".into()),
            ("PUT".into(), "/api/v1/vm.resume".into()),
        ]
    );
    // Destination attempted vm.restore (500) and never called vm.resume.
    assert_eq!(
        dst_server.paths()?,
        vec![("PUT".into(), "/api/v1/vm.restore".into())]
    );

    let persisted = guest_move_status(&service, &plan.identity)?;
    assert_eq!(persisted.outcome, GuestMoveOutcome::RestoreFailedPaused);
    assert!(!persisted.source_retired);
    Ok(())
}

struct TamperingProvider {
    inner: CloudHypervisorGuestMoveProvider,
    source_snapshot_root: PathBuf,
}

impl GuestMoveProvider for TamperingProvider {
    fn check_available(&self) -> Result<(), String> {
        self.inner.check_available()
    }

    fn resolve_source(
        &self,
        store: &mut Implementer,
        request: &GuestMoveRequest,
        now_ms: u64,
    ) -> Result<GuestMoveSource, String> {
        self.inner.resolve_source(store, request, now_ms)
    }

    fn admit_destination(
        &self,
        service: &Service,
        destination: &str,
        profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String> {
        self.inner.admit_destination(service, destination, profile)
    }

    fn grant_destination_placement(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<DestinationPlacementGrant>, String> {
        self.inner.grant_destination_placement(plan)
    }

    fn fence_source_resources(
        &mut self,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        self.inner.fence_source_resources(plan, grant)
    }

    fn pause_source(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        self.inner.pause_source(effect, plan)
    }

    fn capture_checkpoint(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        let reply = self.inner.capture_checkpoint(effect, plan)?;
        // Tamper with snapshot artifact bytes after digest was sealed!
        let mem_file = self
            .source_snapshot_root
            .join(plan.identity.as_str())
            .join("memory-ranges");
        let mut bytes = fs::read(&mem_file).map_err(|e| e.to_string())?;
        if let Some(first) = bytes.first_mut() {
            *first ^= 0xFF;
        }
        fs::write(&mem_file, &bytes).map_err(|e| e.to_string())?;
        Ok(reply)
    }

    fn transfer_checkpoint(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        checkpoint: &ContentId,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        self.inner.transfer_checkpoint(effect, plan, checkpoint)
    }

    fn restore_destination(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        self.inner.restore_destination(effect, plan, grant)
    }

    fn reconnect_restored_guest(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<ProviderStepReply<ReconnectConfirmation>, String> {
        self.inner.reconnect_restored_guest(effect, plan, grant)
    }

    fn retire_source(
        &mut self,
        effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
        reconnect: &ReconnectConfirmation,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        self.inner.retire_source(effect, plan, grant, reconnect)
    }

    fn reconcile_native_step(
        &self,
        plan: &GuestMovePlan,
        step: GuestMoveStepKind,
    ) -> Result<GuestMoveReconcileObservation, String> {
        self.inner.reconcile_native_step(plan, step)
    }

    fn rollback_source(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<ProviderStepReply<ContentId>, String> {
        self.inner.rollback_source(plan)
    }
}

#[test]
fn live_ch_provider_aborts_before_destination_restore_on_tampered_snapshot_digest()
-> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let service = make_service(dir.path())?;
    let mut store = service.store.open(&Default::default())?;

    let src_snap = dir.path().join("snap-src");
    let dst_snap = dir.path().join("snap-dst");
    fs::create_dir_all(&src_snap).map_err(|e| e.to_string())?;
    fs::create_dir_all(&dst_snap).map_err(|e| e.to_string())?;

    let src_server = MockChServer::start(dir.path(), "ch-src-tamper", false)?;
    let dst_server = MockChServer::start(dir.path(), "ch-dst-tamper", false)?;

    let req = GuestMoveRequest {
        attempt: id('7')?,
        session: id('8')?,
        fence: 11,
        placement_version: 3,
        destination: "dst-host".into(),
    };
    let source = test_source(&req, "src-host")?;

    let inner = CloudHypervisorGuestMoveProvider::new([
        CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: src_server.socket_path.clone(),
            snapshot_dir: src_snap.clone(),
            max_slots: 4,
        },
        CloudHypervisorEndpoint {
            machine: "dst-host".into(),
            api_socket: dst_server.socket_path.clone(),
            snapshot_dir: dst_snap.clone(),
            max_slots: 4,
        },
    ])?
    .with_source(source);

    let mut provider = TamperingProvider {
        inner,
        source_snapshot_root: src_snap,
    };

    let plan = preview_with_provider(&service, &mut store, req.clone(), 30_000, &provider)?;
    let submit = GuestMoveSubmit {
        plan: plan.identity.clone(),
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        fence: req.fence,
        placement_version: req.placement_version,
        destination: req.destination.clone(),
    };

    let status = submit_with_provider(&service, &mut store, submit, 30_001, &mut provider)?;
    assert_eq!(status.outcome, GuestMoveOutcome::Aborted);
    assert!(!status.source_retired);

    let transfer_step = status
        .steps
        .get(GuestMoveStepKind::Transfer.index())
        .ok_or_else(|| "missing transfer step".to_owned())?;
    assert_eq!(transfer_step.status, GuestMoveStepStatus::Failed);
    let diag = transfer_step
        .diagnostic
        .as_deref()
        .ok_or_else(|| "missing transfer failure diagnostic".to_owned())?;
    assert!(
        diag.contains("guest_move_checkpoint_tampered"),
        "expected tampered digest diagnostic, got: {diag}"
    );

    // Destination server must NEVER be touched when BLAKE3 verification fails!
    assert!(dst_server.paths()?.is_empty());
    assert!(!dst_snap.join(plan.identity.as_str()).exists());

    // Source resumed via rollback and never shut down.
    assert_eq!(
        src_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.pause".into()),
            ("PUT".into(), "/api/v1/vm.snapshot".into()),
            ("PUT".into(), "/api/v1/vm.resume".into()),
        ]
    );
    Ok(())
}

#[test]
fn unconfigured_ch_provider_fails_closed_before_any_socket_io() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let service = make_service(dir.path())?;
    let mut store = service.store.open(&Default::default())?;

    let req = GuestMoveRequest {
        attempt: id('a')?,
        session: id('b')?,
        fence: 1,
        placement_version: 1,
        destination: "dst-host".into(),
    };

    // Empty CloudHypervisorGuestMoveProvider fails closed before any socket I/O.
    let mut empty_provider = CloudHypervisorGuestMoveProvider::empty()?;
    let avail_err = empty_provider
        .check_available()
        .err()
        .ok_or_else(|| "expected empty provider to fail closed".to_owned())?;
    assert!(
        avail_err.contains("fleet_placement_unavailable"),
        "unexpected error: {avail_err}"
    );
    let preview_err =
        preview_with_provider(&service, &mut store, req.clone(), 40_000, &empty_provider)
            .err()
            .ok_or_else(|| "expected preview to fail closed".to_owned())?;
    assert!(preview_err.contains("fleet_placement_unavailable"));

    let submit_err = submit_with_provider(
        &service,
        &mut store,
        GuestMoveSubmit {
            plan: id('9')?,
            attempt: req.attempt.clone(),
            session: req.session.clone(),
            fence: req.fence,
            placement_version: req.placement_version,
            destination: req.destination.clone(),
        },
        40_001,
        &mut empty_provider,
    )
    .err()
    .ok_or_else(|| "expected submit to fail closed".to_owned())?;
    assert!(submit_err.contains("fleet_placement_unavailable"));

    // Missing socket path also fails closed on check_available.
    let missing_socket_provider =
        CloudHypervisorGuestMoveProvider::new([CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: dir.path().join("does-not-exist.sock"),
            snapshot_dir: dir.path().join("snap-src"),
            max_slots: 2,
        }])?;
    let missing_err = missing_socket_provider
        .check_available()
        .err()
        .ok_or_else(|| "expected missing socket to fail closed".to_owned())?;
    assert!(missing_err.contains("API socket missing"));

    // Path traversal in snapshot_dir is rejected during construction.
    let traversal_err = CloudHypervisorGuestMoveProvider::new([CloudHypervisorEndpoint {
        machine: "src-host".into(),
        api_socket: dir.path().join("ok.sock"),
        snapshot_dir: PathBuf::from("/tmp/snap/../escape"),
        max_slots: 2,
    }])
    .err()
    .ok_or_else(|| "expected path traversal rejection".to_owned())?;
    assert!(traversal_err.contains("traversal"));

    // Default UnavailableGuestMoveProvider remains intact and fails closed.
    let default_err = UnavailableGuestMoveProvider
        .check_available()
        .err()
        .ok_or_else(|| "expected default provider to fail closed".to_owned())?;
    assert!(default_err.contains("guest_move_unsupported"));
    Ok(())
}
