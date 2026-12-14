use alloc::string::ToString;

fn assert_let_lease_lapse(
    ledger: &super::super::SessionLedger,
    decisions: &crate::decision::DecisionLedger,
    decision_id: &crate::types::ContentId,
    session: &crate::types::ContentId,
    t1: u64,
) {
    let policy = super::super::FleetPolicy::default();
    let lease = t1 + 5 * super::MINUTE;
    let lapse_decisions = super::answer_choice(
        decisions,
        decision_id,
        "let the lease lapse",
        t1 + super::MINUTE,
    );
    let lapse_input = super::super::TickInput {
        now_ms: t1 + 2 * super::MINUTE,
        ledger,
        attempts: &[super::view(
            '1',
            super::super::AttemptViewState::Executing,
            lease,
        )],
        free_slots: 0,
        ready_work: 0,
        decisions: &lapse_decisions,
    };
    assert!(super::super::plan_tick(&lapse_input, &policy).is_empty());
    let lapsed_ledger = super::super::record_issued_with_policy(&lapse_input, &[], &policy)
        .unwrap_or_else(|_| unreachable!());
    assert!(
        super::super::plan_tick(
            &super::super::TickInput {
                ledger: &lapsed_ledger,
                ..lapse_input
            },
            &policy
        )
        .is_empty()
    );
    assert_eq!(
        super::super::plan_tick(
            &super::super::TickInput {
                now_ms: lease,
                ledger: &lapsed_ledger,
                attempts: &[super::view(
                    '1',
                    super::super::AttemptViewState::Executing,
                    lease
                )],
                free_slots: 0,
                ready_work: 0,
                decisions: &lapse_decisions,
            },
            &policy
        ),
        alloc::vec![super::super::FleetEffect::Stop {
            session: session.clone()
        }]
    );
}

#[test]
// r[verify kiln.fleet.dispatch] r[verify kiln.fleet.decisions]
fn stale_decision_cancel_and_let_lease_lapse() {
    let policy = super::super::FleetPolicy::default();
    let (ledger, session) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &super::working(super::NOW),
    );
    let t1 = super::NOW + 20 * super::MINUTE;
    let lease = t1 + 5 * super::MINUTE;
    let (decisions, d1) = crate::decision::raise(
        &crate::decision::DecisionLedger::default(),
        &session,
        &super::content('1'),
        &super::super::commit::session_question(
            super::entry_of(&ledger, &session),
            super::super::commit::SessionQuestion::StaleObservation {
                age_ms: 20 * super::MINUTE,
            },
        ),
        t1,
    )
    .unwrap_or_else(|_| unreachable!());

    assert_let_lease_lapse(&ledger, &decisions, &d1.identity, &session, t1);

    let cancel_decisions =
        super::answer_choice(&decisions, &d1.identity, "cancel", t1 + super::MINUTE);
    let cancel_effects = super::super::plan_tick(
        &super::super::TickInput {
            now_ms: t1 + 2 * super::MINUTE,
            ledger: &ledger,
            attempts: &[super::view(
                '1',
                super::super::AttemptViewState::Executing,
                lease,
            )],
            free_slots: 0,
            ready_work: 0,
            decisions: &cancel_decisions,
        },
        &policy,
    );
    assert_eq!(
        cancel_effects,
        alloc::vec![
            super::super::FleetEffect::Cancel {
                attempt: super::content('1'),
                fence: 1,
                cause: "operator cancelled unobserved session".to_string(),
            },
            super::super::FleetEffect::Stop { session }
        ]
    );
}

