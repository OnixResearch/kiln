//! Comprehensive Wave L4 end-to-end guest-move tests:
//! - Live Unix-socket Cloud Hypervisor (`vm.pause` -> `vm.snapshot` -> Iroh QUIC Bao
//!   Merkle-chunk transfer -> `vm.restore` -> `vm.resume`) + live loopback Lattice
//!   `/v1/guest-reconnect/handoff` completing in `<2s` with exact freeze-time measurement.
//! - Host-agnostic `GuestOverlayEndpoint` IPv6/IPv4 identity preserved across move.
//! - Zero-loss `CodingAgentSessionHandoff` (PTY scrollback + `jj` `@` op ID + Aspen CAS
//!   tree digest + active Kiln claim leases) preserved byte-identically.
//! - `active_move = true` enabled in scheduler capabilities & guest-move overview when configured.
//! - Stale `(epoch, placement_fence)` rejected fail-closed by Raft fence and Lattice server.
//! - Tampered `CodingAgentSessionHandoff` rejected fail-closed before restore.

fn make_configured_active_move_service(
    dir: &std::path::Path,
    src_sock: &std::path::Path,
    dst_sock: &std::path::Path,
    src_snap: &std::path::Path,
    dst_snap: &std::path::Path,
    lattice_url: &str,
) -> Result<kiln_fleet::api::Service, String> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = dir.join("enrollment-live.json");
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let inventory_path = dir.join("inventory-live.json");
    std::fs::write(&inventory_path, br#"{"machines":[]}"#).map_err(|e| e.to_string())?;
    let db_path = dir.join("implementer-live.sqlite");
    let config_value = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "src-host",
        "listen": ["127.0.0.1:8096"],
        "peers": { "dst-host.local.": "dst-host", "arbiter-host.local.": "arbiter-host" },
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
        "cloud_hypervisor_endpoints": [
            {
                "machine": "src-host",
                "api_socket": src_sock,
                "snapshot_dir": src_snap,
                "max_slots": 4,
                "overlay_interface": "overlay-src0"
            },
            {
                "machine": "dst-host",
                "api_socket": dst_sock,
                "snapshot_dir": dst_snap,
                "max_slots": 4,
                "overlay_interface": "overlay-dst0"
            }
        ],
        "lattice_reconnect_endpoint": lattice_url,
        "aspen_placement_voters": ["src-host", "dst-host", "arbiter-host"]
    });
    let config: kiln_fleet::config::FleetConfig =
        serde_json::from_value(config_value).map_err(|e| e.to_string())?;
    assert!(
        config.active_move,
        "FleetConfig.active_move must default to true"
    );
    kiln_fleet::api::Service::new(config)
}

