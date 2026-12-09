//! Machine slot projection, drain/pause transitions, and expired-claim selection tests.

#[test]
fn offline_machines_never_report_zero_zero_idle_slots() {
    let machine = kiln_adapter_herdr::HerdrMachine {
        label: "aspen3".to_owned(),
        herdr_machine: Some("aspen3".to_owned()),
        ssh_target: Some("kiln@aspen3".to_owned()),
        worktree_root: "/srv/worktrees".to_owned(),
        repositories: std::collections::BTreeMap::new(),
        agents: vec![kiln_adapter_herdr::AgentSlots {
            kind: kiln_adapter_herdr::AgentKind::Omp,
            slots: 2,
            args: Vec::new(),
        }],
    };

    let failure = kiln_adapter_herdr::HerdrFailure {
        class: kiln_adapter_herdr::FailureClass::Unavailable,
        code: Some("server_not_running".to_owned()),
        detail: "herdr server not running".to_owned(),
    };
    let (is_ok, slots, err) = super::super::project_machine_slots(
        "unreachable",
        Some(&machine),
        Some(&kiln_adapter_herdr::MachineLoad::Unavailable(failure)),
        true,
    );
    assert!(!is_ok);
    assert!(slots.is_none());
    assert_eq!(
        err.as_ref()
            .and_then(|v| v.get("code"))
            .and_then(serde_json::Value::as_str),
        Some("server_not_running")
    );

    let counts = kiln_adapter_herdr::KindCounts::from([(kiln_adapter_herdr::AgentKind::Omp, 1)]);
    let (is_ok, slots, err) = super::super::project_machine_slots(
        "reporting",
        Some(&machine),
        Some(&kiln_adapter_herdr::MachineLoad::Available(counts)),
        true,
    );
    assert!(is_ok);
    assert!(err.is_none());
    assert_eq!(
        slots.as_ref().and_then(|value| value.pointer("/omp")),
        Some(&serde_json::json!({ "used": 1, "capacity": 2, "free": 1 }))
    );
}

#[test]
fn drain_and_pause_transitions_and_request_id_dedup_work() {
    let mut controls = super::super::FleetControls::default();
    assert!(!controls.is_draining("aspen3"));
    controls.set_machine_drain(
        "aspen3",
        true,
        Some("maintenance".into()),
        "britton-desktop",
        10,
    );
    assert!(controls.is_draining("aspen3"));
    assert_eq!(controls.draining_machines(), vec!["aspen3"]);

    let occ = kiln_adapter_herdr::Occupancy {
        machines: std::collections::BTreeMap::from([
            (
                "aspen3".into(),
                kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::KindCounts::new()),
            ),
            (
                "aspen1".into(),
                kiln_adapter_herdr::MachineLoad::Available(kiln_adapter_herdr::KindCounts::new()),
            ),
        ]),
        pressure: std::collections::BTreeMap::new(),
    };
    let filtered = super::super::filter_draining_occupancy(&occ, &controls);
    assert!(!filtered.machines.contains_key("aspen3"));
    assert!(filtered.machines.contains_key("aspen1"));

    controls.set_machine_drain("aspen3", false, None, "britton-desktop", 20);
    assert!(!controls.is_draining("aspen3"));

    controls.set_dispatch_pause(true, Some("incident".into()), "britton-desktop", 30);
    assert!(controls.dispatch_pause.paused);
    assert_eq!(controls.dispatch_pause.reason.as_deref(), Some("incident"));
    controls.set_dispatch_pause(false, None, "britton-desktop", 40);
    assert!(!controls.dispatch_pause.paused);

    let hash1 = super::super::payload_hash(&serde_json::json!({ "text": "hello" }));
    let hash2 = super::super::payload_hash(&serde_json::json!({ "text": "other" }));
    controls.record_request(
        "prompt:a:req1".into(),
        hash1.clone(),
        serde_json::json!({ "ok": true }),
    );
    assert_eq!(
        controls.lookup_request("prompt:a:req1", &hash1),
        Ok(Some(&serde_json::json!({ "ok": true })))
    );
    assert_eq!(
        controls.lookup_request("prompt:a:req1", &hash2),
        Err(super::super::RequestIdConflict)
    );
}

fn make_test_claim(
    ch: char,
    state: kiln_fleet_core::ClaimState,
    expires_ms: u64,
) -> Result<kiln_fleet_core::FleetClaim, String> {
    let identity = kiln_types::ContentId::from_blake3_hex(ch.to_string().repeat(64))
        .map_err(|error| format!("invalid test identity: {error:?}"))?;
    Ok(kiln_fleet_core::FleetClaim {
        identity,
        scope: kiln_fleet_core::FleetScope {
            target: kiln_fleet_core::FleetTarget::Repository("onixresearch/kiln".into()),
            path: kiln_fleet_core::ScopePath::Whole,
        },
        holder: kiln_fleet_core::FleetAgent {
            tool: "omp".into(),
            host: "aspen3".into(),
            session: "s1".into(),
        },
        purpose: "test".into(),
        fence: 1,
        initial_fence: None,
        granted_ms: 100,
        expires_ms,
        state,
        attempt: None,
        claim_mirror: kiln_fleet_core::MirrorStatus::Pending,
        release_mirror: kiln_fleet_core::MirrorStatus::Pending,
        extra_scopes: Vec::new(),
        touched: Vec::new(),
        pinned: Vec::new(),
        carved_units: Vec::new(),
        renew_count: 0,
        whole_reason: None,
        holder_pid: None,
        rex_block_id: None,
        last_heartbeat_ms: None,
        orphaned_since_ms: None,
    })
}

#[test]
fn select_expired_claims_orders_newest_and_bounds() -> Result<(), String> {
    let mut map = std::collections::BTreeMap::new();
    let c_open = make_test_claim('a', kiln_fleet_core::ClaimState::Open, 5_000)?;
    let c_overdue = make_test_claim('b', kiln_fleet_core::ClaimState::Open, 900)?;
    let c_exp1 = make_test_claim(
        'c',
        kiln_fleet_core::ClaimState::Expired { at_ms: 800 },
        800,
    )?;
    let c_exp2 = make_test_claim(
        'd',
        kiln_fleet_core::ClaimState::Expired { at_ms: 950 },
        950,
    )?;
    map.insert(c_open.identity.clone(), c_open);
    map.insert(c_overdue.identity.clone(), c_overdue.clone());
    map.insert(c_exp1.identity.clone(), c_exp1);
    map.insert(c_exp2.identity.clone(), c_exp2.clone());

    let (rows, is_truncated) = super::super::select_expired_claims(&map, 1_000, 2);
    assert!(is_truncated);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows.first().map(|r| &r.identity), Some(&c_exp2.identity));
    assert_eq!(rows.get(1).map(|r| &r.identity), Some(&c_overdue.identity));
    Ok(())
}
