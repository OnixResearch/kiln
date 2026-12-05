use alloc::string::ToString;

fn id(ch: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
        .unwrap_or_else(|e| unreachable!("{e:?}"))
}

fn profile() -> super::GuestCompatibilityProfile {
    super::GuestCompatibilityProfile {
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

fn source() -> super::GuestMoveSource {
    super::GuestMoveSource {
        attempt: id('a'),
        session: id('b'),
        vm: id('c'),
        work: id('d'),
        work_revision: 3,
        fence: 7,
        placement_version: 1,
        source_host: "host-a".into(),
        kind: super::GuestSourceKind::Guest,
        state: super::GuestRunState::Running,
        unresolved_prior_move: false,
        profile: profile(),
    }
}

fn destination(host: &str) -> super::DestinationAdmission {
    super::DestinationAdmission {
        host: host.into(),
        profile: profile(),
        disk_ready: true,
        has_free_capacity: true,
        draining: false,
    }
}

fn request(src: &super::GuestMoveSource, dst: &str) -> super::GuestMoveRequest {
    super::GuestMoveRequest {
        attempt: src.attempt.clone(),
        session: src.session.clone(),
        fence: src.fence,
        placement_version: src.placement_version,
        destination: dst.into(),
    }
}

fn sample_grant(
    plan: &crate::types::ContentId,
    src: &super::GuestMoveSource,
) -> super::DestinationPlacementGrant {
    super::DestinationPlacementGrant {
        plan: plan.clone(),
        attempt: src.attempt.clone(),
        session: src.session.clone(),
        fence: src.fence,
        source_host: "host-a".into(),
        source_placement_version: 1,
        destination_host: "host-b".into(),
        destination_placement_version: 2,
        grant_id: id('8'),
        source_resources_fenced: id('9'),
    }
}

fn confirm_step(
    state: &mut super::GuestMoveState,
    step: super::GuestMoveStepKind,
    src: &super::GuestMoveSource,
    evidence: char,
) -> crate::types::CoreResult<()> {
    state.begin_step(step, src.fence, src.placement_version)?;
    state.observe_step(
        step,
        super::GuestMoveStepObservation::Confirmed {
            evidence: id(evidence),
        },
    )
}

// r[verify kiln.sdlc.guest_move.scenario.restored]
#[test]
fn ordered_guest_move_completes_only_after_grant_fence_and_reconnect()
-> crate::types::CoreResult<()> {
    let src = source();
    let plan = super::plan_guest_move(&src, &request(&src, "host-b"), &destination("host-b"), &[])?;
    assert_eq!(plan.target_placement_version, 2);
    assert_eq!(
        plan.steps
            .iter()
            .map(|s| s.kind)
            .collect::<alloc::vec::Vec<_>>(),
        super::GuestMoveStepKind::ORDERED
    );

    let mut state = super::GuestMoveState::new(plan)?;
    for step in [
        super::GuestMoveStepKind::Pause,
        super::GuestMoveStepKind::Checkpoint,
        super::GuestMoveStepKind::Transfer,
    ] {
        confirm_step(&mut state, step, &src, 'e')?;
    }

    assert_eq!(state.next_step(), None);
    assert!(
        state
            .begin_step(
                super::GuestMoveStepKind::Restore,
                src.fence,
                src.placement_version
            )
            .is_err()
    );

    state.record_aspen_grant(sample_grant(&state.plan.identity, &src))?;
    confirm_step(&mut state, super::GuestMoveStepKind::Restore, &src, 'f')?;

    state.begin_step(
        super::GuestMoveStepKind::Reconnect,
        src.fence,
        src.placement_version,
    )?;
    assert!(
        state
            .begin_step(
                super::GuestMoveStepKind::RetireSource,
                src.fence,
                src.placement_version
            )
            .is_err()
    );
    state.record_reconnect(super::ReconnectConfirmation {
        plan: state.plan.identity.clone(),
        attempt: src.attempt.clone(),
        session: src.session.clone(),
        epoch: 2,
        reconnect_id: id('7'),
    })?;
    confirm_step(
        &mut state,
        super::GuestMoveStepKind::RetireSource,
        &src,
        '6',
    )?;
    assert_eq!(state.outcome, super::GuestMoveOutcome::Completed);
    assert!(state.source_retired());
    Ok(())
}

// r[verify kiln.sdlc.guest_move]
#[test]
fn refuses_invalid_sources_and_incompatible_destinations() -> crate::types::CoreResult<()> {
    let src = source();
    let req = request(&src, "host-b");
    let dst = destination("host-b");
    let err_code = |s: &super::GuestMoveSource,
                    r: &super::GuestMoveRequest,
                    d: &super::DestinationAdmission,
                    active: &[crate::types::ContentId]| {
        super::plan_guest_move(s, r, d, active)
            .err()
            .map(|e| e.code)
    };

    let mut host_proc = src.clone();
    host_proc.kind = super::GuestSourceKind::HostProcess;
    assert_eq!(
        err_code(&host_proc, &req, &dst, &[]),
        Some("guest_move_non_guest".into())
    );

    let mut paused = src.clone();
    paused.state = super::GuestRunState::Paused;
    assert_eq!(
        err_code(&paused, &req, &dst, &[]),
        Some("guest_move_not_running".into())
    );
    assert_eq!(
        err_code(&src, &req, &dst, core::slice::from_ref(&src.attempt)),
        Some("guest_move_duplicate_source".into())
    );

    let mut stale_req = req.clone();
    stale_req.fence += 1;
    assert_eq!(
        err_code(&src, &stale_req, &dst, &[]),
        Some("guest_move_stale".into())
    );

    let mut stale_ver = req.clone();
    stale_ver.placement_version += 1;
    assert_eq!(
        err_code(&src, &stale_ver, &dst, &[]),
        Some("guest_move_stale".into())
    );

    let mut bad_cpu = dst.clone();
    bad_cpu.profile.cpu_profile = id('9');
    assert_eq!(
        err_code(&src, &req, &bad_cpu, &[]),
        Some("guest_move_incompatible_destination".into())
    );

    let mut no_disk = dst;
    no_disk.disk_ready = false;
    assert_eq!(
        err_code(&src, &req, &no_disk, &[]),
        Some("guest_move_incompatible_destination".into())
    );
    Ok(())
}

// r[verify kiln.sdlc.guest_move.scenario.uncertain]
#[test]
fn lost_reply_enters_uncertain_and_failed_restore_keeps_source() -> crate::types::CoreResult<()> {
    let src = source();
    let plan = super::plan_guest_move(&src, &request(&src, "host-b"), &destination("host-b"), &[])?;
    let mut state = super::GuestMoveState::new(plan)?;

    state.begin_step(
        super::GuestMoveStepKind::Pause,
        src.fence,
        src.placement_version,
    )?;
    state.observe_step(
        super::GuestMoveStepKind::Pause,
        super::GuestMoveStepObservation::LostReply {
            cause: "vmm socket timed out".into(),
        },
    )?;
    assert_eq!(state.outcome, super::GuestMoveOutcome::Uncertain);
    assert!(state.has_uncertain_step());
    assert_eq!(state.next_step(), None);
    for blocked in [
        super::GuestMoveStepKind::Checkpoint,
        super::GuestMoveStepKind::Pause,
    ] {
        assert!(
            state
                .begin_step(blocked, src.fence, src.placement_version)
                .is_err()
        );
    }

    state.reconcile_step(
        super::GuestMoveStepKind::Pause,
        super::GuestMoveReconcileObservation::Observed { evidence: id('e') },
    )?;
    for step in [
        super::GuestMoveStepKind::Checkpoint,
        super::GuestMoveStepKind::Transfer,
    ] {
        confirm_step(&mut state, step, &src, 'e')?;
    }
    state.record_aspen_grant(sample_grant(&state.plan.identity, &src))?;
    state.begin_step(
        super::GuestMoveStepKind::Restore,
        src.fence,
        src.placement_version,
    )?;
    state.observe_step(
        super::GuestMoveStepKind::Restore,
        super::GuestMoveStepObservation::Failed {
            cause: "cloud-hypervisor restore rejected".into(),
        },
    )?;
    assert_eq!(state.outcome, super::GuestMoveOutcome::RestoreFailedPaused);
    assert!(!state.source_retired());
    assert!(
        state
            .begin_step(
                super::GuestMoveStepKind::RetireSource,
                src.fence,
                src.placement_version
            )
            .is_err()
    );
    Ok(())
}

#[test]
fn chaos_regressions_mark_uncertain_order_terminal_absorption_and_reconcile_authority()
-> crate::types::CoreResult<()> {
    let src = source();
    let plan = super::plan_guest_move(&src, &request(&src, "host-b"), &destination("host-b"), &[])?;
    let mut state = super::GuestMoveState::new(plan)?;

    // 1. Out-of-order mark_step_uncertain must be refused (cannot jump straight to RetireSource).
    assert_eq!(
        state
            .mark_step_uncertain(super::GuestMoveStepKind::RetireSource, "partition")
            .err()
            .map(|e| e.code),
        Some("guest_move_order".into())
    );

    // 2. Marking Restore uncertain after Transfer (before grant) is valid, but reconciling Restore
    //    as Observed without an Aspen grant must be refused!
    for step in [
        super::GuestMoveStepKind::Pause,
        super::GuestMoveStepKind::Checkpoint,
        super::GuestMoveStepKind::Transfer,
    ] {
        confirm_step(&mut state, step, &src, 'e')?;
    }
    state.mark_step_uncertain(super::GuestMoveStepKind::Restore, "grant lost reply")?;
    assert_eq!(state.outcome, super::GuestMoveOutcome::Uncertain);
    assert_eq!(
        state
            .reconcile_step(
                super::GuestMoveStepKind::Restore,
                super::GuestMoveReconcileObservation::Observed { evidence: id('f') }
            )
            .err()
            .map(|e| e.code),
        Some("guest_move_missing_grant".into())
    );

    // 3. Once Restore fails (RestoreFailedPaused), terminal outcome is strictly absorbing:
    //    mark_step_uncertain, record_aspen_grant, and reconcile_step must all refuse!
    state.reconcile_step(
        super::GuestMoveStepKind::Restore,
        super::GuestMoveReconcileObservation::Failed {
            cause: "restore rejected".into(),
        },
    )?;
    assert_eq!(state.outcome, super::GuestMoveOutcome::RestoreFailedPaused);
    assert_eq!(
        state
            .mark_step_uncertain(super::GuestMoveStepKind::Reconnect, "late timeout")
            .err()
            .map(|e| e.code),
        Some("guest_move_halted".into())
    );
    assert_eq!(
        state
            .record_aspen_grant(sample_grant(&state.plan.identity, &src))
            .err()
            .map(|e| e.code),
        Some("guest_move_halted".into())
    );
    assert_eq!(state.outcome, super::GuestMoveOutcome::RestoreFailedPaused);
    Ok(())
}
