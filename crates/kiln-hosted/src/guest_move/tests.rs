use super::*;
use kiln_fleet_core::guest_move::{GuestRunState, GuestSourceKind};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

pub(super) fn id(ch: char) -> ContentId {
    ContentId::from_blake3_hex(ch.to_string().repeat(64)).unwrap_or_else(|e| unreachable!("{e:?}"))
}

pub(super) fn durable_db() -> Result<(tempfile::TempDir, Connection), String> {
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let db = Connection::open(dir.path().join("guest_move.sqlite")).map_err(|e| e.to_string())?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")
        .map_err(|e| e.to_string())?;
    init(&db)?;
    Ok((dir, db))
}

pub(super) fn profile() -> GuestCompatibilityProfile {
    GuestCompatibilityProfile {
        vmm_version: "v54.0".into(),
        vmm_binary: id('1'),
        kernel: id('2'),
        initrd: id('3'),
        cpu_profile: id('4'),
        memory_backing: id('5'),
        devices: id('6'),
        vcpus: 2,
        memory_mib: 1024,
    }
}

pub(super) fn source() -> GuestMoveSource {
    GuestMoveSource {
        attempt: id('a'),
        session: id('b'),
        vm: id('c'),
        work: id('d'),
        work_revision: 1,
        fence: 5,
        placement_version: 1,
        source_host: "host-a".into(),
        kind: GuestSourceKind::Guest,
        state: GuestRunState::Running,
        unresolved_prior_move: false,
        profile: profile(),
    }
}

