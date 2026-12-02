use alloc::string::ToString;

fn build_lifecycle_fixture() -> (
    super::super::SessionLedger,
    crate::types::ContentId,
    crate::types::ContentId,
    crate::types::ContentId,
    crate::types::ContentId,
    crate::types::ContentId,
) {
    let ledger = super::super::SessionLedger::default();
    let (ledger, renewing) = super::bind_with(
        &ledger,
        '1',
        &super::working(super::NOW - 30 * super::MINUTE),
    );
    let mut blocked_steps = super::working(super::NOW - 30 * super::MINUTE);
    blocked_steps.push((
        super::status(super::super::AgentStatus::Blocked),
        super::NOW - 6 * super::MINUTE,
    ));
    let (ledger, blocked) = super::bind_with(&ledger, '2', &blocked_steps);
    let mut idle_steps = super::working(super::NOW - 30 * super::MINUTE);
    idle_steps.push((
        super::status(super::super::AgentStatus::Idle),
        super::NOW - 11 * super::MINUTE,
    ));
    let (ledger, idle) = super::bind_with(&ledger, '3', &idle_steps);
    let mut gone_steps = super::working(super::NOW - 30 * super::MINUTE);
    gone_steps.push((super::super::Observation::Gone, super::NOW - super::MINUTE));
    let (ledger, gone) = super::bind_with(&ledger, '4', &gone_steps);
    let (ledger, finished) = super::bind_with(
        &ledger,
        '5',
        &super::working(super::NOW - 30 * super::MINUTE),
    );
    (ledger, renewing, blocked, idle, gone, finished)
}

fn assert_lifecycle_effects(
    effects: &[super::super::FleetEffect],
    blocked: &crate::types::ContentId,
    idle: &crate::types::ContentId,
    gone: &crate::types::ContentId,
    finished: &crate::types::ContentId,
) {
    let expected = [
        super::super::FleetEffect::ClaimNext,
        super::super::FleetEffect::Place {
            attempt: super::content('6'),
            fence: 1,
        },
        super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1,
        },
        super::super::FleetEffect::Cancel {
            attempt: super::content('4'),
            fence: 1,
            cause: "agent gone before handoff".to_string(),
        },
        super::super::FleetEffect::Stop {
            session: gone.clone(),
        },
        super::super::FleetEffect::Stop {
            session: finished.clone(),
        },
    ];
    for effect in &expected {
        assert!(effects.contains(effect), "{effect:?} in {effects:?}");
    }
    assert!(effects.iter().any(|effect| matches!(
        effect,
        super::super::FleetEffect::RaiseDecision { session, question }
            if session == blocked && question.contains("blocked") && question.contains("6 minutes")
    )));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        super::super::FleetEffect::Prompt { session, text }
            if session == idle && text.starts_with("Kiln reminder 1 of 2")
    )));
    assert_eq!(effects.len(), expected.len() + 2, "{effects:?}");
}

fn assert_lifecycle_recorded(
    input: &super::super::TickInput<'_>,
    effects: &[super::super::FleetEffect],
    policy: &super::super::FleetPolicy,
    ids: (
        &crate::types::ContentId,
        &crate::types::ContentId,
        &crate::types::ContentId,
    ),
) {
    let (renewing, blocked, idle) = ids;
    let recorded = super::super::record_issued(input, effects).unwrap_or_else(|_| unreachable!());
    assert_eq!(super::entry_of(&recorded, idle).nudges, 1);
    assert!(super::entry_of(&recorded, blocked).decision_raised);
    assert_eq!(recorded.placing.get(&super::content('6')), Some(&1));
    assert_eq!(
        super::super::plan_tick(
            &super::super::TickInput {
                ledger: &recorded,
                ..*input
            },
            policy
        ),
        alloc::vec![super::super::FleetEffect::ClaimNext]
    );
    assert_eq!(
        super::super::plan_tick(
            &super::super::TickInput {
                now_ms: super::NOW + 2 * super::MINUTE,
                ledger: &recorded,
                ..*input
            },
            policy
        ),
        alloc::vec![super::super::FleetEffect::ClaimNext]
    );
    assert!(
        super::entry_of(&recorded, renewing)
            .renew_requested_for
            .is_some()
    );
}

