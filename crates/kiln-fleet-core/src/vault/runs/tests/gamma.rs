use alloc::string::ToString;

#[test]
// r[verify kiln.fleet.dispatch]
fn claims_are_requested_only_within_free_slots() {
    let policy = super::super::FleetPolicy::default();
    let decisions = crate::decision::DecisionLedger::default();
    let (ledger, _) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &[(super::started(), super::NOW)],
    );
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        super::NOW + super::HOUR,
    )];
    let tick = |free_slots: u32, ready_work: u32| {
        super::super::plan_tick(
            &super::super::TickInput {
                now_ms: super::NOW,
                ledger: &ledger,
                attempts: &attempts,
                free_slots,
                ready_work,
                decisions: &decisions,
            },
            &policy,
        )
    };
    assert!(tick(1, 5).is_empty());
    assert_eq!(
        tick(2, 5),
        alloc::vec![super::super::FleetEffect::ClaimNext]
    );
    assert!(tick(2, 0).is_empty());
    assert!(tick(0, 5).is_empty());

    let mut foreign = super::view(
        '2',
        super::super::AttemptViewState::Claimed,
        super::NOW + super::HOUR,
    );
    foreign.held_by_fleet = false;
    let others = [
        foreign,
        super::view(
            '3',
            super::super::AttemptViewState::Terminal,
            super::NOW + super::HOUR,
        ),
        super::view(
            '4',
            super::super::AttemptViewState::Verifying,
            super::NOW + super::HOUR,
        ),
        super::view('5', super::super::AttemptViewState::Claimed, super::NOW),
    ];
    let empty = super::super::SessionLedger::default();
    assert!(
        super::super::plan_tick(
            &super::super::TickInput {
                now_ms: super::NOW,
                ledger: &empty,
                attempts: &others,
                free_slots: 0,
                ready_work: 0,
                decisions: &decisions,
            },
            &policy
        )
        .is_empty()
    );
}

#[test]
// r[verify kiln.fleet.dispatch]
fn placement_markers_clear_on_bind_or_failure() {
    let policy = super::super::FleetPolicy::default();
    let decisions = crate::decision::DecisionLedger::default();
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Claimed,
        super::NOW + super::HOUR,
    )];
    let empty = super::super::SessionLedger::default();
    let input = super::super::TickInput {
        now_ms: super::NOW,
        ledger: &empty,
        attempts: &attempts,
        free_slots: 0,
        ready_work: 0,
        decisions: &decisions,
    };
    let effects = super::super::plan_tick(&input, &policy);
    assert_eq!(
        effects,
        alloc::vec![super::super::FleetEffect::Place {
            attempt: super::content('1'),
            fence: 1
        }]
    );
    let recorded = super::super::record_issued(&input, &effects).unwrap_or_else(|_| unreachable!());
    let cleared = super::super::clear_placing(&recorded, &super::content('1'));
    assert_eq!(
        super::super::plan_tick(
            &super::super::TickInput {
                ledger: &cleared,
                ..input
            },
            &policy
        ),
        effects
    );
    let bound =
        super::super::bind(&recorded, super::placing('1', 1)).unwrap_or_else(|_| unreachable!());
    assert!(bound.placing.is_empty());
    let gone = [super::view(
        '1',
        super::super::AttemptViewState::Terminal,
        super::NOW + super::HOUR,
    )];
    let pruned = super::super::record_issued(
        &super::super::TickInput {
            ledger: &recorded,
            attempts: &gone,
            ..input
        },
        &[],
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(pruned.placing.is_empty());
}

