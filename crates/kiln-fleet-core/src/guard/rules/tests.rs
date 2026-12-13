fn slot_override(machine: &str, max_slots: u32) -> super::LiveMachineSlotOverride {
    super::LiveMachineSlotOverride {
        machine: alloc::string::String::from(machine),
        max_slots,
    }
}

#[test]
fn named_constants_match_contract() {
    assert_eq!(super::MAX_MACHINE_SLOT_CAP, 128);
    assert_eq!(super::MAX_LIVE_POLICY_OVERRIDES, 64);
    assert_eq!(super::MIN_TICK_MS, 1_000);
    assert_eq!(super::MAX_TICK_MS, 300_000);
    assert_eq!(super::MAX_WORKLOAD_AUDIENCES, 32);
}

#[test]
fn apply_live_policy_patch_merges_fields_and_bumps_generation()
-> Result<(), crate::types::Diagnostic> {
    let initial = super::LivePolicyState::default();
    assert!(!initial.autonomous_rollout_enabled);
    assert_eq!(initial.autonomous_rollout_checkout, None);
    assert_eq!(
        initial.speculative_admission_mode,
        super::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    let patch1 = super::LivePolicyPatch {
        machine_slots: alloc::vec![
            slot_override("aspen1", 8),
            slot_override("britton-desktop", 0),
        ],
        autonomous_reconcile: Some(true),
        auto_remediate: Some(true),
        autonomous_rollout_enabled: Some(true),
        autonomous_rollout_checkout: Some(Some(alloc::string::String::from(
            "/var/lib/kiln/onix-core",
        ))),
        speculative_admission_mode: Some(super::SpeculativeAdmissionMode::AdmitToFleetWork),
        tick_ms: Some(5_000),
        workload_identity_audiences: Some(alloc::vec![
            alloc::string::String::from("https://kiln.onix.internal"),
            alloc::string::String::from("https://vault.onix.internal"),
        ]),
        reload_from_disk: false,
    };

    let state1 = super::apply_live_policy_patch(&initial, &patch1, 100_000)?;
    assert_eq!(state1.generation, 1);
    assert_eq!(state1.updated_ms, 100_000);
    assert!(state1.autonomous_reconcile);
    assert!(state1.auto_remediate);
    assert!(state1.autonomous_rollout_enabled);
    assert_eq!(
        state1.autonomous_rollout_checkout.as_deref(),
        Some("/var/lib/kiln/onix-core")
    );
    assert_eq!(
        state1.speculative_admission_mode,
        super::SpeculativeAdmissionMode::AdmitToFleetWork
    );
    assert_eq!(state1.tick_ms, Some(5_000));
    assert_eq!(state1.machine_slot_overrides.get("aspen1"), Some(&8));
    assert_eq!(
        state1.machine_slot_overrides.get("britton-desktop"),
        Some(&0)
    );
    assert_eq!(
        state1.workload_identity_audiences,
        Some(alloc::vec![
            alloc::string::String::from("https://kiln.onix.internal"),
            alloc::string::String::from("https://vault.onix.internal"),
        ])
    );

    let patch2 = super::LivePolicyPatch {
        machine_slots: alloc::vec![
            slot_override("aspen1", super::MAX_MACHINE_SLOT_CAP),
            slot_override("aspen3", 16),
        ],
        auto_remediate: Some(false),
        reload_from_disk: true,
        ..super::LivePolicyPatch::default()
    };

    let state2 = super::apply_live_policy_patch(&state1, &patch2, 200_000)?;
    assert_eq!(state2.generation, 2);
    assert_eq!(state2.updated_ms, 200_000);
    assert!(state2.autonomous_reconcile);
    assert!(!state2.auto_remediate);
    assert!(state2.autonomous_rollout_enabled);
    assert_eq!(
        state2.autonomous_rollout_checkout.as_deref(),
        Some("/var/lib/kiln/onix-core")
    );
    assert_eq!(
        state2.speculative_admission_mode,
        super::SpeculativeAdmissionMode::AdmitToFleetWork
    );
    assert_eq!(state2.tick_ms, Some(5_000));
    assert_eq!(
        state2.machine_slot_overrides.get("aspen1"),
        Some(&super::MAX_MACHINE_SLOT_CAP)
    );
    assert_eq!(
        state2.machine_slot_overrides.get("britton-desktop"),
        Some(&0)
    );
    assert_eq!(state2.machine_slot_overrides.get("aspen3"), Some(&16));
    assert_eq!(
        state2.workload_identity_audiences,
        state1.workload_identity_audiences
    );

    let clear_patch = super::LivePolicyPatch {
        autonomous_rollout_enabled: Some(false),
        autonomous_rollout_checkout: Some(None),
        speculative_admission_mode: Some(super::SpeculativeAdmissionMode::DryRunPlanOnly),
        ..super::LivePolicyPatch::default()
    };
    let state3 = super::apply_live_policy_patch(&state2, &clear_patch, 300_000)?;
    assert_eq!(state3.generation, 3);
    assert!(!state3.autonomous_rollout_enabled);
    assert_eq!(state3.autonomous_rollout_checkout, None);
    assert_eq!(
        state3.speculative_admission_mode,
        super::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    Ok(())
}

#[test]
fn accepts_boundary_tick_ms_and_empty_audiences_clear() -> Result<(), crate::types::Diagnostic> {
    let min_tick = super::LivePolicyPatch {
        tick_ms: Some(super::MIN_TICK_MS),
        workload_identity_audiences: Some(alloc::vec::Vec::new()),
        ..super::LivePolicyPatch::default()
    };
    super::validate_live_policy_patch(&min_tick)?;
    let applied = super::apply_live_policy_patch(&super::LivePolicyState::default(), &min_tick, 1)?;
    assert_eq!(applied.tick_ms, Some(super::MIN_TICK_MS));
    assert_eq!(
        applied.workload_identity_audiences,
        Some(alloc::vec::Vec::new())
    );

    let max_tick = super::LivePolicyPatch {
        tick_ms: Some(super::MAX_TICK_MS),
        ..super::LivePolicyPatch::default()
    };
    super::validate_live_policy_patch(&max_tick)?;
    Ok(())
}

#[test]
fn serde_default_and_round_trip_work() -> Result<(), serde_json::Error> {
    let empty_patch: super::LivePolicyPatch = serde_json::from_str("{}")?;
    assert_eq!(empty_patch, super::LivePolicyPatch::default());
    assert!(!empty_patch.reload_from_disk);

    let patch = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("aspen2", 6)],
        autonomous_reconcile: Some(true),
        auto_remediate: Some(false),
        autonomous_rollout_enabled: Some(true),
        autonomous_rollout_checkout: Some(Some(alloc::string::String::from("/srv/onix-core"))),
        speculative_admission_mode: Some(super::SpeculativeAdmissionMode::AdmitToFleetWork),
        tick_ms: Some(10_000),
        workload_identity_audiences: Some(alloc::vec![alloc::string::String::from(
            "https://api.onix.internal"
        )]),
        reload_from_disk: true,
    };
    let json = serde_json::to_string(&patch)?;
    assert!(json.contains("\"speculative_admission_mode\":\"admit_to_fleet_work\""));
    let decoded: super::LivePolicyPatch = serde_json::from_str(&json)?;
    assert_eq!(decoded, patch);

    let clear_json = r#"{"autonomous_rollout_checkout":null}"#;
    let decoded_clear: super::LivePolicyPatch = serde_json::from_str(clear_json)?;
    assert_eq!(decoded_clear.autonomous_rollout_checkout, Some(None));
    assert_eq!(decoded_clear.speculative_admission_mode, None);
    let reencoded = serde_json::to_string(&decoded_clear)?;
    let roundtrip_clear: super::LivePolicyPatch = serde_json::from_str(&reencoded)?;
    assert_eq!(roundtrip_clear.autonomous_rollout_checkout, Some(None));

    let omitted_json = r#"{"autonomous_rollout_enabled":true}"#;
    let decoded_omitted: super::LivePolicyPatch = serde_json::from_str(omitted_json)?;
    assert_eq!(decoded_omitted.autonomous_rollout_enabled, Some(true));
    assert_eq!(decoded_omitted.autonomous_rollout_checkout, None);
    assert_eq!(decoded_omitted.speculative_admission_mode, None);

    let default_state: super::LivePolicyState = serde_json::from_str("{}")?;
    assert_eq!(
        default_state.speculative_admission_mode,
        super::SpeculativeAdmissionMode::DryRunPlanOnly
    );
    Ok(())
}
