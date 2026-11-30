use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::*;

fn slot_override(machine: &str, max_slots: u32) -> LiveMachineSlotOverride {
    LiveMachineSlotOverride {
        machine: String::from(machine),
        max_slots,
    }
}

#[test]
fn named_constants_match_contract() {
    assert_eq!(MAX_MACHINE_SLOT_CAP, 128);
    assert_eq!(MAX_LIVE_POLICY_OVERRIDES, 64);
    assert_eq!(MIN_TICK_MS, 1_000);
    assert_eq!(MAX_TICK_MS, 300_000);
    assert_eq!(MAX_WORKLOAD_AUDIENCES, 32);
}

#[test]
fn apply_live_policy_patch_merges_fields_and_bumps_generation() -> Result<(), Diagnostic> {
    let initial = LivePolicyState::default();
    let patch1 = LivePolicyPatch {
        machine_slots: vec![
            slot_override("aspen1", 8),
            slot_override("britton-desktop", 0),
        ],
        autonomous_reconcile: Some(true),
        auto_remediate: Some(true),
        tick_ms: Some(5_000),
        workload_identity_audiences: Some(vec![
            String::from("https://kiln.onix.internal"),
            String::from("https://vault.onix.internal"),
        ]),
        reload_from_disk: false,
    };

    let state1 = apply_live_policy_patch(&initial, &patch1, 100_000)?;
    assert_eq!(state1.generation, 1);
    assert_eq!(state1.updated_ms, 100_000);
    assert!(state1.autonomous_reconcile);
    assert!(state1.auto_remediate);
    assert_eq!(state1.tick_ms, Some(5_000));
    assert_eq!(state1.machine_slot_overrides.get("aspen1"), Some(&8));
    assert_eq!(
        state1.machine_slot_overrides.get("britton-desktop"),
        Some(&0)
    );
    assert_eq!(
        state1.workload_identity_audiences,
        Some(vec![
            String::from("https://kiln.onix.internal"),
            String::from("https://vault.onix.internal"),
        ])
    );

    // Second patch updates one machine, preserves untouched fields, and bumps generation again.
    let patch2 = LivePolicyPatch {
        machine_slots: vec![
            slot_override("aspen1", MAX_MACHINE_SLOT_CAP),
            slot_override("aspen3", 16),
        ],
        auto_remediate: Some(false),
        reload_from_disk: true,
        ..LivePolicyPatch::default()
    };

    let state2 = apply_live_policy_patch(&state1, &patch2, 200_000)?;
    assert_eq!(state2.generation, 2);
    assert_eq!(state2.updated_ms, 200_000);
    assert!(state2.autonomous_reconcile);
    assert!(!state2.auto_remediate);
    assert_eq!(state2.tick_ms, Some(5_000));
    assert_eq!(
        state2.machine_slot_overrides.get("aspen1"),
        Some(&MAX_MACHINE_SLOT_CAP)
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
    Ok(())
}

#[test]
fn accepts_boundary_tick_ms_and_empty_audiences_clear() -> Result<(), Diagnostic> {
    let min_tick = LivePolicyPatch {
        tick_ms: Some(MIN_TICK_MS),
        workload_identity_audiences: Some(Vec::new()),
        ..LivePolicyPatch::default()
    };
    validate_live_policy_patch(&min_tick)?;
    let applied = apply_live_policy_patch(&LivePolicyState::default(), &min_tick, 1)?;
    assert_eq!(applied.tick_ms, Some(MIN_TICK_MS));
    assert_eq!(applied.workload_identity_audiences, Some(Vec::new()));

    let max_tick = LivePolicyPatch {
        tick_ms: Some(MAX_TICK_MS),
        ..LivePolicyPatch::default()
    };
    validate_live_policy_patch(&max_tick)?;
    Ok(())
}

#[test]
fn rejects_invalid_machine_labels_duplicates_and_slot_caps() {
    let empty_machine = LivePolicyPatch {
        machine_slots: vec![slot_override("", 4)],
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&empty_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let control_char_machine = LivePolicyPatch {
        machine_slots: vec![slot_override("aspen\n1", 4)],
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&control_char_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let whitespace_machine = LivePolicyPatch {
        machine_slots: vec![slot_override("aspen 1", 4)],
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&whitespace_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let duplicate_machine = LivePolicyPatch {
        machine_slots: vec![slot_override("aspen1", 4), slot_override("aspen1", 8)],
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&duplicate_machine),
        Err(ref d) if d.field == "machine_slots.machine"
    ));

    let over_slot_cap = LivePolicyPatch {
        machine_slots: vec![slot_override("aspen1", MAX_MACHINE_SLOT_CAP + 1)],
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&over_slot_cap),
        Err(ref d) if d.field == "machine_slots.max_slots"
    ));
}