#[test]
fn live_iroh_bao_ch_and_lattice_e2e_preserves_overlay_and_coding_agent_under_2s()
-> Result<(), String> {
    let pair = crate::fixture::setup_live_pair("l4e2e", crate::mockch::RestoreMode::Succeed)?;
    let configured_service = make_configured_active_move_service(
        pair._dir.path(),
        &pair.src_server.socket_path,
        &pair.dst_server.socket_path,
        &pair.src_snap,
        &pair.dst_snap,
        &pair.lattice_server.endpoint_url(),
    )?;

    // Verify `active_move = true` in placement scheduler capabilities & guest-move overview!
    let caps = kiln_fleet::dispatch::placement::capabilities(&configured_service);
    assert!(
        caps.active_move,
        "expected scheduler capabilities active_move = true, got reason: {}",
        caps.active_move_reason
    );
    let overview = kiln_fleet::guest_move::guest_move_overview(&configured_service)?;
    assert!(overview.available, "expected overview.available = true");
    assert!(
        overview.prerequisites.iter().all(|p| p.satisfied),
        "expected all guest-move prerequisites satisfied: {:?}",
        overview.prerequisites
    );

    // Start real direct loopback Iroh QUIC Bao checkpoint server rooted at `pair.src_snap`,
    // authorized strictly for the destination client's EndpointId allowlist.
    let client_secret_key = iroh::SecretKey::from_bytes(&[0x42u8; 32]);
    let mut allowed_peers = std::collections::BTreeSet::new();
    allowed_peers.insert(client_secret_key.public());
    let iroh_server = kiln_fleet::guest_move::IrohBaoCheckpointServer::start_loopback(
        pair.src_snap.clone(),
        kiln_fleet::guest_move::MAX_CH_SNAPSHOT_FILES as u64,
        kiln_fleet::guest_move::MAX_CH_SNAPSHOT_BYTES,
        allowed_peers,
    )?;

    let mut store = configured_service
        .store
        .open(&std::collections::BTreeSet::new())?;
    let req = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('1')?,
        session: crate::fixture::id('2')?,
        fence: 17,
        placement_version: 4,
        destination: "dst-host".into(),
    };

    // Host-agnostic overlay guest identity (RFC 4193 ULA IPv6 + RFC 6598 overlay IPv4).
    let src_overlay = kiln_fleet_core::guest_move::GuestOverlayEndpoint::allocate(
        req.session.clone(),
        "src-host",
        req.placement_version,
        req.fence,
        "overlay-src0",
        true,
    )
    .map_err(|d| format!("{}: {}", d.code, d.message))?;
    let expected_dst_overlay = src_overlay
        .rebind_for_destination(
            "dst-host",
            req.placement_version + 1,
            req.fence,
            "overlay-dst0",
        )
        .map_err(|d| format!("{}: {}", d.code, d.message))?;

    // Zero-loss coding-agent session handoff: PTY scrollback + jj `@` op ID + Aspen CAS + Kiln claim leases.
    let pty_bytes = b"\x1b[32momp@guest\x1b[0m$ jj status\r\nWorking copy (@) : qkxy1234\r\nM crates/kiln-fleet/src/orchestrate/migration/vmm/image.rs\r\n".to_vec();
    let claim_leases = vec![
        kiln_fleet_core::guest_move::ClaimLeaseToken {
            claim_id: crate::fixture::id('a')?,
            scope: "OnixResearch/kiln crates/kiln-fleet".into(),
            fence_token: 42,
            lease_expires_ms: 999_000,
        },
        kiln_fleet_core::guest_move::ClaimLeaseToken {
            claim_id: crate::fixture::id('b')?,
            scope: "OnixResearch/kiln crates/kiln-hosted".into(),
            fence_token: 43,
            lease_expires_ms: 999_000,
        },
    ];
    let handoff = kiln_fleet_core::guest_move::CodingAgentSessionHandoff::seal(
        kiln_fleet_core::guest_move::CodingAgentHandoffInput {
            attempt: req.attempt.clone(),
            session: req.session.clone(),
            source_host: "src-host".into(),
            destination_host: "dst-host".into(),
            epoch: req.placement_version + 1,
            placement_fence: req.fence,
            pty_scrollback_bytes: pty_bytes.clone(),
            jj_op_id: "deadbeef0123456789abcdef01234567".into(),
            aspen_cas_tree_digest: crate::fixture::id('c')?,
            active_claims: claim_leases.clone(),
            overlay_endpoint: Some(expected_dst_overlay.clone()),
        },
    )
    .map_err(|d| format!("{}: {}", d.code, d.message))?;

    let mut provider = crate::fixture::build_provider(&pair, &req)?
        .with_iroh_source("src-host", iroh_server.endpoint_addr().clone())
        .with_iroh_client_key(client_secret_key)
        .with_overlay_endpoint(&req.session, src_overlay.clone())
        .with_coding_agent_handoff(handoff.clone());

    let plan = kiln_fleet::guest_move::preview_with_provider(
        &configured_service,
        &mut store,
        req.clone(),
        50_000,
        &provider,
    )?;
    let submit = crate::fixture::make_submit(&plan, &req);

    let wall_start = std::time::Instant::now();
    let status = kiln_fleet::guest_move::submit_with_provider(
        &configured_service,
        &mut store,
        submit,
        50_001,
        &mut provider,
    )?;
    let total_ms = wall_start.elapsed().as_millis();
    assert_eq!(
        status.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed,
        "unexpected migration status: {status:#?}"
    );
    assert!(status.source_retired);
    let freeze_ms = provider
        .last_freeze_duration_ms(&plan.identity)
        .ok_or_else(|| "missing measured freeze duration".to_owned())?;
    eprintln!(
        "L4A_E2E_METRICS: freeze_time_ms={freeze_ms} total_migration_ms={total_ms} (iroh_bao + unix_ch + live_lattice + molten_raft)"
    );
    assert!(
        freeze_ms < 2_000,
        "freeze time {freeze_ms}ms exceeded <2000ms SLO"
    );
    assert!(
        total_ms < 2_000,
        "total live migration time {total_ms}ms exceeded <2000ms SLO"
    );

    // Verify destination received exact CodingAgentSessionHandoff byte-identically!
    let dest_handoff = provider
        .verified_destination_handoff(&plan.identity)
        .ok_or_else(|| "missing verified destination coding-agent handoff".to_owned())?;
    assert_eq!(dest_handoff, &handoff);
    assert_eq!(dest_handoff.pty_scrollback_bytes, pty_bytes);
    assert_eq!(dest_handoff.jj_op_id, "deadbeef0123456789abcdef01234567");
    assert_eq!(dest_handoff.aspen_cas_tree_digest, crate::fixture::id('c')?);
    assert_eq!(dest_handoff.active_claims, claim_leases);

    // Verify host-agnostic overlay identity preserved byte-identically across hosts!
    let rebound = provider
        .rebound_overlay_endpoint(&plan.identity)
        .ok_or_else(|| "missing rebound overlay endpoint".to_owned())?;
    assert_eq!(rebound.overlay_ipv6, src_overlay.overlay_ipv6);
    assert_eq!(rebound.overlay_ipv4, src_overlay.overlay_ipv4);
    assert_eq!(rebound.route_attachment.host, "dst-host");
    assert_eq!(rebound.route_attachment.epoch, req.placement_version + 1);
    assert_eq!(rebound.route_attachment.placement_fence, req.fence);

    // Verify live Lattice server received the exact monotonic handoff + overlay + handoff digest!
    let lattice_reqs = pair.lattice_server.recorded_handoffs()?;
    assert_eq!(lattice_reqs.len(), 1);
    let recorded = lattice_reqs
        .first()
        .ok_or_else(|| "missing recorded Lattice handoff".to_owned())?;
    assert_eq!(recorded.target_epoch, req.placement_version + 1);
    assert_eq!(recorded.placement_fence, req.fence);
    assert_eq!(recorded.overlay_endpoint.as_ref(), Some(rebound));
    assert_eq!(
        recorded.coding_agent_handoff_digest.as_ref(),
        Some(&handoff.bundle_digest)
    );

    // Verify Cloud Hypervisor `PUT /api/v1/vm.restore` payload contains ONLY `source_url`
    // (strictly compatible with real Cloud Hypervisor `RestoreConfig` deny_unknown_fields).
    let dst_reqs = pair.dst_server.requests()?;
    let restore_req = dst_reqs
        .iter()
        .find(|r| r.path == "/api/v1/vm.restore")
        .ok_or_else(|| "missing vm.restore request".to_owned())?;
    let restore_json: serde_json::Value =
        serde_json::from_slice(&restore_req.body).map_err(|e| e.to_string())?;
    let restore_obj = restore_json
        .as_object()
        .ok_or_else(|| "vm.restore body must be JSON object".to_owned())?;
    assert_eq!(
        restore_obj.len(),
        1,
        "vm.restore must contain only source_url, got: {restore_obj:?}"
    );
    assert!(restore_obj.contains_key("source_url"));

    // Verify Raft commit index advanced (real consensus commits for grant + source fence!).
    assert!(provider.raft_fence().current_commit_index() >= 2);
    Ok(())
}

