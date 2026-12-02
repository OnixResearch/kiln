use alloc::string::ToString;

fn assert_serde_roundtrips() {
    let spec = super::sample_spec("rev-abc", 7);
    let Ok(spec_json) = serde_json::to_string(&spec) else {
        return assert_eq!("serialize", "ok");
    };
    let Ok(spec_back) = serde_json::from_str::<super::super::MachineSpec>(&spec_json) else {
        return assert_eq!("deserialize", "ok");
    };
    assert_eq!(spec, spec_back);
    let state = super::super::MachineDriftState::InSync {
        rev: "rev-abc".to_string(),
        generation: 7,
    };
    let Ok(state_json) = serde_json::to_string(&state) else {
        return assert_eq!("serialize", "ok");
    };
    let Ok(state_back) = serde_json::from_str::<super::super::MachineDriftState>(&state_json)
    else {
        return assert_eq!("deserialize", "ok");
    };
    assert_eq!(state, state_back);
}

#[test]
fn upsert_condition_and_serde_roundtrip_work() {
    let mut status = super::sample_status(Some("rev-1"), 1, super::NOW_MS, alloc::vec![]);
    let ready_false = super::condition(
        super::super::MachineConditionKind::Ready,
        super::super::ConditionStatus::False,
        1,
        "booting",
    );
    assert_eq!(
        super::super::upsert_condition(&mut status, ready_false),
        Ok(())
    );
    let ready_true = super::condition(
        super::super::MachineConditionKind::Ready,
        super::super::ConditionStatus::True,
        2,
        "ready",
    );
    assert_eq!(
        super::super::upsert_condition(&mut status, ready_true.clone()),
        Ok(())
    );
    assert_eq!(status.conditions.first(), Some(&ready_true));

    for reason in [
        "bad\nreason".to_string(),
        "x".repeat(super::super::MAX_CONDITION_REASON_BYTES + 1),
    ] {
        let bad = super::condition(
            super::super::MachineConditionKind::Degraded,
            super::super::ConditionStatus::True,
            2,
            &reason,
        );
        assert!(matches!(
            super::super::upsert_condition(&mut status, bad),
            Err(super::super::SpecUpdateError::InvalidInput { .. })
        ));
    }

    status.conditions = (0..super::super::MAX_CONDITIONS_PER_MACHINE)
        .map(|idx| super::super::MachineCondition {
            kind: super::super::MachineConditionKind::Synced,
            status: super::super::ConditionStatus::True,
            observed_generation: idx as u64,
            reason: "preexisting".to_string(),
            updated_ms: super::NOW_MS,
        })
        .collect();
    let extra = super::condition(
        super::super::MachineConditionKind::Ready,
        super::super::ConditionStatus::True,
        1,
        "new",
    );
    assert!(matches!(
        super::super::upsert_condition(&mut status, extra),
        Err(super::super::SpecUpdateError::InvalidInput { .. })
    ));
    assert_serde_roundtrips();
}
