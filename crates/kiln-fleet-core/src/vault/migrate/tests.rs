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

#[test]
fn overlay_endpoint_preserves_host_agnostic_identity_and_enforces_monotonic_rebind()
-> crate::types::CoreResult<()> {
    let ep = super::GuestOverlayEndpoint::allocate(id('9'), "host-a", 1, 5, "tap-guest0", true)?;
    ep.validate()?;
    assert!(ep.overlay_ipv6.starts_with("fd6b:696c:6e00:"));
    assert!(
        ep.overlay_ipv4
            .as_deref()
            .is_some_and(|v4| v4.starts_with("10.240."))
    );

    // Same-host rebind or stale epoch/fence must fail closed.
    assert!(ep.rebind_for_destination("host-a", 2, 5, "tap-b").is_err());
    assert!(ep.rebind_for_destination("host-b", 1, 5, "tap-b").is_err());
    assert!(ep.rebind_for_destination("host-b", 2, 4, "tap-b").is_err());

    let rebound = ep.rebind_for_destination("host-b", 2, 5, "tap-guest0-b")?;
    rebound.validate()?;
    assert_eq!(rebound.guest_id, ep.guest_id);
    assert_eq!(rebound.overlay_ipv6, ep.overlay_ipv6);
    assert_eq!(rebound.overlay_ipv4, ep.overlay_ipv4);
    assert_eq!(rebound.route_attachment.host, "host-b");
    assert_eq!(rebound.route_attachment.epoch, 2);
    assert_ne!(rebound.binding_digest, ep.binding_digest);

    // Reject Tailscale CGNAT, static per-host /24 bridge subnets, and non-canonical IPv4/IPv6 forms.
    for bad_ipv4 in [
        "192.168.100.42",
        "172.16.1.2",
        "100.96.1.2",
        "100.110.43.11",
        "10.240.1.0",
        "10.240.1.255",
        "010.240.1.1",
        "10.240.01.2",
        "+10.240.1.2",
        "10.240.-1.2",
        "8.8.8.8",
    ] {
        let mut bad = rebound.clone();
        bad.overlay_ipv4 = Some(bad_ipv4.into());
        assert!(bad.validate().is_err(), "expected IPv4 refusal: {bad_ipv4}");
    }
    for bad_ipv6 in [
        "fd:0:0:0:0:0:0:1",
        "fd1:0:0:0:0:0:0:1",
        "fe80:0:0:0:0:0:0:1",
        "fd00:0:0:0:0:0:0:zzzz",
        "fd7a:115c:a1e0:0000:0000:0000:0000:0001",
    ] {
        let mut bad = rebound.clone();
        bad.overlay_ipv6 = bad_ipv6.into();
        assert!(bad.validate().is_err(), "expected IPv6 refusal: {bad_ipv6}");
    }
    Ok(())
}

#[test]
fn aspen_native_reconnect_fabric_admits_private_and_rejects_tailscale_and_wan() {
    for allowed in [
        "192.168.1.252:9436",
        "10.10.10.2:18080",
        "10.240.1.5:18080",
        "172.16.4.10:18080",
        "[fd6b:696c:6e00::1]:18080",
        "127.0.0.1:18080",
        "[::1]:18080",
    ] {
        let raw = alloc::format!("http://{allowed}");
        let parsed = super::parse_aspen_native_http_reconnect_addr(&raw, allowed);
        assert!(parsed.is_ok(), "expected Aspen-native admission: {allowed}");
    }

    for rejected in [
        "100.110.43.11:18080",
        "100.64.0.1:18080",
        "[fd7a:115c:a1e0::1]:18080",
        "[::ffff:100.110.43.11]:18080",
        "aspen3.bison-tailor.ts.net:18080",
        "node.ts.net:18080",
        "8.8.8.8:18080",
        "[2001:4860:4860::8888]:18080",
        "0.0.0.0:18080",
        "169.254.1.1:18080",
        "[fe80::1]:18080",
        "127.0.0.1:0",
    ] {
        let raw = alloc::format!("http://{rejected}");
        let parsed = super::parse_aspen_native_http_reconnect_addr(&raw, rejected);
        assert!(
            parsed.is_err(),
            "expected fail-closed refusal for {rejected}"
        );
    }
}

#[test]
fn coding_agent_session_handoff_seals_verifies_and_rejects_tampering()
-> crate::types::CoreResult<()> {
    let src = source();
    let plan = super::plan_guest_move(&src, &request(&src, "host-b"), &destination("host-b"), &[])?;
    let initial_overlay = super::GuestOverlayEndpoint::allocate(
        src.session.clone(),
        &src.source_host,
        src.placement_version,
        src.fence,
        "vsock-10240",
        true,
    )?;
    let dest_overlay = initial_overlay.rebind_for_destination(
        &plan.request.destination,
        plan.target_placement_version,
        plan.request.fence,
        "vsock-10240",
    )?;
    let pty = b"$ cargo test -p kiln-fleet\r\ntest result: ok. 42 passed\r\n".to_vec();
    let handoff = super::CodingAgentSessionHandoff::seal(super::CodingAgentHandoffInput {
        attempt: src.attempt.clone(),
        session: src.session.clone(),
        source_host: src.source_host.clone(),
        destination_host: plan.request.destination.clone(),
        epoch: plan.target_placement_version,
        placement_fence: plan.request.fence,
        pty_scrollback_bytes: pty.clone(),
        jj_op_id: "0123456789abcdef0123456789abcdef".into(),
        aspen_cas_tree_digest: id('c'),
        active_claims: alloc::vec![super::ClaimLeaseToken {
            claim_id: id('d'),
            scope: "OnixResearch/kiln crates/kiln-fleet".into(),
            fence_token: 7,
            lease_expires_ms: 90_000,
        }],
        overlay_endpoint: Some(dest_overlay),
    })?;
    handoff.verify_against_plan(&plan)?;
    assert_eq!(handoff.pty_scrollback_bytes, pty);

    // Tampered PTY scrollback must fail closed.
    let mut tampered_pty = handoff.clone();
    tampered_pty.pty_scrollback_bytes.push(b'!');
    assert!(tampered_pty.verify_against_plan(&plan).is_err());

    // Stale fence/epoch must fail closed.
    assert!(
        handoff
            .verify(
                &src.attempt,
                &src.session,
                plan.target_placement_version - 1,
                plan.request.fence
            )
            .is_err()
    );
    assert!(
        handoff
            .verify(
                &src.attempt,
                &src.session,
                plan.target_placement_version,
                plan.request.fence + 1
            )
            .is_err()
    );
    Ok(())
}