#[test]
fn explicit_raft_voters_required_and_symlink_socket_rejected_fail_closed() -> Result<(), String> {
    use kiln_fleet::guest_move::GuestMoveAdmission as _;

    let pair = crate::fixture::setup_live_pair("votersym", crate::mockch::RestoreMode::Succeed)?;

    // 1. Config with 2 CH endpoints + Lattice reconnect but EMPTY `aspen_placement_voters`
    //    must fail closed (`active_move = false`, `overview.available = false`).
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = pair._dir.path().join("enrollment-novoter.json");
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let inventory_path = pair._dir.path().join("inventory-novoter.json");
    std::fs::write(&inventory_path, br#"{"machines":[]}"#).map_err(|e| e.to_string())?;
    let cfg_val = serde_json::json!({
        "schema": "kiln.fleet.v1",
        "machine": "src-host",
        "listen": ["127.0.0.1:8097"],
        "peers": { "dst-host.local.": "dst-host" },
        "operators": ["src-host"],
        "tailscale": pair._dir.path().join("tailscale"),
        "implementer": {
            "database": pair._dir.path().join("novoter.sqlite"),
            "enrollment": enrollment_path,
        },
        "inventory": inventory_path,
        "swarm": null,
        "capture": null,
        "policy": {},
        "dispatch": { "enabled": false, "kinds": [] },
        "authority_operator": "src-host",
        "cloud_hypervisor_endpoints": [
            {
                "machine": "src-host",
                "api_socket": pair.src_server.socket_path,
                "snapshot_dir": pair.src_snap,
                "max_slots": 4
            },
            {
                "machine": "dst-host",
                "api_socket": pair.dst_server.socket_path,
                "snapshot_dir": pair.dst_snap,
                "max_slots": 4
            }
        ],
        "lattice_reconnect_endpoint": pair.lattice_server.endpoint_url()
    });
    let cfg: kiln_fleet::config::FleetConfig =
        serde_json::from_value(cfg_val).map_err(|e| e.to_string())?;
    let svc = kiln_fleet::api::Service::new(cfg)?;
    assert!(!kiln_fleet::dispatch::placement::capabilities(&svc).active_move);
    assert!(!kiln_fleet::guest_move::guest_move_overview(&svc)?.available);

    // 2. Symlink pointing at a real Unix socket must be refused fail-closed!
    let symlink_sock = pair._dir.path().join("symlink-ch.sock");
    std::os::unix::fs::symlink(&pair.src_server.socket_path, &symlink_sock)
        .map_err(|e| e.to_string())?;
    let symlink_provider = kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider::new([
        kiln_fleet::guest_move::CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: symlink_sock,
            snapshot_dir: pair.src_snap.clone(),
            max_slots: 4,
            overlay_interface: None,
        },
        kiln_fleet::guest_move::CloudHypervisorEndpoint {
            machine: "dst-host".into(),
            api_socket: pair.dst_server.socket_path.clone(),
            snapshot_dir: pair.dst_snap.clone(),
            max_slots: 4,
            overlay_interface: None,
        },
    ])?
    .with_lattice_reconnect(
        kiln_fleet::guest_move::LiveLatticeGuestReconnectAdapter::new(
            kiln_fleet::guest_move::LatticeReconnectTarget::Tcp(pair.lattice_server.addr),
        ),
    );
    let sym_err = symlink_provider
        .check_available()
        .err()
        .ok_or_else(|| "expected symlink api_socket to fail closed".to_owned())?;
    assert!(
        sym_err.contains("symlink"),
        "expected symlink refusal diagnostic, got: {sym_err}"
    );
    Ok(())
}

