fn slot_override(machine: &str, max_slots: u32) -> super::LiveMachineSlotOverride {
    super::LiveMachineSlotOverride {
        machine: alloc::string::String::from(machine),
        max_slots,
    }
}

#[test]
fn rejects_invalid_machine_labels_duplicates_and_slot_caps() {
    let empty_machine = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("", 4)],
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&empty_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let control_char_machine = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("aspen\n1", 4)],
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&control_char_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let whitespace_machine = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("aspen 1", 4)],
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&whitespace_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let duplicate_machine = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("aspen1", 4), slot_override("aspen1", 8)],
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&duplicate_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let over_slot_cap = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("aspen1", super::MAX_MACHINE_SLOT_CAP + 1)],
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&over_slot_cap),
        Err(ref d) if d.field == "machine_slots.max_slots"
    ));
}

#[test]
fn rejects_out_of_range_tick_ms_and_invalid_audiences() {
    let low_tick = super::LivePolicyPatch {
        tick_ms: Some(super::MIN_TICK_MS - 1),
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&low_tick),
        Err(ref d) if d.field == "tick_ms"
    ));

    let high_tick = super::LivePolicyPatch {
        tick_ms: Some(super::MAX_TICK_MS + 1),
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&high_tick),
        Err(ref d) if d.field == "tick_ms"
    ));

    let empty_audience = super::LivePolicyPatch {
        workload_identity_audiences: Some(alloc::vec![alloc::string::String::new()]),
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&empty_audience),
        Err(ref d) if d.field == "workload_identity_audiences"
    ));

    let control_audience = super::LivePolicyPatch {
        workload_identity_audiences: Some(alloc::vec![alloc::string::String::from(
            "https://aud\x07.local"
        )]),
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&control_audience),
        Err(ref d) if d.field == "workload_identity_audiences"
    ));

    let too_many_audiences = super::LivePolicyPatch {
        workload_identity_audiences: Some(
            (0..=super::MAX_WORKLOAD_AUDIENCES)
                .map(|i| alloc::format!("https://aud-{i}.onix.internal"))
                .collect(),
        ),
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&too_many_audiences),
        Err(ref d) if d.field == "workload_identity_audiences"
    ));
}

#[test]
fn enforces_override_cap_in_patch_and_across_merges() -> Result<(), crate::types::Diagnostic> {
    let oversized_patch = super::LivePolicyPatch {
        machine_slots: (0..=super::MAX_LIVE_POLICY_OVERRIDES)
            .map(|i| slot_override(&alloc::format!("node-{i}"), 2))
            .collect(),
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::validate_live_policy_patch(&oversized_patch),
        Err(ref d) if d.field == "machine_slots"
    ));

    let full_overrides: alloc::collections::BTreeMap<alloc::string::String, u32> = (0
        ..super::MAX_LIVE_POLICY_OVERRIDES)
        .map(|i| (alloc::format!("node-{i}"), 4))
        .collect();
    let full_state = super::LivePolicyState {
        generation: 7,
        machine_slot_overrides: full_overrides,
        ..super::LivePolicyState::default()
    };

    let update_existing = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("node-0", 12)],
        ..super::LivePolicyPatch::default()
    };
    let updated = super::apply_live_policy_patch(&full_state, &update_existing, 50_000)?;
    assert_eq!(updated.generation, 8);
    assert_eq!(
        updated.machine_slot_overrides.len(),
        super::MAX_LIVE_POLICY_OVERRIDES
    );
    assert_eq!(updated.machine_slot_overrides.get("node-0"), Some(&12));

    let overflow_new = super::LivePolicyPatch {
        machine_slots: alloc::vec![slot_override("node-overflow", 2)],
        ..super::LivePolicyPatch::default()
    };
    assert!(matches!(
        super::apply_live_policy_patch(&full_state, &overflow_new, 50_000),
        Err(ref d) if d.code == "live_policy_override_cap"
    ));
    Ok(())
}

#[test]
fn rejects_generation_overflow() {
    let maxed = super::LivePolicyState {
        generation: u64::MAX,
        ..super::LivePolicyState::default()
    };
    let patch = super::LivePolicyPatch::default();
    assert!(matches!(
        super::apply_live_policy_patch(&maxed, &patch, 1_000),
        Err(ref d) if d.code == "live_policy_generation_overflow"
    ));
}

#[test]
fn rejects_invalid_autonomous_rollout_checkout_paths() {
    let oversized = alloc::format!("/{}", "a".repeat(super::MAX_ROLLOUT_CHECKOUT_PATH_BYTES));
    for bad in [
        "",
        "relative/path",
        "./checkout",
        "../etc/passwd",
        "/tmp/../etc",
        "/tmp/..",
        "/tmp/bad\0path",
        "/tmp/bad\npath",
        "/tmp\\..\\etc",
        oversized.as_str(),
    ] {
        let patch = super::LivePolicyPatch {
            autonomous_rollout_checkout: Some(Some(alloc::string::String::from(bad))),
            ..super::LivePolicyPatch::default()
        };
        assert!(
            matches!(
                super::validate_live_policy_patch(&patch),
                Err(ref d) if d.code == "live_policy_invalid_patch"
                    && d.field == "autonomous_rollout_checkout"
            ),
            "expected invalid rollout checkout rejection for {bad:?}"
        );
    }

    for good in [
        "/tmp/onix-core",
        "/home/brittonr/git/onix-core",
        "/var/lib/kiln/dir..with..dots",
    ] {
        let patch = super::LivePolicyPatch {
            autonomous_rollout_checkout: Some(Some(alloc::string::String::from(good))),
            ..super::LivePolicyPatch::default()
        };
        assert!(
            super::validate_live_policy_patch(&patch).is_ok(),
            "expected valid rollout checkout acceptance for {good:?}"
        );
    }
}

#[test]
fn speculative_admission_mode_parses_strictly_and_rejects_unknown_tokens() {
    assert_eq!(
        super::SpeculativeAdmissionMode::parse_strict("dry_run_plan_only"),
        Some(super::SpeculativeAdmissionMode::DryRunPlanOnly)
    );
    assert_eq!(
        super::SpeculativeAdmissionMode::parse_strict("admit_to_fleet_work"),
        Some(super::SpeculativeAdmissionMode::AdmitToFleetWork)
    );
    assert_eq!(
        super::SpeculativeAdmissionMode::DryRunPlanOnly.as_str(),
        "dry_run_plan_only"
    );
    assert_eq!(
        super::SpeculativeAdmissionMode::AdmitToFleetWork.as_str(),
        "admit_to_fleet_work"
    );
    for bad in [
        "",
        "dry-run-plan-only",
        "DryRunPlanOnly",
        "AdmitToFleetWork",
        "live",
        "admit",
        " dry_run_plan_only",
    ] {
        assert_eq!(
            super::SpeculativeAdmissionMode::parse_strict(bad),
            None,
            "expected strict parse refusal for {bad:?}"
        );
        let raw_json = alloc::format!(r#"{{"speculative_admission_mode":"{bad}"}}"#);
        assert!(
            serde_json::from_str::<super::LivePolicyPatch>(&raw_json).is_err(),
            "expected serde deserialization refusal for {bad:?}"
        );
    }
}