#[test]
// r[verify kiln.fleet.dispatch] r[verify kiln.fleet.dispatch.scenario.lifecycle]
fn lifecycle_effects_are_requested_once() {
    let (ledger, renewing, blocked, idle, gone, finished) = build_lifecycle_fixture();
    let attempts = [
        super::view(
            '1',
            super::super::AttemptViewState::Executing,
            super::NOW + 5 * super::MINUTE,
        ),
        super::view(
            '2',
            super::super::AttemptViewState::Executing,
            super::NOW + super::HOUR,
        ),
        super::view(
            '3',
            super::super::AttemptViewState::Executing,
            super::NOW + super::HOUR,
        ),
        super::view(
            '4',
            super::super::AttemptViewState::Executing,
            super::NOW + super::HOUR,
        ),
        super::view(
            '5',
            super::super::AttemptViewState::Terminal,
            super::NOW + super::HOUR,
        ),
        super::view(
            '6',
            super::super::AttemptViewState::Claimed,
            super::NOW + super::HOUR,
        ),
    ];
    let decisions = crate::decision::DecisionLedger::default();
    let input = super::super::TickInput {
        free_slots: 2,
        ready_work: 3,
        ..super::tick_at(super::NOW, &ledger, &attempts, &decisions)
    };
    let policy = super::super::FleetPolicy {
        stale_observation_after_ms: 0,
        ..super::super::FleetPolicy::default()
    };
    let effects = super::super::plan_tick(&input, &policy);
    assert_lifecycle_effects(&effects, &blocked, &idle, &gone, &finished);
    assert_eq!(super::super::plan_tick(&input, &policy), effects);
    assert_lifecycle_recorded(&input, &effects, &policy, (&renewing, &blocked, &idle));
}

fn exhaust_nudges(
    mut ledger: super::super::SessionLedger,
    session: &crate::types::ContentId,
    attempts: &[super::super::AttemptView],
    decisions: &crate::decision::DecisionLedger,
    policy: &super::super::FleetPolicy,
) -> (super::super::SessionLedger, u64) {
    let mut now = super::NOW;
    for nudge in 1..=policy.max_nudges {
        let input = super::tick_at(now, &ledger, attempts, decisions);
        let effects = super::super::plan_tick(&input, policy);
        assert!(matches!(
            effects.as_slice(),
            [super::super::FleetEffect::Prompt { text, .. }]
                if text.starts_with(&alloc::format!("Kiln reminder {nudge} of"))
        ));
        ledger = super::super::record_issued(&input, &effects).unwrap_or_else(|_| unreachable!());
        ledger = super::super::observe(&ledger, session, super::super::Observation::Prompted, now)
            .unwrap_or_else(|_| unreachable!());
        ledger = super::super::observe(
            &ledger,
            session,
            super::status(super::super::AgentStatus::Done),
            now,
        )
        .unwrap_or_else(|_| unreachable!());
        now += policy.nudge_after_ms;
    }
    (ledger, now)
}

#[test]
// r[verify kiln.fleet.dispatch]
fn nudges_are_capped_before_one_decision() {
    let policy = super::super::FleetPolicy {
        stale_observation_after_ms: 0,
        ..super::super::FleetPolicy::default()
    };
    let decisions = crate::decision::DecisionLedger::default();
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        super::NOW + 10 * super::HOUR,
    )];
    let mut steps = super::working(super::NOW - 2 * super::HOUR);
    steps.push((
        super::status(super::super::AgentStatus::Idle),
        super::NOW - super::HOUR,
    ));
    let (ledger, session) = super::bind_with(&super::super::SessionLedger::default(), '1', &steps);
    let (ledger, now) = exhaust_nudges(ledger, &session, &attempts, &decisions, &policy);

    let input = super::tick_at(now, &ledger, &attempts, &decisions);
    let effects = super::super::plan_tick(&input, &policy);
    assert!(matches!(
        effects.as_slice(),
        [super::super::FleetEffect::RaiseDecision { question, .. }] if question.contains("after 2 nudges")
    ));
    let recorded = super::super::record_issued(&input, &effects).unwrap_or_else(|_| unreachable!());
    assert!(
        super::super::plan_tick(
            &super::tick_at(now + super::HOUR, &recorded, &attempts, &decisions),
            &policy
        )
        .is_empty()
    );
    let (open, _) = crate::decision::raise(&decisions, &session, &super::content('1'), "idle", now)
        .unwrap_or_else(|_| unreachable!());
    assert!(
        super::super::plan_tick(&super::tick_at(now, &ledger, &attempts, &open), &policy)
            .is_empty()
    );
    let unworked = alloc::vec![
        (super::started(), super::NOW - super::HOUR),
        (
            super::super::Observation::Prompted,
            super::NOW - super::HOUR
        ),
        (
            super::status(super::super::AgentStatus::Idle),
            super::NOW - super::HOUR
        ),
    ];
    let (quiet, _) = super::bind_with(&super::super::SessionLedger::default(), '1', &unworked);
    assert!(
        super::super::plan_tick(
            &super::tick_at(super::NOW, &quiet, &attempts, &decisions),
            &policy
        )
        .is_empty()
    );
}