#[test]
fn stale_epoch_and_placement_fence_rejected_fail_closed_by_raft_and_lattice() -> Result<(), String>
{
    // Case A: Stale fence rejected by MoltenRaftPlacementFence before destination restore!
    let pair_a = crate::fixture::setup_live_pair("straft", crate::mockch::RestoreMode::Succeed)?;
    let mut store_a = pair_a
        .service
        .store
        .open(&std::collections::BTreeSet::new())?;
    let req_a = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('3')?,
        session: crate::fixture::id('4')?,
        fence: 8,
        placement_version: 2,
        destination: "dst-host".into(),
    };
    let mut provider_a = crate::fixture::build_provider(&pair_a, &req_a)?;
    let plan_a = kiln_fleet::guest_move::preview_with_provider(
        &pair_a.service,
        &mut store_a,
        req_a.clone(),
        60_000,
        &provider_a,
    )?;
    // Contending host commits a higher (epoch=3, fence=99) placement lock via Raft!
    provider_a.raft_fence_mut().commit_contending_placement(
        &req_a.attempt,
        &req_a.session,
        "contender-host",
        3,
        99,
    )?;
    let status_a = kiln_fleet::guest_move::submit_with_provider(
        &pair_a.service,
        &mut store_a,
        crate::fixture::make_submit(&plan_a, &req_a),
        60_001,
        &mut provider_a,
    )?;
    assert_eq!(
        status_a.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Aborted
    );
    assert!(!status_a.source_retired);
    assert!(
        pair_a.dst_server.paths()?.is_empty(),
        "stale Raft fence must block vm.restore on destination"
    );
    assert!(
        pair_a.lattice_server.recorded_handoffs()?.is_empty(),
        "stale Raft fence must block Lattice handoff"
    );

    // Case B: Stale (epoch, fence) rejected fail-closed by live Lattice server (HTTP 409)!
    let pair_b = crate::fixture::setup_live_pair("stlat", crate::mockch::RestoreMode::Succeed)?;
    let mut store_b = pair_b
        .service
        .store
        .open(&std::collections::BTreeSet::new())?;
    let req_b = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('5')?,
        session: crate::fixture::id('6')?,
        fence: 10,
        placement_version: 3,
        destination: "dst-host".into(),
    };
    // Lattice already committed (epoch=4, fence=10), so target_epoch=4, fence=10 is stale!
    pair_b
        .lattice_server
        .seed_watermark(&req_b.attempt, &req_b.session, 4, 10)?;
    let mut provider_b = crate::fixture::build_provider(&pair_b, &req_b)?;
    let plan_b = kiln_fleet::guest_move::preview_with_provider(
        &pair_b.service,
        &mut store_b,
        req_b.clone(),
        70_000,
        &provider_b,
    )?;
    let status_b = kiln_fleet::guest_move::submit_with_provider(
        &pair_b.service,
        &mut store_b,
        crate::fixture::make_submit(&plan_b, &req_b),
        70_001,
        &mut provider_b,
    )?;
    assert_ne!(
        status_b.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed
    );
    assert!(
        !status_b.source_retired,
        "source must NEVER retire when Lattice rejects stale (epoch, placement_fence)"
    );
    let reconnect_idx =
        usize::try_from(kiln_fleet_core::guest_move::GuestMoveStepKind::Reconnect.index())
            .map_err(|_| "reconnect index overflow".to_owned())?;
    let reconnect_step = status_b
        .steps
        .get(reconnect_idx)
        .ok_or_else(|| "missing reconnect step".to_owned())?;
    assert_eq!(
        reconnect_step.status,
        kiln_fleet_core::guest_move::GuestMoveStepStatus::Failed
    );
    let diag = reconnect_step
        .diagnostic
        .as_deref()
        .ok_or_else(|| "missing reconnect failure diagnostic".to_owned())?;
    assert!(
        diag.contains("guest_move_stale_fence") || diag.contains("409"),
        "expected stale fence diagnostic, got: {diag}"
    );
    Ok(())
}