#[test]
fn rejects_out_of_range_tick_ms_and_invalid_audiences() {
    let low_tick = LivePolicyPatch {
        tick_ms: Some(MIN_TICK_MS - 1),
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&low_tick),
        Err(ref d) if d.field == "tick_ms"
    ));

    let high_tick = LivePolicyPatch {
        tick_ms: Some(MAX_TICK_MS + 1),
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&high_tick),
        Err(ref d) if d.field == "tick_ms"
    ));

    let empty_audience = LivePolicyPatch {
        workload_identity_audiences: Some(vec![String::new()]),
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&empty_audience),
        Err(ref d) if d.field == "workload_identity_audiences"
    ));

    let control_audience = LivePolicyPatch {
        workload_identity_audiences: Some(vec![String::from("https://aud\x07.local")]),
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&control_audience),
        Err(ref d) if d.field == "workload_identity_audiences"
    ));

    let too_many_audiences = LivePolicyPatch {
        workload_identity_audiences: Some(
            (0..=MAX_WORKLOAD_AUDIENCES)
                .map(|i| format!("https://aud-{i}.onix.internal"))
                .collect(),
        ),
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&too_many_audiences),
        Err(ref d) if d.field == "workload_identity_audiences"
    ));
}

#[test]
fn enforces_override_cap_in_patch_and_across_merges() -> Result<(), Diagnostic> {
    let oversized_patch = LivePolicyPatch {
        machine_slots: (0..=MAX_LIVE_POLICY_OVERRIDES)
            .map(|i| slot_override(&format!("node-{i}"), 2))
            .collect(),
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        validate_live_policy_patch(&oversized_patch),
        Err(ref d) if d.field == "machine_slots"
    ));

    let mut full_overrides = BTreeMap::new();
    for i in 0..MAX_LIVE_POLICY_OVERRIDES {
        full_overrides.insert(format!("node-{i}"), 4);
    }
    let full_state = LivePolicyState {
        generation: 7,
        machine_slot_overrides: full_overrides,
        ..LivePolicyState::default()
    };

    // Updating an existing machine key at the cap stays within MAX_LIVE_POLICY_OVERRIDES.
    let update_existing = LivePolicyPatch {
        machine_slots: vec![slot_override("node-0", 12)],
        ..LivePolicyPatch::default()
    };
    let updated = apply_live_policy_patch(&full_state, &update_existing, 50_000)?;
    assert_eq!(updated.generation, 8);
    assert_eq!(
        updated.machine_slot_overrides.len(),
        MAX_LIVE_POLICY_OVERRIDES
    );
    assert_eq!(updated.machine_slot_overrides.get("node-0"), Some(&12));

    // Adding a 65th distinct machine fails closed.
    let overflow_new = LivePolicyPatch {
        machine_slots: vec![slot_override("node-overflow", 2)],
        ..LivePolicyPatch::default()
    };
    assert!(matches!(
        apply_live_policy_patch(&full_state, &overflow_new, 50_000),
        Err(ref d) if d.code == "live_policy_override_cap"
    ));
    Ok(())
}

#[test]
fn rejects_generation_overflow() {
    let maxed = LivePolicyState {
        generation: u64::MAX,
        ..LivePolicyState::default()
    };
    let patch = LivePolicyPatch::default();
    assert!(matches!(
        apply_live_policy_patch(&maxed, &patch, 1_000),
        Err(ref d) if d.code == "live_policy_generation_overflow"
    ));
}

#[test]
fn serde_default_and_round_trip_work() -> Result<(), serde_json::Error> {
    let empty_patch: LivePolicyPatch = serde_json::from_str("{}")?;
    assert_eq!(empty_patch, LivePolicyPatch::default());
    assert!(!empty_patch.reload_from_disk);

    let patch = LivePolicyPatch {
        machine_slots: vec![slot_override("aspen2", 6)],
        autonomous_reconcile: Some(true),
        auto_remediate: Some(false),
        tick_ms: Some(10_000),
        workload_identity_audiences: Some(vec![String::from("https://api.onix.internal")]),
        reload_from_disk: true,
    };
    let json = serde_json::to_string(&patch)?;
    let decoded: LivePolicyPatch = serde_json::from_str(&json)?;
    assert_eq!(decoded, patch);
    Ok(())
}
