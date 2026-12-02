//! Shared test fixtures for continuation scenarios.

pub(super) const START_MS: u64 = 1_000_000;

pub(super) fn view(store_version: u64) -> super::super::CampaignView {
    super::super::CampaignView {
        store_version,
        complete: false,
        cancelled: false,
        paused: false,
        unapplied_effect: false,
    }
}

pub(super) fn hint(
    kind: super::super::WakeKind,
    observed_version: Option<u64>,
) -> super::super::WakeHint {
    super::super::WakeHint {
        kind,
        observed_version,
    }
}

pub(super) fn after_batch(
    outcome: super::super::BatchOutcome,
    store_version: u64,
) -> super::super::ContinuationRecord {
    let mut record = super::super::ContinuationRecord::new("campaign");
    record.apply_outcome(
        outcome,
        store_version,
        0,
        START_MS,
        &super::super::ContinuationPolicy::DEFAULT,
    );
    record
}

pub(super) fn drive(reason: super::super::DriveReason) -> super::super::ContinuationStep {
    super::super::ContinuationStep::Drive { reason }
}