#[test]
fn tampered_coding_agent_handoff_aborts_before_restore_and_rolls_back_source() -> Result<(), String>
{
    let pair = crate::fixture::setup_live_pair("thandoff", crate::mockch::RestoreMode::Succeed)?;
    let mut store = pair
        .service
        .store
        .open(&std::collections::BTreeSet::new())?;
    let req = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: crate::fixture::id('9')?,
        session: crate::fixture::id('a')?,
        fence: 12,
        placement_version: 5,
        destination: "dst-host".into(),
    };
    let mut handoff = kiln_fleet_core::guest_move::CodingAgentSessionHandoff::seal(
        kiln_fleet_core::guest_move::CodingAgentHandoffInput {
            attempt: req.attempt.clone(),
            session: req.session.clone(),
            source_host: "src-host".into(),
            destination_host: "dst-host".into(),
            epoch: req.placement_version + 1,
            placement_fence: req.fence,
            pty_scrollback_bytes: b"legit pty scrollback".to_vec(),
            jj_op_id: "0123456789abcdef0123456789abcdef".into(),
            aspen_cas_tree_digest: crate::fixture::id('d')?,
            active_claims: vec![],
            overlay_endpoint: None,
        },
    )
    .map_err(|d| format!("{}: {}", d.code, d.message))?;
    // Corrupt PTY scrollback bytes after sealing.
    handoff.pty_scrollback_bytes.push(b'X');

    let mut provider =
        crate::fixture::build_provider(&pair, &req)?.with_coding_agent_handoff(handoff);
    let plan = kiln_fleet::guest_move::preview_with_provider(
        &pair.service,
        &mut store,
        req.clone(),
        80_000,
        &provider,
    )?;
    let status = kiln_fleet::guest_move::submit_with_provider(
        &pair.service,
        &mut store,
        crate::fixture::make_submit(&plan, &req),
        80_001,
        &mut provider,
    )?;
    assert_eq!(
        status.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Aborted
    );
    assert!(!status.source_retired);
    assert!(
        pair.dst_server.paths()?.is_empty(),
        "tampered coding-agent handoff must never invoke destination vm.restore"
    );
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

