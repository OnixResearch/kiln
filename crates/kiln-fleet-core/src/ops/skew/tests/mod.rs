mod cases;
mod more;

use alloc::string::ToString;

pub(super) const NOW_MS: u64 = 1_800_000_000_000;

pub(super) fn sample_spec(rev: &str, generation: u64) -> super::MachineSpec {
    super::MachineSpec {
        machine: "aspen3".to_string(),
        target_rev: rev.to_string(),
        target_flake_ref: "github:OnixResearch/onix-core#aspen3".to_string(),
        spec_generation: generation,
        updated_ms: NOW_MS - 5_000,
    }
}

pub(super) fn condition(
    kind: super::MachineConditionKind,
    status: super::ConditionStatus,
    generation: u64,
    reason: &str,
) -> super::MachineCondition {
    super::MachineCondition {
        kind,
        status,
        observed_generation: generation,
        reason: reason.to_string(),
        updated_ms: NOW_MS - 1_000,
    }
}

pub(super) fn sample_status(
    rev: Option<&str>,
    generation: u64,
    reported_ms: u64,
    conditions: alloc::vec::Vec<super::MachineCondition>,
) -> super::MachineObservedStatus {
    super::MachineObservedStatus {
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
        NOW_MS - super::DEFAULT_STATUS_STALE_AFTER_MS,
        alloc::vec![
            condition(
                super::MachineConditionKind::Synced,
                super::ConditionStatus::True,
                4,
                "synced",
            ),
            condition(
                super::MachineConditionKind::Ready,
                super::ConditionStatus::True,
                4,
                "ready",
            ),
            condition(
                super::MachineConditionKind::SmokePassed,
                super::ConditionStatus::True,
                4,
                "ok",
            ),
        ],
    );

    assert_eq!(
        super::classify_machine_drift(
            Some(&spec),
            Some(&status),
            super::DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        super::MachineDriftState::InSync {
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
        alloc::vec![condition(
            super::MachineConditionKind::Ready,
            super::ConditionStatus::True,
            4,
            "ready",
        )],
    );
    assert_eq!(
        super::classify_machine_drift(
            Some(&spec),
            Some(&mismatch_status),
            super::DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        super::MachineDriftState::Drifted {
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
        alloc::vec![condition(
            super::MachineConditionKind::Ready,
            super::ConditionStatus::True,
            4,
            "ready",
        )],
    );
    assert_eq!(
        super::classify_machine_drift(
            Some(&spec),
            Some(&none_rev_status),
            super::DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        super::MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: None,
            expected_generation: 4,
            observed_generation: 4,
        }
    );
}

#[test]
fn lagging_observed_generation_and_missing_ready_report_drifted() {
    let spec = sample_spec("rev-bbb", 4);
    let lagging = sample_status(
        Some("rev-bbb"),
        3,
        NOW_MS,
        alloc::vec![condition(
            super::MachineConditionKind::Ready,
            super::ConditionStatus::True,
            3,
            "ready",
        )],
    );
    assert_eq!(
        super::classify_machine_drift(
            Some(&spec),
            Some(&lagging),
            super::DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        super::MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: Some("rev-bbb".to_string()),
            expected_generation: 4,
            observed_generation: 3,
        }
    );

    let without_ready = sample_status(Some("rev-bbb"), 4, NOW_MS, alloc::vec![]);
    assert_eq!(
        super::classify_machine_drift(
            Some(&spec),
            Some(&without_ready),
            super::DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        super::MachineDriftState::Drifted {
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
        alloc::vec![condition(
            super::MachineConditionKind::Ready,
            super::ConditionStatus::False,
            4,
            "restarting",
        )],
    );
    assert_eq!(
        super::classify_machine_drift(
            Some(&spec),
            Some(&ready_false),
            super::DEFAULT_STATUS_STALE_AFTER_MS,
            NOW_MS
        ),
        super::MachineDriftState::Drifted {
            expected_rev: "rev-bbb".to_string(),
            observed_rev: Some("rev-bbb".to_string()),
            expected_generation: 4,
            observed_generation: 4,
        }
    );
}