pub(super) fn request(src: &GuestMoveSource) -> GuestMoveRequest {
    GuestMoveRequest {
        attempt: src.attempt.clone(),
        session: src.session.clone(),
        fence: src.fence,
        placement_version: src.placement_version,
        destination: "host-b".into(),
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) enum RevokeBehavior {
    #[default]
    Confirm,
    LostReply,
    Fail,
}

#[derive(Clone, Default)]
pub(super) struct MockPorts {
    pub(super) calls: Rc<RefCell<Vec<String>>>,
    pub(super) lost_on_step: Option<GuestMoveStepKind>,
    pub(super) fail_restore: bool,
    pub(super) incompatible_dst: bool,
    pub(super) native_reconcile: BTreeMap<GuestMoveStepKind, GuestMoveReconcileObservation>,
    pub(super) fail_reconnect: bool,
    pub(super) reconnect_epoch: Option<u64>,
    pub(super) native_reconnect_epoch: Option<u64>,
    pub(super) revoke: RevokeBehavior,
    pub(super) native_source_owned: bool,
}

impl AspenPlacementFencePort for MockPorts {
    fn check_available(&self) -> Result<(), String> {
        Ok(())
    }

    fn admit_destination(
        &self,
        destination: &str,
        profile: &GuestCompatibilityProfile,
    ) -> Result<DestinationAdmission, String> {
        let mut prof = profile.clone();
        if self.incompatible_dst {
            prof.vmm_version = "v53.0".into();
        }
        Ok(DestinationAdmission {
            host: destination.into(),
            profile: prof,
            disk_ready: true,
            has_free_capacity: true,
            draining: false,
        })
    }

    fn grant_destination_placement(
        &mut self,
        plan: &GuestMovePlan,
    ) -> Result<StepReply<DestinationPlacementGrant>, String> {
        self.calls.borrow_mut().push("aspen_grant".into());
        Ok(StepReply::Confirmed(DestinationPlacementGrant {
            plan: plan.identity.clone(),
            attempt: plan.request.attempt.clone(),
            session: plan.request.session.clone(),
            fence: plan.request.fence,
            source_host: plan.source_host.clone(),
            source_placement_version: plan.request.placement_version,
            destination_host: plan.request.destination.clone(),
            destination_placement_version: plan.target_placement_version,
            grant_id: id('8'),
            source_resources_fenced: id('9'),
        }))
    }

    fn fence_source_resources(
        &mut self,
        _plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String> {
        self.calls.borrow_mut().push("aspen_fence".into());
        Ok(StepReply::Confirmed(grant.source_resources_fenced.clone()))
    }

    fn revoke_destination_placement(
        &mut self,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String> {
        self.calls.borrow_mut().push("aspen_revoke".into());
        match self.revoke {
            RevokeBehavior::Confirm => Ok(StepReply::Confirmed(id('a'))),
            RevokeBehavior::LostReply => Ok(StepReply::LostReply {
                cause: "revoke reply lost".into(),
            }),
            RevokeBehavior::Fail => Ok(StepReply::Failed {
                cause: "revoke rejected".into(),
            }),
        }
    }

    fn read_native_placement(
        &self,
        plan: &GuestMovePlan,
    ) -> Result<NativePlacementObservation, String> {
        if self.native_source_owned {
            return Ok(NativePlacementObservation::SourceOwned);
        }
        Ok(NativePlacementObservation::DestinationOwned(
            DestinationPlacementGrant {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                fence: plan.request.fence,
                source_host: plan.source_host.clone(),
                source_placement_version: plan.request.placement_version,
                destination_host: plan.request.destination.clone(),
                destination_placement_version: plan.target_placement_version,
                grant_id: id('8'),
                source_resources_fenced: id('9'),
            },
        ))
    }
}

impl LatticeGuestReconnectPort for MockPorts {
    fn check_available(&self) -> Result<(), String> {
        Ok(())
    }

    fn reconnect_restored_guest(
        &mut self,
        _effect: &GuestMoveEffect,
        plan: &GuestMovePlan,
        grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ReconnectConfirmation>, String> {
        self.calls.borrow_mut().push("reconnect".into());
        if self.fail_reconnect {
            return Ok(StepReply::Failed {
                cause: "lattice rejected restored guest session".into(),
            });
        }
        if self.lost_on_step == Some(GuestMoveStepKind::Reconnect) {
            return Ok(StepReply::LostReply {
                cause: "lattice reconnect reply lost".into(),
            });
        }
        Ok(StepReply::Confirmed(ReconnectConfirmation {
            plan: plan.identity.clone(),
            attempt: plan.request.attempt.clone(),
            session: plan.request.session.clone(),
            epoch: self
                .reconnect_epoch
                .unwrap_or(grant.destination_placement_version),
            reconnect_id: id('7'),
        }))
    }

    fn read_native_reconnect(
        &self,
        plan: &GuestMovePlan,
    ) -> Result<NativeReconnectObservation, String> {
        Ok(NativeReconnectObservation::Reconnected(
            ReconnectConfirmation {
                plan: plan.identity.clone(),
                attempt: plan.request.attempt.clone(),
                session: plan.request.session.clone(),
                epoch: self
                    .native_reconnect_epoch
                    .unwrap_or(plan.target_placement_version),
                reconnect_id: id('7'),
            },
        ))
    }
}

impl MockPorts {
    fn run_step(&self, step: GuestMoveStepKind) -> Result<StepReply<ContentId>, String> {
        let (call, lost_cause, confirm) = match step {
            GuestMoveStepKind::Pause => ("pause", "pause reply lost", '1'),
            GuestMoveStepKind::Checkpoint => ("checkpoint", "checkpoint reply lost", '2'),
            GuestMoveStepKind::Transfer => ("transfer", "transfer reply lost", '3'),
            GuestMoveStepKind::Restore => ("restore", "restore reply lost", '4'),
            GuestMoveStepKind::RetireSource => ("retire_source", "retire reply lost", '5'),
            GuestMoveStepKind::Reconnect => ("reconnect", "reconnect reply lost", '6'),
        };
        self.calls.borrow_mut().push(call.into());
        if self.lost_on_step == Some(step) {
            return Ok(StepReply::LostReply {
                cause: lost_cause.into(),
            });
        }
        Ok(StepReply::Confirmed(id(confirm)))
    }
}

impl GuestRuntimePort for MockPorts {
    fn pause_source(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String> {
        self.run_step(GuestMoveStepKind::Pause)
    }

    fn capture_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String> {
        self.run_step(GuestMoveStepKind::Checkpoint)
    }

    fn transfer_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _checkpoint: &ContentId,
    ) -> Result<StepReply<ContentId>, String> {
        self.run_step(GuestMoveStepKind::Transfer)
    }

    fn restore_destination(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String> {
        if self.fail_restore {
            self.calls.borrow_mut().push("restore".into());
            return Ok(StepReply::Failed {
                cause: "destination restore failed".into(),
            });
        }
        self.run_step(GuestMoveStepKind::Restore)
    }

    fn retire_source(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
        _reconnect: &ReconnectConfirmation,
    ) -> Result<StepReply<ContentId>, String> {
        self.run_step(GuestMoveStepKind::RetireSource)
    }

    fn read_native_step(
        &self,
        _plan: &GuestMovePlan,
        step: GuestMoveStepKind,
    ) -> Result<GuestMoveReconcileObservation, String> {
        Ok(self
            .native_reconcile
            .get(&step)
            .cloned()
            .unwrap_or(GuestMoveReconcileObservation::Observed { evidence: id('f') }))
    }
}

// r[verify kiln.sdlc.guest_move]
#[test]
fn fails_closed_by_default_before_journal_write_or_external_effect() -> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut aspen = UnavailableAspenPlacementFence;
    let mut lattice = UnavailableLatticeGuestReconnect;
    let mut runtime = MockPorts::default();
    let src = source();
    let req = request(&src);

    let err = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut runtime,
        &src,
        &req,
        100,
    )
    .err()
    .ok_or("default ports must fail closed")?;
    assert!(err.starts_with("guest_move_unsupported:"));
    assert!(runtime.calls.borrow().is_empty());
    let rows: i64 = db
        .query_row("SELECT COUNT(*) FROM hosted_guest_move", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert_eq!(rows, 0);
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.restored]
#[test]
fn executes_full_ordered_move_and_rejects_duplicate_source() -> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut ports = MockPorts::default();
    let mut aspen = ports.clone();
    let mut lattice = ports.clone();
    let src = source();
    let req = request(&src);

    let result = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut ports,
        &src,
        &req,
        1_000,
    )?;
    assert_eq!(result.outcome, GuestMoveOutcome::Completed);
    assert!(result.source_retired());
    assert_eq!(
        *ports.calls.borrow(),
        vec![
            "pause",
            "checkpoint",
            "transfer",
            "aspen_grant",
            "restore",
            "reconnect",
            "aspen_fence",
            "retire_source"
        ]
    );
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn lost_reply_at_each_step_marks_uncertain_never_retries_or_retires_source() -> Result<(), String> {
    for step in GuestMoveStepKind::ORDERED {
        let (_dir, mut db) = durable_db()?;
        let mut ports = MockPorts {
            lost_on_step: Some(step),
            ..Default::default()
        };
        let mut aspen = ports.clone();
        let mut lattice = ports.clone();
        let src = source();
        let req = request(&src);

        let state = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut ports,
            &src,
            &req,
            1_000,
        )?;
        assert_eq!(state.outcome, GuestMoveOutcome::Uncertain, "step={step:?}");
        assert_eq!(
            state.step(step).map(|s| s.status),
            Some(GuestMoveStepStatus::Uncertain),
            "step={step:?}"
        );
        assert!(!state.source_retired(), "step={step:?}");
        // Duplicate source attempt is refused while Uncertain!
        let dup = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut ports,
            &src,
            &req,
            1_001,
        );
        assert!(
            dup.err()
                .is_some_and(|e| e.starts_with("guest_move_duplicate_source:")),
            "step={step:?}"
        );

        // Reconcile reads native state without repeating the effect.
        let calls_before = ports.calls.borrow().len();
        let reconciled = reconcile_move(
            &mut db,
            &aspen,
            &lattice,
            &ports,
            &state.plan.identity,
            1_002,
        )?;
        assert_eq!(ports.calls.borrow().len(), calls_before);
        assert_eq!(
            reconciled.step(step).map(|s| s.status),
            Some(GuestMoveStepStatus::Observed),
            "step={step:?}"
        );
    }
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn failed_restore_and_incompatible_destination_never_retire_source() -> Result<(), String> {
    let (_dir, mut db) = durable_db()?;
    let mut ports = MockPorts {
        incompatible_dst: true,
        ..Default::default()
    };
    let mut aspen = ports.clone();
    let mut lattice = ports.clone();
    let src = source();
    let req = request(&src);
    let incompatible = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut ports,
        &src,
        &req,
        10,
    );
    assert!(
        incompatible
            .err()
            .is_some_and(|e| e.starts_with("guest_move_incompatible_destination:"))
    );
    assert!(ports.calls.borrow().is_empty());

    let mut ports = MockPorts {
        fail_restore: true,
        ..Default::default()
    };
    let mut aspen = ports.clone();
    let mut lattice = ports.clone();
    let state = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut ports,
        &src,
        &req,
        20,
    )?;
    assert_eq!(state.outcome, GuestMoveOutcome::RestoreFailedPaused);
    assert!(!state.source_retired());
    assert!(
        !ports
            .calls
            .borrow()
            .iter()
            .any(|call| call == "retire_source")
    );
    Ok(())
}