fn seed_running_guest_session(
    service: &kiln_fleet::api::Service,
    source_host: &str,
    now_ms: u64,
) -> Result<(kiln_fleet_core::FleetSession, kiln_implementer::Implementer), String> {
    let mut store = service.store.open_coordinator()?;
    let work = kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.to_owned(),
        revision: 1,
        actor: "operator".to_owned(),
        repository: "onixresearch/kiln".to_owned(),
        project: "kiln".to_owned(),
        base: Some(
            kiln_types::ExternalRef::new("git", "commit", &"1".repeat(40))
                .map_err(|error| format!("{error:?}"))?,
        ),
        title: "Persistent live guest move test".to_owned(),
        requested_outcome: "implement".to_owned(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "accepted".to_owned(),
            statement: "verified".to_owned(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".to_owned()],
        permitted_effects: std::collections::BTreeSet::from([
            "write_source".to_owned(),
            kiln_impl_core::INTERACTIVE_AGENT_EFFECT.to_owned(),
        ]),
        verification_profile: crate::fixture::id('9')?,
        budget: kiln_impl_core::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 60,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::GitHubIssue,
            source: kiln_types::ExternalRef::new("github", "issue", "onixresearch/kiln#777")
                .map_err(|error| format!("{error:?}"))?,
            native_id: "onixresearch/kiln#777".to_owned(),
            version: crate::fixture::id('2')?,
        }],
    };
    store.admit(&work, None)?;
    let attempt = store
        .claim_next(now_ms, kiln_impl_core::DEFAULT_LEASE_MS)?
        .ok_or_else(|| "work not claimed".to_owned())?;
    let session = store.fleet_bind_session(
        kiln_fleet_core::Placement {
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            work: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            machine: source_host.to_owned(),
            kind: "omp".to_owned(),
        },
        now_ms,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Started {
            agent_name: "kiln-omp-live".to_owned(),
            workspace: kiln_fleet_core::SessionWorkspace::new(
                "kiln-live-1",
                "pane-live-1",
                "/srv/worktrees/live-guest",
                "kiln/live-guest",
                &"a".repeat(40),
            )
            .map_err(|error| format!("{error:?}"))?,
        },
        now_ms,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Prompted,
        now_ms,
    )?;
    store.fleet_observe(
        &session.identity,
        kiln_fleet_core::Observation::Status {
            status: kiln_fleet_core::AgentStatus::Working,
        },
        now_ms,
    )?;
    Ok((session, store))
}

