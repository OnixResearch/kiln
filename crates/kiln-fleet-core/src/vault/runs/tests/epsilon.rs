fn assert_stale_recovery(
    recorded: &super::super::SessionLedger,
    decisions_with_open: &crate::decision::DecisionLedger,
    open_decision_id: &crate::types::ContentId,
    session: &crate::types::ContentId,
    stale_now: u64,
) {
    let policy = super::super::FleetPolicy::default();
    let recovered_now = stale_now + super::MINUTE;
    let recovered = super::super::observe(
        recorded,
        session,
        super::status(super::super::AgentStatus::Working),
        recovered_now,
    )
    .unwrap_or_else(|_| unreachable!());
    let (closed_decisions, closed_ids) =
        crate::decision::close_stale_for_session(decisions_with_open, session, recovered_now);
    assert_eq!(closed_ids, alloc::vec![open_decision_id.clone()]);
    assert!(closed_decisions.open_for_session(session).is_none());
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        recovered_now + super::MINUTE,
    )];
    assert_eq!(
        super::super::plan_tick(
            &super::tick_at(recovered_now, &recovered, &attempts, &closed_decisions),
            &policy
        ),
        alloc::vec![super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1
        }]
    );
}

fn extract_stale_question(
    effects: &[super::super::FleetEffect],
    session: &crate::types::ContentId,
) -> alloc::string::String {
    assert!(!effects.iter().any(|effect| matches!(
        effect,
        super::super::FleetEffect::Renew { .. }
            | super::super::FleetEffect::Cancel { .. }
            | super::super::FleetEffect::Stop { .. }
    )));
    match effects {
        [
            super::super::FleetEffect::RaiseDecision {
                session: target,
                question,
            },
        ] if target == session => {
            assert!(question.contains("unobserved for 16 minutes"));
            assert!(question.contains("aspen3"));
            assert!(question.contains("keep waiting, cancel, or let the lease lapse"));
            question.clone()
        }
        other => unreachable!("expected one stale RaiseDecision, got {other:?}"),
    }
}

#[test]
// r[verify kiln.fleet.dispatch] r[verify kiln.fleet.decisions]
fn stale_working_session_stops_renewing_and_raises_one_decision() {
    let policy = super::super::FleetPolicy::default();
    let (ledger, session) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &super::working(super::NOW),
    );
    let decisions = crate::decision::DecisionLedger::default();

    let before_bound = super::NOW + policy.stale_observation_after_ms - 1;
    let fresh_attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        before_bound + super::MINUTE,
    )];
    assert_eq!(
        super::super::plan_tick(
            &super::tick_at(before_bound, &ledger, &fresh_attempts, &decisions),
            &policy
        ),
        alloc::vec![super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1
        }]
    );

    let stale_now = super::NOW + policy.stale_observation_after_ms + super::MINUTE;
    let stale_attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        stale_now + super::MINUTE,
    )];
    let stale_input = super::tick_at(stale_now, &ledger, &stale_attempts, &decisions);
    let effects = super::super::plan_tick(&stale_input, &policy);
    let question = extract_stale_question(&effects, &session);
    let recorded = super::super::record_issued_with_policy(&stale_input, &effects, &policy)
        .unwrap_or_else(|_| unreachable!());
    assert!(super::entry_of(&recorded, &session).stale_decision_raised);
    assert!(!super::entry_of(&recorded, &session).decision_raised);
    let (decisions_with_open, open_decision) = crate::decision::raise(
        &decisions,
        &session,
        &super::content('1'),
        &question,
        stale_now,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(
        super::super::plan_tick(
            &super::tick_at(stale_now, &recorded, &stale_attempts, &decisions_with_open),
            &policy
        )
        .is_empty()
    );
    assert_stale_recovery(
        &recorded,
        &decisions_with_open,
        &open_decision.identity,
        &session,
        stale_now,
    );
}