// r[verify kiln.aspen_molten.consensus_coordination]
// r[verify kiln.aspen_molten.consensus_coordination.scenario]
#[test]
fn molten_raft_and_coordination_fencing_admits_move_and_rejects_stale_and_split_brain()
-> Result<(), String> {
    let voters = vec![
        "britton-desktop".to_owned(),
        "aspen3".to_owned(),
        "aspen1".to_owned(),
    ];

    // 1. Happy path: 3-voter Raft quorum + molten-coordination-core FencingToken admits full move.
    {
        let (_dir, mut db) = durable_db()?;
        let mut aspen = MoltenAspenPlacementFence::new(
            voters.clone(),
            "britton-desktop",
            vec!["host-a".to_owned(), "host-b".to_owned()],
        )?;
        assert_eq!(aspen.current_raft_term(), 1);
        let commit_before = aspen.current_commit_index();
        let mut runtime = MockPorts::default();
        let mut lattice = runtime.clone();
        let mut src = source();
        src.source_host = "britton-desktop".to_owned();
        let mut req = request(&src);
        req.destination = "aspen3".to_owned();

        let state = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut runtime,
            &src,
            &req,
            5_000,
        )?;
        assert_eq!(state.outcome, GuestMoveOutcome::Completed);
        assert!(state.source_retired());
        assert!(aspen.current_commit_index() > commit_before);

        let lock = aspen
            .active_lock(&src.attempt, &src.session)
            .ok_or("expected committed molten-coordination-core LockState")?;
        assert_eq!(lock.owner, "aspen3");
        assert_eq!(lock.token, req.fence);
        let grant = state
            .aspen_grant
            .as_ref()
            .ok_or("expected recorded DestinationPlacementGrant")?;
        assert_eq!(
            lock.token_ref,
            format!("blake3:{}", grant.grant_id.as_str())
        );
        assert_eq!(
            aspen.read_native_placement(&state.plan)?,
            NativePlacementObservation::DestinationOwned(grant.clone())
        );
    }

    // 2. Stale-fence rejection: a contending host commits a higher FencingToken -> stale move aborts fail-closed!
    {
        let (_dir, mut db) = durable_db()?;
        let mut aspen = MoltenAspenPlacementFence::new(
            voters.clone(),
            "britton-desktop",
            vec!["aspen3".to_owned(), "aspen1".to_owned()],
        )?;
        let mut runtime = MockPorts::default();
        let mut lattice = runtime.clone();
        let mut src = source();
        src.source_host = "britton-desktop".to_owned();
        src.fence = 5;
        let mut req = request(&src);
        req.destination = "aspen3".to_owned();

        let higher_tok =
            aspen.commit_contending_placement_lock(&src.attempt, &src.session, "aspen1", 9)?;
        assert_eq!(higher_tok.token, 9);

        let state = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut runtime,
            &src,
            &req,
            6_000,
        )?;
        assert_eq!(state.outcome, GuestMoveOutcome::Aborted);
        assert!(!state.source_retired());
        assert!(
            !runtime
                .calls
                .borrow()
                .iter()
                .any(|c| c == "restore" || c == "retire_source"),
            "stale-fence move must never restore destination or retire source"
        );
        let diag = state
            .step(GuestMoveStepKind::Restore)
            .and_then(|s| s.diagnostic.as_deref())
            .unwrap_or("");
        assert!(
            diag.starts_with("guest_move_stale_fence:"),
            "expected guest_move_stale_fence diagnostic, got: {diag}"
        );
    }

    // 3. Split-brain / quorum loss: partitioning 2 of 3 Raft voters fails closed before any write or effect!
    {
        let (_dir, mut db) = durable_db()?;
        let mut aspen =
            MoltenAspenPlacementFence::new(voters, "britton-desktop", vec!["aspen3".to_owned()])?;
        aspen.set_node_partitioned("aspen3", true);
        aspen.set_node_partitioned("aspen1", true);

        let mut runtime = MockPorts::default();
        let mut lattice = runtime.clone();
        let mut src = source();
        src.source_host = "britton-desktop".to_owned();
        let mut req = request(&src);
        req.destination = "aspen3".to_owned();

        let err = execute_move(
            &mut db,
            &mut aspen,
            &mut lattice,
            &mut runtime,
            &src,
            &req,
            7_000,
        )
        .err()
        .ok_or("quorum loss must fail closed")?;
        assert!(
            err.starts_with("guest_move_quorum_unavailable:"),
            "expected quorum_unavailable error, got: {err}"
        );
        assert!(runtime.calls.borrow().is_empty());
        let rows: i64 = db
            .query_row("SELECT COUNT(*) FROM hosted_guest_move", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        assert_eq!(rows, 0, "split-brain refusal must write zero journal rows");
    }
    Ok(())
}