#[test]
fn service_persists_live_provider_raft_fence_lattice_watermark_and_checkpoint_ledger_across_calls()
-> Result<(), String> {
    let pair = crate::fixture::setup_live_pair("persist", crate::mockch::RestoreMode::Succeed)?;
    let configured_service = make_configured_active_move_service(
        pair._dir.path(),
        &pair.src_server.socket_path,
        &pair.dst_server.socket_path,
        &pair.src_snap,
        &pair.dst_snap,
        &pair.lattice_server.endpoint_url(),
    )?;

    let (session, mut store) = seed_running_guest_session(&configured_service, "src-host", 90_000)?;
    let provider_before = configured_service
        .live_guest_move_provider()?
        .ok_or_else(|| "expected configured service to initialize live provider".to_owned())?;

    // Call 1: preview -> submit against `configured_service` (no custom provider injection).
    let req_first = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: session.attempt.clone(),
        session: session.identity.clone(),
        fence: session.fence,
        placement_version: 4,
        destination: "dst-host".into(),
    };
    let plan_first = kiln_fleet::guest_move::preview_guest_move(
        &configured_service,
        &mut store,
        req_first.clone(),
        90_001,
    )?;
    let status_first = kiln_fleet::guest_move::submit_guest_move(
        &configured_service,
        &mut store,
        crate::fixture::make_submit(&plan_first, &req_first),
        90_002,
    )?;
    assert_eq!(
        status_first.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed,
        "first live move should complete: {status_first:#?}"
    );
    assert!(status_first.source_retired);

    // `guest_move_overview` must observe the persisted move and advanced Raft commit index.
    let overview = kiln_fleet::guest_move::guest_move_overview(&configured_service)?;
    assert!(overview.available);
    assert_eq!(overview.moves.len(), 1);
    let raft_prereq = overview
        .prerequisites
        .iter()
        .find(|p| p.id == "fence-guest-placement-ownership")
        .ok_or_else(|| "missing Raft prerequisite".to_owned())?;
    assert!(raft_prereq.satisfied);
    assert!(
        raft_prereq.detail.contains("commit_index="),
        "expected live Raft commit_index in overview detail, got: {}",
        raft_prereq.detail
    );

    // Inspect the exact same `Arc` persistent provider on `Service`:
    // Raft fence watermark, Lattice reconnect watermark, and checkpoint receipt MUST persist!
    let provider_after = configured_service
        .live_guest_move_provider()?
        .ok_or_else(|| "expected persistent live provider".to_owned())?;
    assert!(
        std::sync::Arc::ptr_eq(&provider_before, &provider_after),
        "Service must reuse the exact same Arc persistent live guest-move provider"
    );
    let commit_index_after_first = {
        let guard = provider_after
            .lock()
            .map_err(|_| "live provider lock poisoned".to_owned())?;
        let commit_idx = guard.raft_fence().current_commit_index();
        assert!(commit_idx >= 2);
        assert_eq!(
            guard
                .raft_fence()
                .lock_owner(&session.attempt, &session.identity),
            Some("dst-host")
        );
        assert_eq!(
            guard
                .raft_fence()
                .committed_watermark(&session.attempt, &session.identity),
            Some((5, session.fence))
        );
        let lattice = guard
            .lattice_reconnect()
            .ok_or_else(|| "missing persistent Lattice reconnect adapter".to_owned())?;
        assert_eq!(
            lattice.committed_watermark(&session.attempt, &session.identity),
            Some((5, session.fence))
        );
        let receipt = guard
            .last_checkpoint_receipt(&plan_first.identity)
            .ok_or_else(|| "missing persisted checkpoint receipt after first move".to_owned())?;
        assert_eq!(receipt.move_id, plan_first.identity);
        assert!(receipt.file_count >= 3);
        commit_idx
    };

    let src_paths_after_first = pair.src_server.paths()?;
    let lattice_count_after_first = pair.lattice_server.recorded_handoffs()?.len();
    assert_eq!(lattice_count_after_first, 1);

    // Since authoritative Raft ownership is now on `dst-host`, previewing a move targeting
    // `dst-host` again fails closed with `guest_move_same_host`.
    let same_host_err = kiln_fleet::guest_move::preview_guest_move(
        &configured_service,
        &mut store,
        kiln_fleet_core::guest_move::GuestMoveRequest {
            attempt: session.attempt.clone(),
            session: session.identity.clone(),
            fence: session.fence,
            placement_version: 5,
            destination: "dst-host".into(),
        },
        90_005,
    )
    .err()
    .ok_or_else(|| "expected preview to same authoritative host to fail closed".to_owned())?;
    assert!(
        same_host_err.contains("guest_move_same_host"),
        "expected guest_move_same_host, got: {same_host_err}"
    );

    // Call 2: sequential API call against the SAME `Service` with a stale epoch
    // (`dst-host` -> `src-host`, `placement_version = 3` -> `target_placement_version = 4 <= committed 5`).
    // MUST be rejected fail-closed by the persistent Raft fence BEFORE destination restore,
    // AND its rollback MUST NOT revoke Call 1's live committed Raft lock on `dst-host`!
    let req_stale = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: session.attempt.clone(),
        session: session.identity.clone(),
        fence: session.fence,
        placement_version: 3,
        destination: "src-host".into(),
    };
    let plan_stale = kiln_fleet::guest_move::preview_guest_move(
        &configured_service,
        &mut store,
        req_stale.clone(),
        90_010,
    )?;
    assert_eq!(plan_stale.source_host, "dst-host");
    assert_ne!(plan_stale.identity, plan_first.identity);
    let status_stale = kiln_fleet::guest_move::submit_guest_move(
        &configured_service,
        &mut store,
        crate::fixture::make_submit(&plan_stale, &req_stale),
        90_011,
    )?;
    assert_eq!(
        status_stale.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Aborted,
        "stale second move must abort fail-closed: {status_stale:#?}"
    );
    assert!(!status_stale.source_retired);

    let restore_idx =
        usize::try_from(kiln_fleet_core::guest_move::GuestMoveStepKind::Restore.index())
            .map_err(|_| "restore step index overflow".to_owned())?;
    let restore_step = status_stale
        .steps
        .get(restore_idx)
        .ok_or_else(|| "missing restore step in stale move".to_owned())?;
    assert_eq!(
        restore_step.status,
        kiln_fleet_core::guest_move::GuestMoveStepStatus::Failed
    );
    let restore_diag = restore_step
        .diagnostic
        .as_deref()
        .ok_or_else(|| "missing stale fence diagnostic".to_owned())?;
    assert!(
        restore_diag.contains("guest_move_stale_fence"),
        "expected guest_move_stale_fence diagnostic, got: {restore_diag}"
    );

    // Destination VMM (`src-host`) and Lattice server must NOT receive any calls for the stale move.
    assert_eq!(
        pair.src_server.paths()?,
        src_paths_after_first,
        "persistent Raft fence must block destination vm.restore on stale second call"
    );
    assert_eq!(
        pair.lattice_server.recorded_handoffs()?.len(),
        lattice_count_after_first,
        "persistent Raft fence must block Lattice handoff on stale second call"
    );
    assert_eq!(
        pair.dst_server.paths()?.last(),
        Some(&("PUT".to_owned(), "/api/v1/vm.resume".to_owned())),
        "stale move aborted before restore must cleanly roll back active source (dst-host) with vm.resume"
    );

    // CRITICAL B1 CHECK: Call 2's rollback MUST NOT revoke Call 1's live committed Raft lock
    // or advance `commit_index` with a spurious revocation!
    {
        let guard = provider_after
            .lock()
            .map_err(|_| "live provider lock poisoned".to_owned())?;
        assert_eq!(
            guard
                .raft_fence()
                .lock_owner(&session.attempt, &session.identity),
            Some("dst-host"),
            "rejected stale Call 2 must NEVER revoke Call 1's committed Raft lock"
        );
        assert_eq!(
            guard.raft_fence().current_commit_index(),
            commit_index_after_first,
            "rejected stale Call 2 must NOT commit a spurious Raft revocation"
        );
        assert_eq!(
            guard
                .raft_fence()
                .committed_watermark(&session.attempt, &session.identity),
            Some((5, session.fence))
        );
    }

    // Call 3: subsequent legitimate move (`dst-host` -> `src-host`) at a strictly newer epoch
    // (`placement_version = 5` -> `target_placement_version = 6 > 5`) MUST succeed cleanly
    // because Call 1's committed Raft ownership was preserved intact!
    let req_third = kiln_fleet_core::guest_move::GuestMoveRequest {
        attempt: session.attempt.clone(),
        session: session.identity.clone(),
        fence: session.fence,
        placement_version: 5,
        destination: "src-host".into(),
    };
    let plan_third = kiln_fleet::guest_move::preview_guest_move(
        &configured_service,
        &mut store,
        req_third.clone(),
        90_020,
    )?;
    assert_eq!(plan_third.source_host, "dst-host");
    let status_third = kiln_fleet::guest_move::submit_guest_move(
        &configured_service,
        &mut store,
        crate::fixture::make_submit(&plan_third, &req_third),
        90_021,
    )?;
    assert_eq!(
        status_third.outcome,
        kiln_fleet_core::guest_move::GuestMoveOutcome::Completed,
        "subsequent legitimate Call 3 at newer epoch must complete: {status_third:#?}"
    );
    assert!(status_third.source_retired);

    let lattice_count_after_third = pair.lattice_server.recorded_handoffs()?.len();
    assert_eq!(lattice_count_after_third, 2);
    {
        let guard = provider_after
            .lock()
            .map_err(|_| "live provider lock poisoned".to_owned())?;
        assert_eq!(
            guard
                .raft_fence()
                .lock_owner(&session.attempt, &session.identity),
            Some("src-host")
        );
        assert!(guard.raft_fence().current_commit_index() >= commit_index_after_first + 2);
        assert_eq!(
            guard
                .raft_fence()
                .committed_watermark(&session.attempt, &session.identity),
            Some((6, session.fence))
        );
        let lattice = guard
            .lattice_reconnect()
            .ok_or_else(|| "missing persistent Lattice reconnect adapter".to_owned())?;
        assert_eq!(
            lattice.committed_watermark(&session.attempt, &session.identity),
            Some((6, session.fence))
        );
        assert!(
            guard
                .last_checkpoint_receipt(&plan_first.identity)
                .is_some()
        );
        assert!(
            guard
                .last_checkpoint_receipt(&plan_third.identity)
                .is_some()
        );
    }

    // Also verify the persistent Lattice adapter itself fails closed locally on stale watermark
    // without issuing any network traffic to `pair.lattice_server`.
    {
        let mut guard = provider_after
            .lock()
            .map_err(|_| "live provider lock poisoned".to_owned())?;
        let lattice = guard
            .lattice_reconnect_mut()
            .ok_or_else(|| "missing persistent Lattice reconnect adapter".to_owned())?;
        let stale_grant = kiln_fleet_core::guest_move::DestinationPlacementGrant {
            plan: plan_stale.identity.clone(),
            attempt: session.attempt.clone(),
            session: session.identity.clone(),
            fence: session.fence,
            source_host: "dst-host".into(),
            source_placement_version: 3,
            destination_host: "src-host".into(),
            destination_placement_version: 4,
            grant_id: crate::fixture::id('7')?,
            source_resources_fenced: crate::fixture::id('8')?,
        };
        let reply = lattice.handoff(&plan_stale, &stale_grant, None, None)?;
        match reply {
            kiln_fleet::guest_move::ProviderStepReply::Failed { cause } => {
                assert!(
                    cause.contains("guest_move_stale_fence"),
                    "expected local Lattice watermark rejection, got: {cause}"
                );
            }
            other => {
                return Err(format!(
                    "expected persistent Lattice watermark to reject stale handoff fail-closed, got: {other:?}"
                ));
            }
        }
    }
    assert_eq!(
        pair.lattice_server.recorded_handoffs()?.len(),
        lattice_count_after_third,
        "local persistent Lattice watermark must fail closed before any HTTP request"
    );
    Ok(())
}
