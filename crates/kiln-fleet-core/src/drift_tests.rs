use super::*;
use alloc::vec;

const NOW_MS: u64 = 1_800_000_000_000;

fn sample_spec(rev: &str, generation: u64) -> MachineSpec {
    MachineSpec {
        machine: "aspen3".to_string(),
        target_rev: rev.to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        spec_generation: generation,
        updated_ms: NOW_MS - 5_000,
    }
}

fn condition(
    kind: MachineConditionKind,
    status: ConditionStatus,
    generation: u64,
    reason: &str,
) -> MachineCondition {
    MachineCondition {
        kind,
        status,
        observed_generation: generation,
        reason: reason.to_string(),
        updated_ms: NOW_MS - 1_000,
    }
}

fn sample_status(
    rev: Option<&str>,
    generation: u64,
    reported_ms: u64,
    conditions: Vec<MachineCondition>,
) -> MachineObservedStatus {
    MachineObservedStatus {
        machine: "aspen3".to_string(),
        observed_rev: rev.map(ToString::to_string),
        observed_generation: generation,
        system_path: Some(
            "/nix/store/00000000000000000000000000000000-nixos-system-aspen3".to_string(),
        ),
        conditions,
        reported_ms,
    }
}

#[test]
fn in_sync_happy_path_and_stale_boundary() {
    let spec = sample_spec("rev-aaa", 4);
    let status = sample_status(
        Some("rev-aaa"),
        4,
        NOW_MS - DEFAULT_STATUS_STALE_AFTER_MS,
        vec![
            condition(
                MachineConditionKind::Synced,
                ConditionStatus::True,
                4,
                "synced",
            ),
            condition(
                MachineConditionKind::Ready,
                ConditionStatus::True,
                4,
                "ready",
            ),
            condition(
                MachineConditionKind::SmokePassed,
                ConditionStatus::True,
                4,
                "ok",
            ),
        ],
    );

    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::InSync {
            rev: "rev-aaa".to_string(),
            generation: 4,
        }
    );
}

#[test]
fn rev_mismatch_and_missing_rev_report_drifted() {
    let spec = sample_spec("rev-bbb", 4);
    let mismatch_status = sample_status(
        Some("rev-aaa"),
        4,
        NOW_MS,
        vec![condition(
            MachineConditionKind::Ready,
            ConditionStatus::True,
            4,
            "ready",
        )],
    );
    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&mismatch_status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: Some("rev-aaa".to_string()),
            expected_generation: 4,
            observed_generation: 4,
        }
    );

    let none_rev_status = sample_status(
        None,
        4,
        NOW_MS,
        vec![condition(
            MachineConditionKind::Ready,
            ConditionStatus::True,
            4,
            "ready",
        )],
    );
    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&none_rev_status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: None,
            expected_generation: 4,
            observed_generation: 4,
        }
    );
}

#[test]
fn lagging_observed_generation_reports_drifted() {
    let spec = sample_spec("rev-bbb", 4);
    let status = sample_status(
        Some("rev-bbb"),
        3,
        NOW_MS,
        vec![condition(
            MachineConditionKind::Ready,
            ConditionStatus::True,
            3,
            "ready",
        )],
    );

    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: Some("rev-bbb".to_string()),
            expected_generation: 4,
            observed_generation: 3,
        }
    );
}

#[test]
fn missing_or_false_ready_condition_reports_drifted() {
    let spec = sample_spec("rev-bbb", 4);

    let without_ready = sample_status(Some("rev-bbb"), 4, NOW_MS, vec![]);
    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&without_ready),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: Some("rev-bbb".to_string()),
            expected_generation: 4,
            observed_generation: 4,
        }
    );

    let ready_false = sample_status(
        Some("rev-bbb"),
        4,
        NOW_MS,
        vec![condition(
            MachineConditionKind::Ready,
            ConditionStatus::False,
            4,
            "restarting",
        )],
    );
    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&ready_false),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: Some("rev-bbb".to_string()),
            expected_generation: 4,
            observed_generation: 4,
        }
    );
}

#[test]
fn degraded_true_overrides_matching_rev() {
    let spec = sample_spec("rev-bbb", 4);
    let status = sample_status(
        Some("rev-bbb"),
        4,
        NOW_MS,
        vec![
            condition(
                MachineConditionKind::Ready,
                ConditionStatus::True,
                4,
                "ready",
            ),
            condition(
                MachineConditionKind::Degraded,
                ConditionStatus::True,
                4,
                "systemd unit kiln-fleet failed",
            ),
        ],
    );

    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Degraded {
            reason: "systemd unit kiln-fleet failed".to_string(),
        }
    );
}

