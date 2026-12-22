use kiln_fleet::guest_move::GuestMoveAdmission as _;

fn assert_tampered_abort_state(
    pair: &crate::fixture::LivePair,
    plan_id: &kiln_types::ContentId,
    status: &kiln_fleet::guest_move::GuestMoveStatus,
) -> Result<(), String> {
    assert_eq!(
        status.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Aborted
    );
    assert!(!status.source_retired);

    let transfer_idx =
        usize::try_from(kiln_fleet_core::guest_move::GuestMoveStepKind::Transfer.index())
            .map_err(|_| "transfer step index overflow".to_owned())?;
    let transfer_step = status
        .steps
        .get(transfer_idx)
        .ok_or_else(|| "missing transfer step".to_owned())?;
    assert_eq!(
        transfer_step.status,
        kiln_fleet_core::guest_move::GuestMoveStepStatus::Failed
    );
    let diag = transfer_step
        .diagnostic
        .as_deref()
        .ok_or_else(|| "missing transfer failure diagnostic".to_owned())?;
    assert!(
        diag.contains("guest_move_checkpoint_tampered"),
        "expected tampered digest diagnostic, got: {diag}"
    );

    assert!(pair.dst_server.paths()?.is_empty());
    assert!(!pair.dst_snap.join(plan_id.as_str()).exists());
    assert_eq!(
        pair.src_server.paths()?,
        vec![
            ("PUT".into(), "/api/v1/vm.pause".into()),
            ("PUT".into(), "/api/v1/vm.snapshot".into()),
            ("PUT".into(), "/api/v1/vm.resume".into()),
        ]
    );
    Ok(())
}

#[test]
fn live_ch_provider_aborts_before_destination_restore_on_tampered_snapshot_digest()
-> Result<(), String> {
    let pair = crate::fixture::setup_live_pair("tamper", crate::mockch::RestoreMode::Succeed)?;
    let mut store = pair
        .service
        .store
        .open(&std::collections::BTreeSet::new())?;

    let req = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('7')?,
        session: crate::fixture::id('8')?,
        fence: 11,
        placement_version: 3,
        destination: "dst-host".into(),
    };
    let inner = crate::fixture::build_provider(&pair, &req)?;
    let mut provider = crate::tamper::TamperingProvider {
        inner,
        source_snapshot_root: pair.src_snap.clone(),
    };

    let plan = kiln_fleet::guest_move::preview_with_provider(
        &pair.service,
        &mut store,
        req.clone(),
        30_000,
        &provider,
    )?;
    let submit = crate::fixture::make_submit(&plan, &req);
    let status = kiln_fleet::guest_move::submit_with_provider(
        &pair.service,
        &mut store,
        submit,
        30_001,
        &mut provider,
    )?;
    assert_tampered_abort_state(&pair, &plan.identity, &status)
}

fn assert_empty_provider_fails_closed(
    service: &kiln_fleet::api::Service,
    store: &mut kiln_implementer::Implementer,
    req: &kiln_fleet_core::guest_move::GuestMoveRequest,
) -> Result<(), String> {
    let mut empty_provider = kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider::empty()?;
    let avail_err = empty_provider
        .check_available()
        .err()
        .ok_or_else(|| "expected empty provider to fail closed".to_owned())?;
    assert!(
        avail_err.contains("fleet_placement_unavailable"),
        "unexpected error: {avail_err}"
    );
    let preview_err = kiln_fleet::guest_move::preview_with_provider(
        service,
        store,
        req.clone(),
        40_000,
        &empty_provider,
    )
    .err()
    .ok_or_else(|| "expected preview to fail closed".to_owned())?;
    assert!(preview_err.contains("fleet_placement_unavailable"));

    let submit_err = kiln_fleet::guest_move::submit_with_provider(
        service,
        store,
        kiln_fleet_core::guest_move::GuestMoveSubmit {
            plan: crate::fixture::id('9')?,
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
    Ok(())
}

fn assert_invalid_endpoint_and_default_providers(dir: &std::path::Path) -> Result<(), String> {
    let single_endpoint_provider =
        kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider::new([
            kiln_fleet::guest_move::CloudHypervisorEndpoint {
                machine: "src-host".into(),
                api_socket: dir.join("does-not-exist.sock"),
                snapshot_dir: dir.join("snap-src"),
                max_slots: 2,
                overlay_interface: None,
            },
        ])?;
    let single_err = single_endpoint_provider
        .check_available()
        .err()
        .ok_or_else(|| "expected single-endpoint provider to fail closed".to_owned())?;
    assert!(
        single_err.contains("at least 2 Cloud Hypervisor endpoints"),
        "unexpected single-endpoint error: {single_err}"
    );

    let missing_socket_provider = kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider::new([
        kiln_fleet::guest_move::CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: dir.join("does-not-exist-src.sock"),
            snapshot_dir: dir.join("snap-src"),
            max_slots: 2,
            overlay_interface: None,
        },
        kiln_fleet::guest_move::CloudHypervisorEndpoint {
            machine: "dst-host".into(),
            api_socket: dir.join("does-not-exist-dst.sock"),
            snapshot_dir: dir.join("snap-dst"),
            max_slots: 2,
            overlay_interface: None,
        },
    ])?;
    let missing_err = missing_socket_provider
        .check_available()
        .err()
        .ok_or_else(|| "expected missing socket to fail closed".to_owned())?;
    assert!(
        missing_err.contains("API socket missing"),
        "unexpected missing socket error: {missing_err}"
    );

    let traversal_err = kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider::new([
        kiln_fleet::guest_move::CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: dir.join("ok.sock"),
            snapshot_dir: std::path::PathBuf::from("/tmp/snap/../escape"),
            max_slots: 2,
            overlay_interface: None,
        },
    ])
    .err()
    .ok_or_else(|| "expected path traversal rejection".to_owned())?;
    assert!(traversal_err.contains("traversal"));

    let default_err = kiln_fleet::guest_move::UnavailableGuestMoveProvider
        .check_available()
        .err()
        .ok_or_else(|| "expected default provider to fail closed".to_owned())?;
    assert!(default_err.contains("guest_move_unsupported"));
    Ok(())
}

#[test]
fn unconfigured_ch_provider_fails_closed_before_any_socket_io() -> Result<(), String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service = crate::fixture::make_service(dir.path())?;
    let mut store = service.store.open(&std::collections::BTreeSet::new())?;
    let req = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('a')?,
        session: crate::fixture::id('b')?,
        fence: 1,
        placement_version: 1,
        destination: "dst-host".into(),
    };
    assert_empty_provider_fails_closed(&service, &mut store, &req)?;
    assert_invalid_endpoint_and_default_providers(dir.path())
}
