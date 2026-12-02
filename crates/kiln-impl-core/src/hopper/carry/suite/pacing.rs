//! Policy bounds, hint coalescing, and idle rescan tests.

#[test]
fn policy_bounds_and_capped_doubling_backoff() {
    let policy = super::super::ContinuationPolicy::DEFAULT;
    assert!(policy.validate().is_ok());
    for broken in [
        super::super::ContinuationPolicy {
            rescan_interval_ms: 0,
            ..policy
        },
        super::super::ContinuationPolicy {
            retry_max_ms: super::super::MAX_INTERVAL_MS + 1,
            ..policy
        },
        super::super::ContinuationPolicy {
            retry_base_ms: super::super::DEFAULT_RETRY_MAX_MS + 1,
            ..policy
        },
        super::super::ContinuationPolicy {
            max_consecutive_failures: 0,
            ..policy
        },
        super::super::ContinuationPolicy {
            max_batches: super::super::MAX_BATCHES + 1,
            ..policy
        },
    ] {
        assert!(broken.validate().is_err(), "{broken:?}");
    }
    assert_eq!(policy.backoff_ms(1), super::super::DEFAULT_RETRY_BASE_MS);
    assert_eq!(
        policy.backoff_ms(2),
        2 * super::super::DEFAULT_RETRY_BASE_MS
    );
    assert_eq!(
        policy.backoff_ms(3),
        4 * super::super::DEFAULT_RETRY_BASE_MS
    );
    assert_eq!(policy.backoff_ms(8), super::super::DEFAULT_RETRY_MAX_MS);
    assert_eq!(
        policy.backoff_ms(u32::MAX),
        super::super::DEFAULT_RETRY_MAX_MS
    );
    assert_eq!(
        super::super::WakeKind::parse("capacity").ok(),
        Some(super::super::WakeKind::Capacity)
    );
    assert!(super::super::WakeKind::parse("deploy").is_err());
}

// r[verify kiln.implementation.campaign.continuation.scenario.coalesce]
#[test]
fn duplicate_and_out_of_order_hints_coalesce_and_mid_batch_hints_stay_pending() {
    let policy = super::super::ContinuationPolicy::DEFAULT;
    let mut record = super::fixture::after_batch(super::super::BatchOutcome::Waiting, 7);
    for wake in [
        super::fixture::hint(super::super::WakeKind::Review, Some(9)),
        super::fixture::hint(super::super::WakeKind::Review, Some(8)),
        super::fixture::hint(super::super::WakeKind::Capacity, None),
    ] {
        record.record_hint(wake);
    }
    assert_eq!(
        record.demand,
        alloc::collections::BTreeSet::from([
            super::super::WakeKind::Review,
            super::super::WakeKind::Capacity,
        ])
    );
    assert_eq!(record.demand_sequence, 3);
    assert_eq!(record.highest_hinted_version, Some(9));
    assert_eq!(
        record.decide(super::fixture::view(7), super::fixture::START_MS, &policy),
        super::fixture::drive(super::super::DriveReason::WakeDemand)
    );
    assert!(record.validate().is_ok());

    let consumed = record.demand_sequence;
    record.record_hint(super::fixture::hint(
        super::super::WakeKind::Verification,
        None,
    ));
    record.apply_outcome(
        super::super::BatchOutcome::Waiting,
        8,
        consumed,
        super::fixture::START_MS + 1,
        &policy,
    );
    assert!(record.pending_demand());
    assert_eq!(
        record.decide(
            super::fixture::view(8),
            super::fixture::START_MS + 1,
            &policy
        ),
        super::fixture::drive(super::super::DriveReason::WakeDemand)
    );
    let consumed = record.demand_sequence;
    record.apply_outcome(
        super::super::BatchOutcome::Waiting,
        8,
        consumed,
        super::fixture::START_MS + 2,
        &policy,
    );
    assert!(!record.pending_demand());
    assert!(record.demand.is_empty());
    assert!(record.validate().is_ok());
}

// r[verify kiln.implementation.campaign.continuation.scenario.idle]
#[test]
fn waiting_campaigns_do_not_drive_until_news_or_the_rescan() {
    let policy = super::super::ContinuationPolicy::DEFAULT;
    let fresh = super::super::ContinuationRecord::new("campaign");
    assert_eq!(
        fresh.decide(super::fixture::view(1), super::fixture::START_MS, &policy),
        super::fixture::drive(super::super::DriveReason::FirstStep)
    );
    let record = super::fixture::after_batch(super::super::BatchOutcome::Waiting, 7);
    let rescan = super::fixture::START_MS + super::super::DEFAULT_RESCAN_INTERVAL_MS;
    assert_eq!(
        record.decide(
            super::fixture::view(7),
            super::fixture::START_MS + 1,
            &policy
        ),
        super::super::ContinuationStep::Wait {
            reason: super::super::WaitReason::AwaitingObservation,
            until_ms: Some(rescan),
        }
    );
    assert_eq!(
        record.decide(super::fixture::view(7), rescan, &policy),
        super::fixture::drive(super::super::DriveReason::Rescan)
    );
    assert_eq!(
        record.decide(
            super::fixture::view(8),
            super::fixture::START_MS + 1,
            &policy
        ),
        super::fixture::drive(super::super::DriveReason::VersionChanged)
    );
    let limited = super::fixture::after_batch(super::super::BatchOutcome::OperationLimit, 7);
    assert_eq!(
        limited.decide(
            super::fixture::view(7),
            super::fixture::START_MS + 1,
            &policy
        ),
        super::fixture::drive(super::super::DriveReason::OperationLimit)
    );
}
