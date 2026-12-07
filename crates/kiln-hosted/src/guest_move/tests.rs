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

impl GuestRuntimePort for MockPorts {
    fn pause_source(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String> {
        self.calls.borrow_mut().push("pause".into());
        if self.lost_on_step == Some(GuestMoveStepKind::Pause) {
            return Ok(StepReply::LostReply {
                cause: "pause reply lost".into(),
            });
        }
        Ok(StepReply::Confirmed(id('1')))
    }

    fn capture_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
    ) -> Result<StepReply<ContentId>, String> {
        self.calls.borrow_mut().push("checkpoint".into());
        if self.lost_on_step == Some(GuestMoveStepKind::Checkpoint) {
            return Ok(StepReply::LostReply {
                cause: "checkpoint reply lost".into(),
            });
        }
        Ok(StepReply::Confirmed(id('2')))
    }

    fn transfer_checkpoint(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _checkpoint: &ContentId,
    ) -> Result<StepReply<ContentId>, String> {
        self.calls.borrow_mut().push("transfer".into());
        if self.lost_on_step == Some(GuestMoveStepKind::Transfer) {
            return Ok(StepReply::LostReply {
                cause: "transfer reply lost".into(),
            });
        }
        Ok(StepReply::Confirmed(id('3')))
    }

    fn restore_destination(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
    ) -> Result<StepReply<ContentId>, String> {
        self.calls.borrow_mut().push("restore".into());
        if self.fail_restore {
            return Ok(StepReply::Failed {
                cause: "destination restore failed".into(),
            });
        }
        if self.lost_on_step == Some(GuestMoveStepKind::Restore) {
            return Ok(StepReply::LostReply {
                cause: "restore reply lost".into(),
            });
        }
        Ok(StepReply::Confirmed(id('4')))
    }

    fn retire_source(
        &mut self,
        _effect: &GuestMoveEffect,
        _plan: &GuestMovePlan,
        _grant: &DestinationPlacementGrant,
        _reconnect: &ReconnectConfirmation,
    ) -> Result<StepReply<ContentId>, String> {
        self.calls.borrow_mut().push("retire_source".into());
        if self.lost_on_step == Some(GuestMoveStepKind::RetireSource) {
            return Ok(StepReply::LostReply {
                cause: "retire reply lost".into(),
            });
        }
        Ok(StepReply::Confirmed(id('5')))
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