#[test]
// r[verify kiln.fleet.dispatch]
fn binding_is_idempotent_and_refuses_conflicts() {
    let session = super::placing('1', 1);
    let ledger = super::super::bind(&super::super::SessionLedger::default(), session.clone())
        .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::super::bind(&ledger, session.clone()),
        Ok(ledger.clone())
    );
    let code = |result: crate::types::CoreResult<super::super::SessionLedger>| {
        result.err().map(|diagnostic| diagnostic.code)
    };

    let mut moved = session.clone();
    moved.machine = "aspen1".to_string();
    assert_eq!(
        code(super::super::bind(&ledger, moved)),
        Some("fleet_session_bind".to_string())
    );
    let mut forged = super::placing('1', 2);
    forged.identity = super::content('9');
    assert_eq!(
        code(super::super::bind(
            &super::super::SessionLedger::default(),
            forged
        )),
        Some("fleet_session_bind".to_string())
    );
    assert_eq!(
        code(super::super::bind(&ledger, super::placing('1', 2))),
        Some("fleet_session_bind".to_string())
    );
    let mut advanced = super::placing('2', 1);
    advanced.state = super::super::SessionState::Working;
    assert_eq!(
        code(super::super::bind(&ledger, advanced)),
        Some("fleet_session_bind".to_string())
    );
    let mut bad_kind = super::placing('2', 1);
    bad_kind.kind = "o m p".to_string();
    assert!(super::super::bind(&ledger, bad_kind).is_err());

    let ended = super::super::observe(
        &ledger,
        &session.identity,
        super::super::Observation::Gone,
        super::NOW,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(super::super::bind(&ended, super::placing('1', 2)).is_ok());

    let mut full = super::super::SessionLedger::default();
    for index in 0..super::super::MAX_LIVE_FLEET_SESSIONS {
        let attempt = crate::types::ContentId::from_blake3_hex(alloc::format!("{index:064x}"))
            .unwrap_or_else(|_| unreachable!());
        let candidate = super::super::FleetSession::placing(
            super::super::Placement {
                attempt,
                fence: 1,
                work: super::content('f'),
                work_revision: 1,
                machine: "aspen3".to_string(),
                kind: "omp".to_string(),
            },
            super::NOW,
        )
        .unwrap_or_else(|_| unreachable!());
        full = super::super::bind(&full, candidate).unwrap_or_else(|_| unreachable!());
    }
    assert_eq!(
        code(super::super::bind(&full, super::placing('e', 1))),
        Some("fleet_session_limit".to_string())
    );
}

#[test]
// r[verify kiln.fleet.dispatch]
fn record_issued_refuses_unknown_targets() {
    let decisions = crate::decision::DecisionLedger::default();
    let ledger = super::super::SessionLedger::default();
    let input = super::tick_at(super::NOW, &ledger, &[], &decisions);
    for effect in [
        super::super::FleetEffect::Stop {
            session: super::content('1'),
        },
        super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1,
        },
        super::super::FleetEffect::Capture {
            session: super::content('1'),
            commit: "a".repeat(super::super::GIT_SHA1_HEX_BYTES),
        },
    ] {
        assert_eq!(
            super::super::record_issued(&input, &[effect])
                .err()
                .map(|diagnostic| diagnostic.code),
            Some("fleet_session_effect".to_string())
        );
    }
}

#[test]
// r[verify kiln.fleet.dispatch]
fn policy_defaults_and_bounds() {
    let policy = super::super::FleetPolicy::default();
    assert_eq!(policy.tick_ms, 15_000);
    assert_eq!(policy.renew_before_ms, 10 * super::MINUTE);
    assert_eq!(policy.blocked_decision_after_ms, 5 * super::MINUTE);
    assert_eq!(policy.nudge_after_ms, 10 * super::MINUTE);
    assert_eq!(policy.max_nudges, 2);
    assert_eq!(policy.attempt_lease_ms, super::HOUR);
    assert_eq!(policy.stale_observation_after_ms, 15 * super::MINUTE);
    assert_eq!(policy.stale_keep_waiting_leases, 2);
    assert!(policy.validate().is_ok());
    assert!(
        super::super::FleetPolicy {
            stale_observation_after_ms: 0,
            ..policy
        }
        .validate()
        .is_ok()
    );
    for invalid in [
        super::super::FleetPolicy {
            tick_ms: super::super::MIN_TICK_MS - 1,
            ..policy
        },
        super::super::FleetPolicy {
            renew_before_ms: policy.attempt_lease_ms,
            ..policy
        },
        super::super::FleetPolicy {
            attempt_lease_ms: crate::implementation::MAX_LEASE_MS + 1,
            ..policy
        },
        super::super::FleetPolicy {
            max_nudges: super::super::MAX_NUDGES_BOUND + 1,
            ..policy
        },
        super::super::FleetPolicy {
            nudge_after_ms: 0,
            ..policy
        },
        super::super::FleetPolicy {
            stale_keep_waiting_leases: 0,
            ..policy
        },
        super::super::FleetPolicy {
            stale_keep_waiting_leases: super::super::MAX_STALE_KEEP_WAITING_LEASES + 1,
            ..policy
        },
    ] {
        assert!(invalid.validate().is_err(), "{invalid:?}");
    }
}