#[cfg(unix)]
fn start_loopback_ch_mock(
    dir: &std::path::Path,
    name: &str,
) -> Result<
    (
        std::path::PathBuf,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ),
    String,
> {
    use std::io::{Read as _, Write as _};
    let sock = dir.join(format!("{name}.sock"));
    let listener = std::os::unix::net::UnixListener::bind(&sock).map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = std::sync::Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4_096];
                    let mut header_end: Option<usize> = None;
                    let mut cl: usize = 0;
                    loop {
                        if let Some(end) = header_end
                            && raw.len() >= end.saturating_add(cl)
                        {
                            break;
                        }
                        let Ok(n) = stream.read(&mut buf) else { break };
                        if n == 0 {
                            break;
                        }
                        if let Some(s) = buf.get(..n) {
                            raw.extend_from_slice(s);
                        }
                        if header_end.is_none()
                            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            let end = pos + 4;
                            let hdr = String::from_utf8_lossy(raw.get(..end).unwrap_or(&[]));
                            for line in hdr.split("\r\n") {
                                if let Some((k, v)) = line.split_once(':')
                                    && k.trim().eq_ignore_ascii_case("content-length")
                                    && let Ok(parsed) = v.trim().parse::<usize>()
                                {
                                    cl = parsed;
                                }
                            }
                            header_end = Some(end);
                        }
                    }
                    if let Some(end) = header_end {
                        let head = String::from_utf8_lossy(raw.get(..end).unwrap_or(&[]));
                        let req_line = head.split("\r\n").next().unwrap_or("");
                        let path = req_line.split_whitespace().nth(1).unwrap_or("");
                        let body = raw
                            .get(end..end.saturating_add(cl).min(raw.len()))
                            .unwrap_or(&[]);
                        if path == "/api/v1/vm.snapshot"
                            && let Ok(val) = serde_json::from_slice::<serde_json::Value>(body)
                            && let Some(url) = val.get("destination_url").and_then(|v| v.as_str())
                            && let Some(dest) = url.strip_prefix("file://")
                        {
                            let p = std::path::Path::new(dest);
                            let _ = std::fs::create_dir_all(p);
                            let _ = std::fs::write(p.join("config.json"), b"{\"vcpus\":2}");
                            let _ = std::fs::write(p.join("state.json"), b"{\"paused\":true}");
                            let _ = std::fs::write(p.join("memory-ranges"), vec![0x5au8; 8_192]);
                        }
                        let _ = stream.write_all(
                            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        let _ = stream.flush();
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    Ok((sock, stop, handle))
}

#[cfg(unix)]
fn start_loopback_lattice_mock(
    reject_stale_below: (u64, u64),
) -> Result<
    (
        std::net::SocketAddr,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
        std::thread::JoinHandle<()>,
    ),
    String,
> {
    use std::io::{Read as _, Write as _};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_bg = std::sync::Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        while !stop_bg.load(std::sync::atomic::Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4_096];
                    let mut header_end: Option<usize> = None;
                    let mut cl: usize = 0;
                    loop {
                        if let Some(end) = header_end
                            && raw.len() >= end.saturating_add(cl)
                        {
                            break;
                        }
                        let Ok(n) = stream.read(&mut buf) else { break };
                        if n == 0 {
                            break;
                        }
                        if let Some(s) = buf.get(..n) {
                            raw.extend_from_slice(s);
                        }
                        if header_end.is_none()
                            && let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            let end = pos + 4;
                            let hdr = String::from_utf8_lossy(raw.get(..end).unwrap_or(&[]));
                            for line in hdr.split("\r\n") {
                                if let Some((k, v)) = line.split_once(':')
                                    && k.trim().eq_ignore_ascii_case("content-length")
                                    && let Ok(parsed) = v.trim().parse::<usize>()
                                {
                                    cl = parsed;
                                }
                            }
                            header_end = Some(end);
                        }
                    }
                    if let Some(end) = header_end {
                        let body = raw
                            .get(end..end.saturating_add(cl).min(raw.len()))
                            .unwrap_or(&[]);
                        let (status, reason, reply) = if let Ok(req) =
                            serde_json::from_slice::<LatticeReconnectHandoffRequest>(body)
                        {
                            if (req.target_epoch, req.placement_fence) <= reject_stale_below {
                                (
                                    409u16,
                                    "Conflict",
                                    b"{\"error\":\"guest_move_stale_fence\"}".to_vec(),
                                )
                            } else {
                                let resp = LatticeReconnectHandoffResponse {
                                    plan: req.plan,
                                    attempt: req.attempt,
                                    session: req.session,
                                    epoch: req.target_epoch,
                                    placement_fence: req.placement_fence,
                                    reconnect_id: id('e'),
                                };
                                (200u16, "OK", serde_json::to_vec(&resp).unwrap_or_default())
                            }
                        } else {
                            (400u16, "Bad Request", b"{}".to_vec())
                        };
                        let head = format!(
                            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            reply.len()
                        );
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&reply);
                        let _ = stream.flush();
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    Ok((addr, stop, handle))
}

