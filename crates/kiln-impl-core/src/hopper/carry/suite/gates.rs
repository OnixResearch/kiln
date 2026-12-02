//! Pause, cancel, completion, failure backoff, and record validation tests.

fn assert_reconciling_view(
    record: &super::super::ContinuationRecord,
    reconciling: super::super::CampaignView,
    policy: &super::super::ContinuationPolicy,
) {
    assert_eq!(
        record.decide(reconciling, super::fixture::START_MS + 1, policy),
        super::super::ContinuationStep::Wait {
            reason: super::super::WaitReason::AwaitingObservation,
            until_ms: Some(super::fixture::START_MS + super::super::DEFAULT_RESCAN_INTERVAL_MS),
        },
        "an unresolved effect waits for its owner instead of busy-reconciling"
    );
    assert_eq!(
        record.decide(
            super::super::CampaignView {
                store_version: 8,
                ..reconciling
            },
            super::fixture::START_MS + 1,
            policy,
        ),
        super::fixture::drive(super::super::DriveReason::VersionChanged)
    );
    let mut hinted = record.clone();
    hinted.record_hint(super::fixture::hint(
        super::super::WakeKind::Reconciliation,
        None,
    ));
    assert_eq!(
        hinted.decide(reconciling, super::fixture::START_MS + 1, policy),
        super::fixture::drive(super::super::DriveReason::WakeDemand)
    );
}

// r[verify kiln.implementation.campaign.continuation.scenario.pause]
#[test]
fn pause_cancel_and_completion_bound_admission_but_not_reconciliation() {
    let policy = super::super::ContinuationPolicy::DEFAULT;
    let record = super::fixture::after_batch(super::super::BatchOutcome::Waiting, 7);
    let paused = super::super::CampaignView {
        paused: true,
        ..super::fixture::view(7)
    };
    assert_eq!(
        record.decide(paused, super::fixture::START_MS + 1, &policy),
        super::super::ContinuationStep::Wait {
            reason: super::super::WaitReason::Paused,
            until_ms: None,
        }
    );
    for reconciling in [
        super::super::CampaignView {
            unapplied_effect: true,
            ..paused
        },
        super::super::CampaignView {
            cancelled: true,
            paused: true,
            unapplied_effect: true,
            ..super::fixture::view(7)
        },
    ] {
        assert_reconciling_view(&record, reconciling, &policy);
    }
    assert_eq!(
        record.decide(
            super::super::CampaignView {
                cancelled: true,
                ..super::fixture::view(7)
            },
            super::fixture::START_MS + 1,
            &policy,
        ),
        super::super::ContinuationStep::Stop {
            reason: super::super::StopReason::Cancelled,
        }
    );
    assert_eq!(
        record.decide(
            super::super::CampaignView {
                complete: true,
                ..super::fixture::view(7)
            },
            super::fixture::START_MS + 1,
            &policy,
        ),
        super::super::ContinuationStep::Stop {
            reason: super::super::StopReason::Complete,
        }
    );
}

fn assert_non_failure_outcomes_do_not_backoff(policy: &super::super::ContinuationPolicy) {
    for outcome in [
        super::super::BatchOutcome::StaleVersion,
        super::super::BatchOutcome::AdmissionRefused,
    ] {
        let mut other = super::super::ContinuationRecord::new("campaign");
        other.apply_outcome(outcome, 7, 0, super::fixture::START_MS, policy);
        assert_eq!(other.consecutive_failures, 0, "{outcome:?}");
        assert_eq!(other.next_eligible_ms, 0, "{outcome:?}");
    }
    let mut stale = super::super::ContinuationRecord::new("campaign");
    stale.apply_outcome(
        super::super::BatchOutcome::StaleVersion,
        7,
        0,
        super::fixture::START_MS,
        policy,
    );
    assert_eq!(
        stale.decide(super::fixture::view(7), super::fixture::START_MS, policy),
        super::fixture::drive(super::super::DriveReason::VersionChanged)
    );
}

fn assert_exhaustion_and_operator_reset(
    record: &mut super::super::ContinuationRecord,
    consumed: u64,
    retry: u64,
    policy: &super::super::ContinuationPolicy,
) {
    record.apply_outcome(
        super::super::BatchOutcome::Failed,
        7,
        consumed,
        retry,
        policy,
    );
    record.apply_outcome(
        super::super::BatchOutcome::Failed,
        7,
        consumed,
        retry,
        policy,
    );
    assert_eq!(
        record.decide(super::fixture::view(7), u64::MAX, policy),
        super::super::ContinuationStep::Stop {
            reason: super::super::StopReason::FailureBudgetExhausted,
        }
    );
    record.record_hint(super::fixture::hint(super::super::WakeKind::Operator, None));
    assert_eq!(record.consecutive_failures, 0);
    assert_eq!(
        record.decide(super::fixture::view(7), retry, policy),
        super::fixture::drive(super::super::DriveReason::WakeDemand)
    );
}

// r[verify kiln.implementation.campaign.continuation.scenario.backoff]
#[test]
fn only_failures_back_off_and_exhaust_the_budget_until_an_operator_hint() {
    let policy = super::super::ContinuationPolicy {
        max_consecutive_failures: 3,
        ..super::super::ContinuationPolicy::DEFAULT
    };
    let mut record = super::super::ContinuationRecord::new("campaign");
    record.record_hint(super::fixture::hint(super::super::WakeKind::Source, None));
    let consumed = record.demand_sequence;
    record.apply_outcome(
        super::super::BatchOutcome::Failed,
        7,
        consumed,
        super::fixture::START_MS,
        &policy,
    );
    assert_eq!(record.consecutive_failures, 1);
    assert!(record.pending_demand());
    let retry = super::fixture::START_MS + super::super::DEFAULT_RETRY_BASE_MS;
    assert_eq!(
        record.decide(
            super::fixture::view(7),
            super::fixture::START_MS + 1,
            &policy
        ),
        super::super::ContinuationStep::Wait {
            reason: super::super::WaitReason::Backoff,
            until_ms: Some(retry),
        }
    );
    let mut undemanded = super::super::ContinuationRecord::new("campaign");
    undemanded.apply_outcome(
        super::super::BatchOutcome::Failed,
        7,
        0,
        super::fixture::START_MS,
        &policy,
    );
    assert_eq!(
        undemanded.decide(super::fixture::view(7), retry, &policy),
        super::fixture::drive(super::super::DriveReason::Retry),
        "a failure without demand retries at its deadline, not at the rescan"
    );
    assert_eq!(
        record.decide(super::fixture::view(7), retry, &policy),
        super::fixture::drive(super::super::DriveReason::WakeDemand)
    );
    assert_non_failure_outcomes_do_not_backoff(&policy);
    assert_exhaustion_and_operator_reset(&mut record, consumed, retry, &policy);
}

#[test]
fn inconsistent_records_are_refused() {
    let mut record = super::super::ContinuationRecord::new("campaign");
    assert!(record.validate().is_ok());
    record.consumed_sequence = 1;
    assert!(record.validate().is_err());
    let mut demand_without_hint = super::super::ContinuationRecord::new("campaign");
    demand_without_hint
        .demand
        .insert(super::super::WakeKind::Review);
    assert!(demand_without_hint.validate().is_err());
    let mut other_schema = super::super::ContinuationRecord::new("campaign");
    other_schema.schema = "kiln.implementation-campaign-continuation.v0".into();
    assert!(other_schema.validate().is_err());
}