fn run_keep_waiting_renewal(
    ledger: &super::super::SessionLedger,
    decisions: &crate::decision::DecisionLedger,
    now_ms: u64,
    lease_ms: u64,
    policy: &super::super::FleetPolicy,
) -> super::super::SessionLedger {
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        lease_ms,
    )];
    let input = super::tick_at(now_ms, ledger, &attempts, decisions);
    let effects = super::super::plan_tick(&input, policy);
    assert_eq!(
        effects,
        alloc::vec![super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1
        }]
    );
    super::super::record_issued_with_policy(&input, &effects, policy)
        .unwrap_or_else(|_| unreachable!())
}

fn raise_and_keep_waiting(
    ledger: &super::super::SessionLedger,
    session: &crate::types::ContentId,
    t1: u64,
    lease1: u64,
    policy: &super::super::FleetPolicy,
) -> (super::super::SessionLedger, crate::decision::DecisionLedger) {
    let decisions = crate::decision::DecisionLedger::default();
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        lease1,
    )];
    let input = super::tick_at(t1, ledger, &attempts, &decisions);
    let effects = super::super::plan_tick(&input, policy);
    let question = match effects.as_slice() {
        [super::super::FleetEffect::RaiseDecision { question, .. }] => question.clone(),
        other => unreachable!("expected stale decision, got {other:?}"),
    };
    let next_ledger = super::super::record_issued_with_policy(&input, &effects, policy)
        .unwrap_or_else(|_| unreachable!());
    let (decisions, d1) =
        crate::decision::raise(&decisions, session, &super::content('1'), &question, t1)
            .unwrap_or_else(|_| unreachable!());
    let decisions =
        super::answer_choice(&decisions, &d1.identity, "keep waiting", t1 + super::MINUTE);
    (next_ledger, decisions)
}

#[test]
// r[verify kiln.fleet.dispatch] r[verify kiln.fleet.decisions]
fn keep_waiting_extends_renewal_bounded_then_re_raises_decision() {
    let policy = super::super::FleetPolicy {
        stale_keep_waiting_leases: 2,
        ..super::super::FleetPolicy::default()
    };
    let (ledger, session) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &super::working(super::NOW),
    );
    let t1 = super::NOW + 20 * super::MINUTE;
    let lease1 = t1 + 5 * super::MINUTE;
    let (ledger, decisions) = raise_and_keep_waiting(&ledger, &session, t1, lease1, &policy);

    let t2 = t1 + 2 * super::MINUTE;
    let ledger = run_keep_waiting_renewal(&ledger, &decisions, t2, lease1, &policy);
    assert_eq!(
        super::entry_of(&ledger, &session).stale_renewals_remaining,
        1
    );
    let lease2 = t2 + super::HOUR;
    let t3 = lease2 - 5 * super::MINUTE;
    let ledger = run_keep_waiting_renewal(&ledger, &decisions, t3, lease2, &policy);
    assert_eq!(
        super::entry_of(&ledger, &session).stale_renewals_remaining,
        0
    );
    assert!(super::entry_of(&ledger, &session).stale_wait_until_renewal);

    let lease3 = t3 + super::HOUR;
    let attempts3 = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        lease3,
    )];
    assert!(
        super::super::plan_tick(
            &super::tick_at(t3 + 10 * super::MINUTE, &ledger, &attempts3, &decisions),
            &policy
        )
        .is_empty()
    );
    let t5 = lease3 - 5 * super::MINUTE;
    let effects5 = super::super::plan_tick(
        &super::tick_at(t5, &ledger, &attempts3, &decisions),
        &policy,
    );
    assert!(matches!(
        effects5.as_slice(),
        [super::super::FleetEffect::RaiseDecision { session: target, question }]
            if *target == session && crate::decision::is_stale_observation_question(question)
    ));
    let recovered = super::super::observe(
        &ledger,
        &session,
        super::status(super::super::AgentStatus::Working),
        t5 + super::MINUTE,
    )
    .unwrap_or_else(|_| unreachable!());
    let attempts_rec = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        t5 + super::HOUR,
    )];
    assert!(
        super::super::plan_tick(
            &super::tick_at(t5 + super::MINUTE, &recovered, &attempts_rec, &decisions),
            &policy
        )
        .is_empty()
    );
}
