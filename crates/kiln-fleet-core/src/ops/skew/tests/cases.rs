use alloc::string::ToString;

#[test]
fn degraded_and_smoke_passed_false_override_matching_rev() {
    let spec = super::sample_spec("rev-bbb", 4);
    let classify = |conditions| {
        let status = super::sample_status(Some("rev-bbb"), 4, super::NOW_MS, conditions);
        super::super::classify_machine_drift(
            Some(&spec),
            Some(&status),
            super::super::DEFAULT_STATUS_STALE_AFTER_MS,
            super::NOW_MS,
        )
    };
    assert_eq!(
        classify(alloc::vec![
            super::condition(
                super::super::MachineConditionKind::Ready,
                super::super::ConditionStatus::True,
                4,
                "ready",
            ),
            super::condition(
                super::super::MachineConditionKind::Degraded,
                super::super::ConditionStatus::True,
                4,
                "systemd unit kiln-fleet failed",
            ),
        ]),
        super::super::MachineDriftState::Degraded {
            reason: "systemd unit kiln-fleet failed".to_string(),
        }
    );
    assert_eq!(
        classify(alloc::vec![super::condition(
            super::super::MachineConditionKind::SmokePassed,
            super::super::ConditionStatus::False,
            4,
            "health probe returned 503",
        )]),
        super::super::MachineDriftState::Degraded {
            reason: "health probe returned 503".to_string(),
        }
    );
    assert_eq!(
        classify(alloc::vec![super::condition(
            super::super::MachineConditionKind::SmokePassed,
            super::super::ConditionStatus::False,
            4,
            "",
        )]),
        super::super::MachineDriftState::Degraded {
            reason: "smoke check failed".to_string(),
        }
    );
}

#[test]
fn stale_status_or_missing_inputs_return_unknown() {
    let spec = super::sample_spec("rev-bbb", 4);
    let stale_status = super::sample_status(
        Some("rev-bbb"),
        4,
        super::NOW_MS - super::super::DEFAULT_STATUS_STALE_AFTER_MS - 1,
        alloc::vec![super::condition(
            super::super::MachineConditionKind::Degraded,
            super::super::ConditionStatus::True,
            4,
            "stale-degraded",
        )],
    );
    assert!(matches!(
        super::super::classify_machine_drift(
            Some(&spec),
            Some(&stale_status),
            super::super::DEFAULT_STATUS_STALE_AFTER_MS,
            super::NOW_MS
        ),
        super::super::MachineDriftState::Unknown { .. }
    ));
    assert!(matches!(
        super::super::classify_machine_drift(
            None,
            Some(&stale_status),
            super::super::DEFAULT_STATUS_STALE_AFTER_MS,
            super::NOW_MS
        ),
        super::super::MachineDriftState::Unknown { .. }
    ));
    assert!(matches!(
        super::super::classify_machine_drift(
            Some(&spec),
            None,
            super::super::DEFAULT_STATUS_STALE_AFTER_MS,
            super::NOW_MS
        ),
        super::super::MachineDriftState::Unknown { .. }
    ));

    let mut wrong_machine = super::sample_status(Some("rev-bbb"), 4, super::NOW_MS, alloc::vec![]);
    wrong_machine.machine = "aspen1".to_string();
    assert!(matches!(
        super::super::classify_machine_drift(
            Some(&spec),
            Some(&wrong_machine),
            super::super::DEFAULT_STATUS_STALE_AFTER_MS,
            super::NOW_MS
        ),
        super::super::MachineDriftState::Unknown { .. }
    ));
}

#[test]
fn apply_spec_update_enforces_monotonic_cas_and_rejects_conflicts() {
    let req1 = super::super::SpecUpdateRequest {
        machine: "aspen3".to_string(),
        target_rev: "rev-1".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        expected_generation: None,
    };
    let Ok(spec1) = super::super::apply_spec_update(None, &req1, super::NOW_MS) else {
        return assert_eq!("ok", "err");
    };
    assert_eq!(spec1.spec_generation, 1);

    let req2 = super::super::SpecUpdateRequest {
        expected_generation: Some(1),
        target_rev: "rev-2".to_string(),
        ..req1.clone()
    };
    let Ok(spec2) = super::super::apply_spec_update(Some(&spec1), &req2, super::NOW_MS + 10) else {
        return assert_eq!("ok", "err");
    };
    assert_eq!(spec2.spec_generation, 2);

    let stale_req = super::super::SpecUpdateRequest {
        expected_generation: Some(1),
        target_rev: "rev-stale".to_string(),
        ..req1.clone()
    };
    assert_eq!(
        super::super::apply_spec_update(Some(&spec2), &stale_req, super::NOW_MS + 20),
        Err(super::super::SpecUpdateError::GenerationConflict {
            expected: 1,
            actual: 2,
        })
    );
    assert_eq!(
        super::super::apply_spec_update(None, &stale_req, super::NOW_MS),
        Err(super::super::SpecUpdateError::GenerationConflict {
            expected: 1,
            actual: 0,
        })
    );

    let mut maxed = spec2;
    maxed.spec_generation = u64::MAX;
    let overflow_req = super::super::SpecUpdateRequest {
        expected_generation: Some(u64::MAX),
        target_rev: "rev-3".to_string(),
        ..req1
    };
    assert!(matches!(
        super::super::apply_spec_update(Some(&maxed), &overflow_req, super::NOW_MS + 30),
        Err(super::super::SpecUpdateError::InvalidInput { .. })
    ));
}

#[test]
fn apply_spec_update_rejects_invalid_and_control_char_inputs() {
    let base = super::super::SpecUpdateRequest {
        machine: "aspen3".to_string(),
        target_rev: "rev-1".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        expected_generation: None,
    };
    let cases = [
        super::super::SpecUpdateRequest {
            machine: alloc::string::String::new(),
            ..base.clone()
        },
        super::super::SpecUpdateRequest {
            machine: "aspen\n3".to_string(),
            ..base.clone()
        },
        super::super::SpecUpdateRequest {
            machine: "aspen 3".to_string(),
            ..base.clone()
        },
        super::super::SpecUpdateRequest {
            machine: "a".repeat(super::super::MAX_MACHINE_NAME_BYTES + 1),
            ..base.clone()
        },
        super::super::SpecUpdateRequest {
            target_rev: "rev\x001".to_string(),
            ..base.clone()
        },
        super::super::SpecUpdateRequest {
            target_rev: "r".repeat(super::super::MAX_REV_BYTES + 1),
            ..base.clone()
        },
        super::super::SpecUpdateRequest {
            target_flake_ref: " github:OnixResearch/onix-core#aspen3".to_string(),
            ..base.clone()
        },
        super::super::SpecUpdateRequest {
            target_flake_ref: "github:OnixResearch/onix-core\t#aspen3".to_string(),
            ..base
        },
    ];
    for req in &cases {
        assert!(matches!(
            super::super::apply_spec_update(None, req, super::NOW_MS),
            Err(super::super::SpecUpdateError::InvalidInput { .. })
        ));
    }

    let current = super::sample_spec("rev-1", 1);
    let wrong_host = super::super::SpecUpdateRequest {
        machine: "aspen1".to_string(),
        target_rev: "rev-2".to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen1".to_string(),
        expected_generation: Some(1),
    };
    assert!(matches!(
        super::super::apply_spec_update(Some(&current), &wrong_host, super::NOW_MS),
        Err(super::super::SpecUpdateError::InvalidInput { .. })
    ));
}