#[cfg(unix)]
#[test]
fn live_hosted_ch_molten_aspen_and_lattice_e2e_preserves_session_and_rejects_stale_fence()
-> Result<(), String> {
    let (dir, mut db) = durable_db()?;
    let (src_sock, src_stop, src_h) = start_loopback_ch_mock(dir.path(), "hosted-src")?;
    let (dst_sock, dst_stop, dst_h) = start_loopback_ch_mock(dir.path(), "hosted-dst")?;
    let (lat_addr, lat_stop, lat_h) = start_loopback_lattice_mock((0, 0))?;

    let voters = vec![
        "britton-desktop".to_owned(),
        "aspen3".to_owned(),
        "aspen1".to_owned(),
    ];
    let mut aspen =
        MoltenAspenPlacementFence::new(voters, "britton-desktop", vec!["aspen3".to_owned()])?;
    let mut src = source();
    src.source_host = "britton-desktop".to_owned();
    let mut req = request(&src);
    req.destination = "aspen3".to_owned();

    let src_overlay = kiln_fleet_core::guest_move::GuestOverlayEndpoint::allocate(
        src.session.clone(),
        "britton-desktop",
        src.placement_version,
        src.fence,
        "overlay-src0",
        true,
    )
    .map_err(|d| d.message)?;
    let dst_overlay = src_overlay
        .rebind_for_destination(
            "aspen3",
            src.placement_version + 1,
            src.fence,
            "overlay-dst0",
        )
        .map_err(|d| d.message)?;
    let handoff = kiln_fleet_core::guest_move::CodingAgentSessionHandoff::seal(
        kiln_fleet_core::guest_move::CodingAgentHandoffInput {
            attempt: src.attempt.clone(),
            session: src.session.clone(),
            source_host: "britton-desktop".into(),
            destination_host: "aspen3".into(),
            epoch: src.placement_version + 1,
            placement_fence: src.fence,
            pty_scrollback_bytes: b"hosted pty scrollback state".to_vec(),
            jj_op_id: "0123456789abcdef0123456789abcdef".into(),
            aspen_cas_tree_digest: id('c'),
            active_claims: vec![kiln_fleet_core::guest_move::ClaimLeaseToken {
                claim_id: id('d'),
                scope: "OnixResearch/kiln crates/kiln-hosted".into(),
                fence_token: 9,
                lease_expires_ms: 888_000,
            }],
            overlay_endpoint: Some(dst_overlay.clone()),
        },
    )
    .map_err(|d| d.message)?;

    let mut lattice = LiveLatticeGuestReconnectAdapter::tcp(lat_addr)
        .with_overlay_endpoint(&src.session, dst_overlay.clone())
        .with_coding_agent_handoff_digest(&src.session, handoff.bundle_digest.clone());
    let mut runtime = CloudHypervisorHostedRuntime::new([
        HostedCloudHypervisorEndpoint {
            machine: "britton-desktop".into(),
            api_socket: src_sock,
            snapshot_dir: dir.path().join("snap-src"),
            overlay_interface: Some("overlay-src0".into()),
        },
        HostedCloudHypervisorEndpoint {
            machine: "aspen3".into(),
            api_socket: dst_sock,
            snapshot_dir: dir.path().join("snap-dst"),
            overlay_interface: Some("overlay-dst0".into()),
        },
    ])?
    .with_overlay_endpoint(&src.session, src_overlay.clone())
    .with_coding_agent_handoff(handoff.clone());

    let state = execute_move(
        &mut db,
        &mut aspen,
        &mut lattice,
        &mut runtime,
        &src,
        &req,
        9_000,
    )?;
    assert_eq!(state.outcome, GuestMoveOutcome::Completed);
    assert!(state.source_retired());
    let freeze_ms = runtime
        .last_freeze_duration_ms(&state.plan.identity)
        .ok_or("missing hosted freeze_ms")?;
    assert!(freeze_ms < 2_000, "hosted freeze_ms={freeze_ms} >= 2000ms");
    assert_eq!(
        runtime.verified_destination_handoff(&state.plan.identity),
        Some(&handoff)
    );
    assert_eq!(
        runtime.rebound_overlay_endpoint(&state.plan.identity),
        Some(&dst_overlay)
    );

    // Replaying at a stale (epoch, fence) against the same LiveLatticeGuestReconnectAdapter must fail closed!
    let mut stale_src = src.clone();
    stale_src.attempt = src.attempt.clone();
    stale_src.session = src.session.clone();
    let stale_effect = GuestMoveEffect {
        plan: state.plan.identity.clone(),
        step_identity: id('a'),
        kind: GuestMoveStepKind::Reconnect,
        attempt: src.attempt.clone(),
        session: src.session.clone(),
        fence: src.fence,
        source_host: "britton-desktop".into(),
        destination_host: "aspen3".into(),
        target_placement_version: state.plan.target_placement_version,
    };
    let grant = state
        .aspen_grant
        .clone()
        .ok_or("missing aspen grant from completed move")?;
    let stale_reply = lattice.reconnect_restored_guest(&stale_effect, &state.plan, &grant)?;
    assert!(
        matches!(stale_reply, StepReply::Failed { ref cause } if cause.contains("guest_move_stale_fence")),
        "expected stale fence rejection, got {stale_reply:?}"
    );

    src_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    dst_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    lat_stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = src_h.join();
    let _ = dst_h.join();
    let _ = lat_h.join();
    Ok(())
}