#[test]
// r[verify kiln.fleet.dispatch]
fn handoff_received_and_captured_are_exempt_from_stale_observation() {
    let policy = super::super::FleetPolicy::default();
    let decisions = crate::decision::DecisionLedger::default();
    let commit = "a".repeat(super::super::GIT_SHA1_HEX_BYTES);
    let mut steps = super::working(super::NOW - 2 * super::HOUR);
    steps.push((
        super::super::Observation::Handoff {
            commit: commit.clone(),
        },
        super::NOW - super::HOUR,
    ));
    let (ledger, session) = super::bind_with(&super::super::SessionLedger::default(), '1', &steps);
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        super::NOW + super::MINUTE,
    )];
    let effects = super::super::plan_tick(
        &super::super::TickInput {
            now_ms: super::NOW,
            ledger: &ledger,
            attempts: &attempts,
            free_slots: 0,
            ready_work: 0,
            decisions: &decisions,
        },
        &policy,
    );
    assert!(effects.contains(&super::super::FleetEffect::Renew {
        attempt: super::content('1'),
        fence: 1
    }));
    assert!(effects.contains(&super::super::FleetEffect::Capture {
        session: session.clone(),
        commit
    }));

    let captured = super::super::observe(
        &ledger,
        &session,
        super::super::Observation::Captured,
        super::NOW - super::HOUR,
    )
    .unwrap_or_else(|_| unreachable!());
    let captured_effects = super::super::plan_tick(
        &super::super::TickInput {
            now_ms: super::NOW,
            ledger: &captured,
            attempts: &attempts,
            free_slots: 0,
            ready_work: 0,
            decisions: &decisions,
        },
        &policy,
    );
    assert_eq!(
        captured_effects,
        alloc::vec![super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1
        }]
    );
}

#[test]
// r[verify kiln.fleet.dispatch]
fn ledgers_round_trip_and_phases_map() {
    let mut steps = super::working(super::NOW);
    steps.push((
        super::status(super::super::AgentStatus::Blocked),
        super::NOW,
    ));
    let (ledger, _) = super::bind_with(&super::super::SessionLedger::default(), '1', &steps);
    let encoded = serde_json::to_string(&ledger).unwrap_or_else(|_| unreachable!());
    let decoded: super::super::SessionLedger =
        serde_json::from_str(&encoded).unwrap_or_else(|_| unreachable!());
    assert_eq!(decoded, ledger);
    assert_eq!(
        super::super::AttemptViewState::from_phase(crate::implementation::AttemptPhase::Verifying),
        super::super::AttemptViewState::Verifying
    );
    assert_eq!(
        super::super::AttemptViewState::from_phase(crate::implementation::AttemptPhase::Superseded),
        super::super::AttemptViewState::Terminal
    );
    assert_eq!(
        super::super::session_identity(&super::content('1'), 1),
        Ok(super::placing('1', 1).identity)
    );
    assert_ne!(
        super::super::session_identity(&super::content('1'), 2),
        Ok(super::placing('1', 1).identity)
    );
}

#[test]
// r[verify kiln.fleet.dispatch]
fn renewal_follows_the_lease_and_live_sessions_only() {
    let (ledger, session) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &super::working(super::NOW - super::HOUR),
    );
    let decisions = crate::decision::DecisionLedger::default();
    let policy = super::super::FleetPolicy {
        stale_observation_after_ms: 0,
        ..super::super::FleetPolicy::default()
    };
    let tick = |ledger: &super::super::SessionLedger, lease: u64| {
        let attempts = [super::view(
            '1',
            super::super::AttemptViewState::Executing,
            lease,
        )];
        let input = super::tick_at(super::NOW, ledger, &attempts, &decisions);
        let effects = super::super::plan_tick(&input, &policy);
        let recorded =
            super::super::record_issued(&input, &effects).unwrap_or_else(|_| unreachable!());
        (effects, recorded)
    };
    assert!(
        tick(&ledger, super::NOW + policy.renew_before_ms + 1)
            .0
            .is_empty()
    );
    let (effects, recorded) = tick(&ledger, super::NOW + policy.renew_before_ms);
    assert_eq!(
        effects,
        alloc::vec![super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1
        }]
    );
    assert!(
        tick(&recorded, super::NOW + policy.renew_before_ms)
            .0
            .is_empty()
    );
    assert_eq!(tick(&recorded, super::NOW + super::MINUTE).0.len(), 1);
    assert_eq!(
        tick(&ledger, super::NOW).0,
        alloc::vec![super::super::FleetEffect::Stop { session }]
    );
    let (placing_ledger, _) = super::bind_with(&super::super::SessionLedger::default(), '1', &[]);
    assert!(
        tick(&placing_ledger, super::NOW + super::MINUTE)
            .0
            .is_empty()
    );
}
