pub fn id(ch: char) -> Result<kiln_types::ContentId, String> {
    kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
        .map_err(|error| format!("{error:?}"))
}

pub fn test_profile() -> Result<kiln_fleet_core::guest_move::GuestCompatibilityProfile, String> {
    Ok(kiln_fleet_core::guest_move::GuestCompatibilityProfile {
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

pub fn test_source(
    req: &kiln_fleet_core::guest_move::GuestMoveRequest,
    source_host: &str,
) -> Result<kiln_fleet_core::guest_move::GuestMoveSource, String> {
    Ok(kiln_fleet_core::guest_move::GuestMoveSource {
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        vm: id('e')?,
        work: id('d')?,
        work_revision: 1,
        fence: req.fence,
        placement_version: req.placement_version,
        source_host: source_host.to_owned(),
        kind: kiln_fleet_core::guest_move::GuestSourceKind::Guest,
        state: kiln_fleet_core::guest_move::GuestRunState::Running,
        unresolved_prior_move: false,
        profile: test_profile()?,
    })
}

pub fn make_service(dir: &std::path::Path) -> Result<kiln_fleet::api::Service, String> {
    let enrollment = kiln_impl_core::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let enrollment_path = dir.join("enrollment.json");
    std::fs::write(
        &enrollment_path,
        serde_json::to_vec(&enrollment).map_err(|error| error.to_string())?,
    )
    .map_err(|error| error.to_string())?;
    let inventory_path = dir.join("inventory.json");
    std::fs::write(&inventory_path, br#"{"machines":[]}"#).map_err(|error| error.to_string())?;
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
    let config: kiln_fleet::config::FleetConfig =
        serde_json::from_value(config_value).map_err(|error| error.to_string())?;
    kiln_fleet::api::Service::new(config)
}

pub struct LivePair {
    pub _dir: tempfile::TempDir,
    pub service: kiln_fleet::api::Service,
    pub src_snap: std::path::PathBuf,
    pub dst_snap: std::path::PathBuf,
    pub src_server: crate::mockch::MockChServer,
    pub dst_server: crate::mockch::MockChServer,
    pub lattice_server: crate::mocklattice::MockLatticeServer,
}

pub fn setup_live_pair(
    prefix: &str,
    dst_restore: crate::mockch::RestoreMode,
) -> Result<LivePair, String> {
    let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
    let service = make_service(dir.path())?;
    let src_snap = dir.path().join("snap-src");
    let dst_snap = dir.path().join("snap-dst");
    std::fs::create_dir_all(&src_snap).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(&dst_snap).map_err(|error| error.to_string())?;
    let src_server = crate::mockch::MockChServer::start(
        dir.path(),
        &format!("ch-src-{prefix}"),
        crate::mockch::RestoreMode::Succeed,
    )?;
    let dst_server =
        crate::mockch::MockChServer::start(dir.path(), &format!("ch-dst-{prefix}"), dst_restore)?;
    let lattice_server = crate::mocklattice::MockLatticeServer::start()?;
    Ok(LivePair {
        _dir: dir,
        service,
        src_snap,
        dst_snap,
        src_server,
        dst_server,
        lattice_server,
    })
}

pub fn build_provider(
    pair: &LivePair,
    req: &kiln_fleet_core::guest_move::GuestMoveRequest,
) -> Result<kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider, String> {
    let source = test_source(req, "src-host")?;
    let lattice = kiln_fleet::guest_move::LiveLatticeGuestReconnectAdapter::new(
        kiln_fleet::guest_move::LatticeReconnectTarget::Tcp(pair.lattice_server.addr),
    );
    let provider = kiln_fleet::guest_move::CloudHypervisorGuestMoveProvider::new([
        kiln_fleet::guest_move::CloudHypervisorEndpoint {
            machine: "src-host".into(),
            api_socket: pair.src_server.socket_path.clone(),
            snapshot_dir: pair.src_snap.clone(),
            max_slots: 4,
            overlay_interface: Some("overlay-src0".into()),
        },
        kiln_fleet::guest_move::CloudHypervisorEndpoint {
            machine: "dst-host".into(),
            api_socket: pair.dst_server.socket_path.clone(),
            snapshot_dir: pair.dst_snap.clone(),
            max_slots: 4,
            overlay_interface: Some("overlay-dst0".into()),
        },
    ])?
    .with_lattice_reconnect(lattice)
    .with_source(source);
    Ok(provider)
}

pub fn make_submit(
    plan: &kiln_fleet_core::guest_move::GuestMovePlan,
    req: &kiln_fleet_core::guest_move::GuestMoveRequest,
) -> kiln_fleet_core::guest_move::GuestMoveSubmit {
    kiln_fleet_core::guest_move::GuestMoveSubmit {
        plan: plan.identity.clone(),
        attempt: req.attempt.clone(),
        session: req.session.clone(),
        fence: req.fence,
        placement_version: req.placement_version,
        destination: req.destination.clone(),
    }
}