#[cfg(unix)]
#[test]
fn hosted_lattice_adapter_enforces_crlf_symlink_chunked_and_reconcile_binding() -> Result<(), String>
{
    use std::io::{Read as _, Write as _};

    // B1: CRLF / whitespace injection in HTTP encoder must fail closed.
    assert!(lattice_reconnect::encode_http_request("GET\r\n", "/ok", None).is_err());
    assert!(lattice_reconnect::encode_http_request("GET", "/ok HTTP/1.1\r\n", None).is_err());

    // B2: Symlink unix socket must fail closed in check_available.
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let real_sock = dir.path().join("real.sock");
    let _listener =
        std::os::unix::net::UnixListener::bind(&real_sock).map_err(|e| e.to_string())?;
    let sym_sock = dir.path().join("sym.sock");
    std::os::unix::fs::symlink(&real_sock, &sym_sock).map_err(|e| e.to_string())?;
    let sym_adapter = LiveLatticeGuestReconnectAdapter::unix(sym_sock)?;
    let sym_err = sym_adapter
        .check_available()
        .err()
        .ok_or("symlink unix socket must fail closed")?;
    assert!(sym_err.contains("symlink"), "unexpected error: {sym_err}");

    // B3 + B4: Test chunked Transfer-Encoding + reconcile mismatch rejection + conflicting headers.
    let src = source();
    let req = request(&src);
    let dest_admission = DestinationAdmission {
        host: req.destination.clone(),
        profile: src.profile.clone(),
        disk_ready: true,
        has_free_capacity: true,
        draining: false,
    };
    let plan = plan_guest_move(&src, &req, &dest_admission, &[]).map_err(|d| d.message)?;

    let run_single_response = |raw_http: Vec<u8>| -> Result<NativeReconnectObservation, String> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let h = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(&raw_http);
                let _ = s.flush();
            }
        });
        let adapter = LiveLatticeGuestReconnectAdapter::tcp(addr);
        let obs = adapter.read_native_reconnect(&plan)?;
        let _ = h.join();
        Ok(obs)
    };

    // Valid chunked reply matching all fields -> Reconnected.
    let good_json = serde_json::to_vec(&LatticeReconnectHandoffResponse {
        plan: plan.identity.clone(),
        attempt: plan.request.attempt.clone(),
        session: plan.request.session.clone(),
        epoch: plan.target_placement_version,
        placement_fence: plan.request.fence,
        reconnect_id: id('e'),
    })
    .map_err(|e| e.to_string())?;
    let mut chunked_http = format!(
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n",
        good_json.len()
    )
    .into_bytes();
    chunked_http.extend_from_slice(&good_json);
    chunked_http.extend_from_slice(b"\r\n0\r\n\r\n");
    assert!(matches!(
        run_single_response(chunked_http)?,
        NativeReconnectObservation::Reconnected(_)
    ));

    // Mismatched placement_fence in reconcile reply -> StillUnknown (fail closed!).
    let wrong_fence_json = serde_json::to_vec(&LatticeReconnectHandoffResponse {
        plan: plan.identity.clone(),
        attempt: plan.request.attempt.clone(),
        session: plan.request.session.clone(),
        epoch: plan.target_placement_version,
        placement_fence: plan.request.fence + 99,
        reconnect_id: id('e'),
    })
    .map_err(|e| e.to_string())?;
    let mut wrong_fence_http = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        wrong_fence_json.len()
    )
    .into_bytes();
    wrong_fence_http.extend_from_slice(&wrong_fence_json);
    assert!(matches!(
        run_single_response(wrong_fence_http)?,
        NativeReconnectObservation::StillUnknown { .. }
    ));

    // Conflicting Content-Length + Transfer-Encoding -> StillUnknown (fail closed!).
    let conflict_http =
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
            .to_vec();
    assert!(matches!(
        run_single_response(conflict_http)?,
        NativeReconnectObservation::StillUnknown { .. }
    ));

    // Signed Content-Length "+5" -> StillUnknown (fail closed!).
    let signed_cl_http = b"HTTP/1.1 200 OK\r\nContent-Length: +5\r\n\r\nhello".to_vec();
    assert!(matches!(
        run_single_response(signed_cl_http)?,
        NativeReconnectObservation::StillUnknown { .. }
    ));

    // Framing-aware chunked completion must NOT stop early when payload contains `0\r\n\r\n`
    // or `10\r\n` + `\r\n` before the final terminator arrives.
    assert!(!lattice_reconnect::is_chunked_complete(
        b"10\r\n01234567890\r\n\r\n"
    ));
    assert!(lattice_reconnect::is_chunked_complete(
        b"10\r\n01234567890\r\n\r\nX\r\n0\r\n\r\n"
    ));
    Ok(())
}