#[test]
fn smoke_passed_false_overrides_matching_rev_and_uses_fallback_reason() {
    let spec = sample_spec("rev-bbb", 4);
    let status = sample_status(
        Some("rev-bbb"),
        4,
        NOW_MS,
        vec![
            condition(
                MachineConditionKind::Ready,
                ConditionStatus::True,
                4,
                "ready",
            ),
            condition(
                MachineConditionKind::SmokePassed,
                ConditionStatus::False,
                4,
                "health probe returned 503",
            ),
        ],
    );

    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Degraded {
            reason: "health probe returned 503".to_string(),
        }
    );

    let empty_reason_status = sample_status(
        Some("rev-bbb"),
        4,
        NOW_MS,
        vec![condition(
            MachineConditionKind::SmokePassed,
            ConditionStatus::False,
            4,
            "",
        )],
    );
    assert_eq!(
        classify_machine_drift(
            Some(&spec),
            Some(&empty_reason_status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Degraded {
            reason: "smoke check failed".to_string(),
        }
    );
}

#[test]
fn stale_status_or_missing_inputs_return_unknown() {
    let spec = sample_spec("rev-bbb", 4);
    let stale_status = sample_status(
        Some("rev-bbb"),
        4,
        NOW_MS - DEFAULT_STATUS_STALE_AFTER_MS - 1,
        vec![
            condition(
                MachineConditionKind::Ready,
                ConditionStatus::True,
                4,
                "ready",
            ),
            condition(
                MachineConditionKind::Degraded,
                ConditionStatus::True,
                4,
                "stale-degraded",
            ),
        ],
    );

    assert!(matches!(
        classify_machine_drift(
            Some(&spec),
            Some(&stale_status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Unknown { .. }
    ));

    assert!(matches!(
        classify_machine_drift(
            None,
            Some(&stale_status),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Unknown { .. }
    ));

    assert!(matches!(
        classify_machine_drift(Some(&spec), None, DEFAULT_STATUS_STALE_AFTER_MS, NOW_MS),
        MachineDriftState::Unknown { .. }
    ));

    let mut wrong_machine = sample_status(Some("rev-bbb"), 4, NOW_MS, vec![]);
    wrong_machine.machine = "aspen1".to_string();
    assert!(matches!(
        classify_machine_drift(
            Some(&spec),
            Some(&wrong_machine),
            DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        MachineDriftState::Unknown { .. }
    ));
}

#[test]
fn apply_spec_update_enforces_monotonic_cas_and_rejects_conflicts() {
    let req1 = SpecUpdateRequest {
        machine: "aspen3".to_string(),
        target_rev: "rev-1".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        expected_generation: None,
    };

    let Ok(spec1) = apply_spec_update(None, &req1, NOW_MS) else {
        return assert_eq!("ok", "err");
    };
    assert_eq!(spec1.spec_generation, 1);
    assert_eq!(spec1.updated_ms, NOW_MS);

    let req2 = SpecUpdateRequest {
        machine: "aspen3".to_string(),
        target_rev: "rev-2".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        expected_generation: Some(1),
    };
    let Ok(spec2) = apply_spec_update(Some(&spec1), &req2, NOW_MS + 10) else {
        return assert_eq!("ok", "err");
    };
    assert_eq!(spec2.spec_generation, 2);
    assert_eq!(spec2.target_rev, "rev-2");

    // Stale writer targeting generation 1 against generation 2 is rejected.
    let stale_req = SpecUpdateRequest {
        machine: "aspen3".to_string(),
        target_rev: "rev-stale".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        expected_generation: Some(1),
    };
    assert_eq!(
        apply_spec_update(Some(&spec2), &stale_req, NOW_MS + 20),
        Err(SpecUpdateError::GenerationConflict {
            expected: 1,
            actual: 2,
        })
    );
    // Existing spec value remains untouched.
    assert_eq!(spec2.spec_generation, 2);
    assert_eq!(spec2.target_rev, "rev-2");

    // Non-zero expected_generation on absent spec conflicts against actual 0.
    let create_conflict = SpecUpdateRequest {
        machine: "aspen3".to_string(),
        target_rev: "rev-1".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        expected_generation: Some(1),
    };
    assert_eq!(
        apply_spec_update(None, &create_conflict, NOW_MS),
        Err(SpecUpdateError::GenerationConflict {
            expected: 1,
            actual: 0,
        })
    );

    // Overflow at u64::MAX fails cleanly without wrapping.
    let mut maxed = spec2;
    maxed.spec_generation = u64::MAX;
    let overflow_req = SpecUpdateRequest {
        machine: "aspen3".to_string(),
        target_rev: "rev-3".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        expected_generation: Some(u64::MAX),
    };
    assert!(matches!(
        apply_spec_update(Some(&maxed), &overflow_req, NOW_MS + 30),
        Err(SpecUpdateError::InvalidInput { .. })
    ));
}

#[test]
fn apply_spec_update_rejects_invalid_and_control_char_inputs() {
    let cases = [
        SpecUpdateRequest {
            machine: String::new(),
            target_rev: "rev-1".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
            expected_generation: None,
        },
        SpecUpdateRequest {
            machine: "aspen\n3".to_string(),
            target_rev: "rev-1".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
            expected_generation: None,
        },
        SpecUpdateRequest {
            machine: "aspen 3".to_string(),
            target_rev: "rev-1".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
            expected_generation: None,
        },
        SpecUpdateRequest {
            machine: "a".repeat(MAX_MACHINE_NAME_BYTES + 1),
            target_rev: "rev-1".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
            expected_generation: None,
        },
        SpecUpdateRequest {
            machine: "aspen3".to_string(),
            target_rev: "rev\x001".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
            expected_generation: None,
        },
        SpecUpdateRequest {
            machine: "aspen3".to_string(),
            target_rev: "r".repeat(MAX_REV_BYTES + 1),
            target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
            expected_generation: None,
        },
        SpecUpdateRequest {
            machine: "aspen3".to_string(),
            target_rev: "rev-1".to_string(),
            target_flake_ref: " github:OnixResearch/onix-core#aspen3".to_string(),
            expected_generation: None,
        },
        SpecUpdateRequest {
            machine: "aspen3".to_string(),
            target_rev: "rev-1".to_string(),
            target_flake_ref: "github:OnixResearch/onix-core\t#aspen3".to_string(),
            expected_generation: None,
        },
    ];

    for req in &cases {
        assert!(
            matches!(
                apply_spec_update(None, req, NOW_MS),
                Err(SpecUpdateError::InvalidInput { .. })
            ),
            "expected InvalidInput for {req:?}"
        );
    }

    let current = sample_spec("rev-1", 1);
    let wrong_host = SpecUpdateRequest {
        machine: "aspen1".to_string(),
        target_rev: "rev-2".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen1".to_string(),
        expected_generation: Some(1),
    };
    assert!(matches!(
        apply_spec_update(Some(&current), &wrong_host, NOW_MS),
        Err(SpecUpdateError::InvalidInput { .. })
    ));
}

#[test]
fn upsert_condition_is_idempotent_and_enforces_bounds() {
    let mut status = sample_status(Some("rev-1"), 1, NOW_MS, vec![]);

    let ready_false = condition(
        MachineConditionKind::Ready,
        ConditionStatus::False,
        1,
        "booting",
    );
    assert_eq!(upsert_condition(&mut status, ready_false), Ok(()));
    assert_eq!(status.conditions.len(), 1);

    let ready_true = condition(
        MachineConditionKind::Ready,
        ConditionStatus::True,
        2,
        "ready",
    );
    assert_eq!(upsert_condition(&mut status, ready_true.clone()), Ok(()));
    assert_eq!(status.conditions.len(), 1);
    assert_eq!(status.conditions.first(), Some(&ready_true));

    // Reject control characters and oversized reason.
    let bad_ctrl = condition(
        MachineConditionKind::Degraded,
        ConditionStatus::True,
        2,
        "bad\nreason",
    );
    assert!(matches!(
        upsert_condition(&mut status, bad_ctrl),
        Err(SpecUpdateError::InvalidInput { .. })
    ));

    let too_long = condition(
        MachineConditionKind::Degraded,
        ConditionStatus::True,
        2,
        &"x".repeat(MAX_CONDITION_REASON_BYTES + 1),
    );
    assert!(matches!(
        upsert_condition(&mut status, too_long),
        Err(SpecUpdateError::InvalidInput { .. })
    ));

    // Enforce MAX_CONDITIONS_PER_MACHINE when inserting a distinct kind.
    status.conditions = (0..MAX_CONDITIONS_PER_MACHINE)
        .map(|idx| MachineCondition {
            kind: MachineConditionKind::Synced,
            status: ConditionStatus::True,
            observed_generation: idx as u64,
            reason: "preexisting".to_string(),
            updated_ms: NOW_MS,
        })
        .collect();
    let extra_kind = condition(MachineConditionKind::Ready, ConditionStatus::True, 1, "new");
    assert!(matches!(
        upsert_condition(&mut status, extra_kind),
        Err(SpecUpdateError::InvalidInput { .. })
    ));
}

#[test]
fn drift_types_roundtrip_via_serde_json() {
    let spec = sample_spec("rev-abc", 7);
    let Ok(spec_json) = serde_json::to_string(&spec) else {
        return assert_eq!("serialize", "ok");
    };
    let Ok(spec_back) = serde_json::from_str::<MachineSpec>(&spec_json) else {
        return assert_eq!("deserialize", "ok");
    };
    assert_eq!(spec, spec_back);

    let state = MachineDriftState::InSync {
        rev: "rev-abc".to_string(),
        generation: 7,
    };
    let Ok(state_json) = serde_json::to_string(&state) else {
        return assert_eq!("serialize", "ok");
    };
    let Ok(state_back) = serde_json::from_str::<MachineDriftState>(&state_json) else {
        return assert_eq!("deserialize", "ok");
    };
    assert_eq!(state, state_back);
}