#[test]
fn hosted_lattice_reconnect_enforces_aspen_native_private_fabric() -> Result<(), String> {
    // Admit Aspen-native direct-LAN, Thunderbolt, Aspen ULA IPv6, and loopback.
    for allowed in [
        "http://192.168.1.252:9436",
        "http://10.10.10.2:18080",
        "http://172.16.4.10:18080",
        "http://[fd6b:696c:6e00::1]:18080",
        "http://127.0.0.1:18080",
        "http://[::1]:18080",
    ] {
        let ep = LatticeReconnectEndpoint::parse(allowed)?;
        ep.validate()?;
        let adapter = LiveLatticeGuestReconnectAdapter::from_endpoint_str(allowed)?;
        adapter.check_available()?;
    }

    #[cfg(unix)]
    {
        let ep = LatticeReconnectEndpoint::parse("unix:///run/lattice/reconnect.sock")?;
        ep.validate()?;
        assert!(matches!(ep, LatticeReconnectEndpoint::Unix(_)));
    }

    // Reject Tailscale CGNAT, Tailscale IPv6 ULA, *.ts.net, and public WAN fail-closed.
    for rejected in [
        "http://100.110.43.11:18080",
        "http://100.64.0.1:18080",
        "http://[fd7a:115c:a1e0::1]:18080",
        "http://[::ffff:100.110.43.11]:18080",
        "http://aspen3.bison-tailor.ts.net:18080",
        "http://node.ts.net:18080",
        "https://aspen3.ts.net:18080",
        "http://8.8.8.8:18080",
        "http://[2001:4860:4860::8888]:18080",
        "http://0.0.0.0:18080",
        "http://169.254.1.1:18080",
        "http://[fe80::1]:18080",
        "http://127.0.0.1:0",
    ] {
        assert!(
            LatticeReconnectEndpoint::parse(rejected).is_err(),
            "expected fail-closed refusal for {rejected}"
        );
    }

    // Direct tcp() construction must also fail closed in check_available().
    for raw_addr in [
        "100.110.43.11:18080",
        "[fd7a:115c:a1e0::1]:18080",
        "8.8.8.8:18080",
    ] {
        let addr: std::net::SocketAddr = raw_addr
            .parse()
            .map_err(|e: std::net::AddrParseError| e.to_string())?;
        let adapter = LiveLatticeGuestReconnectAdapter::tcp(addr);
        assert!(
            adapter.check_available().is_err(),
            "expected check_available refusal for {raw_addr}"
        );
    }
    Ok(())
}
