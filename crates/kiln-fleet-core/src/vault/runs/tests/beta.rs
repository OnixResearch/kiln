use alloc::string::ToString;

#[test]
// r[verify kiln.fleet.dispatch] r[verify kiln.fleet.decisions]
fn answered_decisions_are_prompted_once() {
    let policy = super::super::FleetPolicy {
        stale_observation_after_ms: 0,
        ..super::super::FleetPolicy::default()
    };
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        super::NOW + 10 * super::HOUR,
    )];
    let mut steps = super::working(super::NOW - super::HOUR);
    steps.push((
        super::status(super::super::AgentStatus::Blocked),
        super::NOW - super::HOUR,
    ));
    let (ledger, session) = super::bind_with(&super::super::SessionLedger::default(), '1', &steps);
    let (decisions, decision) = crate::decision::raise(
        &crate::decision::DecisionLedger::default(),
        &session,
        &super::content('1'),
        "Which store?",
        super::NOW - 30 * super::MINUTE,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(
        super::super::plan_tick(
            &super::tick_at(super::NOW, &ledger, &attempts, &decisions),
            &policy
        )
        .is_empty()
    );

    let answered = super::answer_choice(&decisions, &decision.identity, "SQLite", super::NOW);
    let input = super::tick_at(super::NOW, &ledger, &attempts, &answered);
    let effects = super::super::plan_tick(&input, &policy);
    assert!(matches!(
        effects.as_slice(),
        [super::super::FleetEffect::Prompt { session: target, text }]
            if *target == session && text.contains("SQLite") && text.contains("Which store?")
    ));
    let recorded = super::super::record_issued(&input, &effects).unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::entry_of(&recorded, &session).delivered_decision,
        Some(decision.identity)
    );
    assert_eq!(super::entry_of(&recorded, &session).nudges, 0);
    super::assert_answer_prompt_settled(&recorded, &session, &attempts, &answered, &policy);
}

fn assert_captured_renewal_and_stop(
    recorded: &super::super::SessionLedger,
    session: &crate::types::ContentId,
    input: &super::super::TickInput<'_>,
    policy: &super::super::FleetPolicy,
) {
    let captured = super::super::observe(
        recorded,
        session,
        super::super::Observation::Captured,
        super::NOW,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(!super::entry_of(&captured, session).capture_pending);
    let captured_input = super::super::TickInput {
        ledger: &captured,
        ..*input
    };
    assert!(super::super::plan_tick(&captured_input, policy).is_empty());
    let expiring = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        super::NOW + super::MINUTE,
    )];
    let expiring_input = super::super::TickInput {
        attempts: &expiring,
        ..captured_input
    };
    let renewal = super::super::plan_tick(&expiring_input, policy);
    assert_eq!(
        renewal,
        alloc::vec![super::super::FleetEffect::Renew {
            attempt: super::content('1'),
            fence: 1
        }]
    );
    let renewed =
        super::super::record_issued(&expiring_input, &renewal).unwrap_or_else(|_| unreachable!());
    assert!(
        super::super::plan_tick(
            &super::super::TickInput {
                ledger: &renewed,
                ..expiring_input
            },
            policy
        )
        .is_empty()
    );
    let ended = [super::view(
        '1',
        super::super::AttemptViewState::Terminal,
        super::NOW + 10 * super::HOUR,
    )];
    assert_eq!(
        super::super::plan_tick(
            &super::super::TickInput {
                attempts: &ended,
                ..captured_input
            },
            policy
        ),
        alloc::vec![super::super::FleetEffect::Stop {
            session: session.clone()
        }]
    );
}

fn assert_capture_failure_cancels(
    recorded: &super::super::SessionLedger,
    session: &crate::types::ContentId,
    input: &super::super::TickInput<'_>,
    policy: &super::super::FleetPolicy,
) {
    let failed = super::super::observe(
        recorded,
        session,
        super::super::Observation::CaptureFailed {
            reason: "tree export refused".to_string(),
        },
        super::NOW,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::super::plan_tick(
            &super::super::TickInput {
                ledger: &failed,
                ..*input
            },
            policy
        ),
        alloc::vec![
            super::super::FleetEffect::Cancel {
                attempt: super::content('1'),
                fence: 1,
                cause: "capture failed: tree export refused".to_string(),
            },
            super::super::FleetEffect::Stop {
                session: session.clone()
            }
        ]
    );
}

#[test]
// r[verify kiln.fleet.dispatch]
fn handoffs_are_captured_once_and_survive_a_gone_agent() {
    let policy = super::super::FleetPolicy::default();
    let decisions = crate::decision::DecisionLedger::default();
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Executing,
        super::NOW + 10 * super::HOUR,
    )];
    let commit = "a".repeat(super::super::GIT_SHA1_HEX_BYTES);
    let mut steps = super::working(super::NOW - super::HOUR);
    steps.push((
        super::super::Observation::Handoff {
            commit: commit.clone(),
        },
        super::NOW - super::MINUTE,
    ));
    steps.push((super::super::Observation::Gone, super::NOW - super::MINUTE));
    let (ledger, session) = super::bind_with(&super::super::SessionLedger::default(), '1', &steps);
    assert_eq!(
        super::entry_of(&ledger, &session).state,
        super::super::SessionState::HandoffReceived {
            commit: commit.clone()
        }
    );
    let input = super::tick_at(super::NOW, &ledger, &attempts, &decisions);
    let effects = super::super::plan_tick(&input, &policy);
    assert_eq!(
        effects,
        alloc::vec![super::super::FleetEffect::Capture {
            session: session.clone(),
            commit: commit.clone()
        }]
    );
    let recorded = super::super::record_issued(&input, &effects).unwrap_or_else(|_| unreachable!());
    assert!(
        super::super::plan_tick(
            &super::super::TickInput {
                ledger: &recorded,
                ..input
            },
            &policy
        )
        .is_empty()
    );
    assert_eq!(
        super::super::observe(
            &recorded,
            &session,
            super::super::Observation::Handoff { commit },
            super::NOW
        ),
        Ok(recorded.clone())
    );
    assert_eq!(
        super::refused(
            &recorded,
            &session,
            super::super::Observation::Handoff {
                commit: "b".repeat(super::super::GIT_SHA1_HEX_BYTES)
            }
        ),
        "fleet_session_transition"
    );
    assert_captured_renewal_and_stop(&recorded, &session, &input, &policy);
    assert_capture_failure_cancels(&recorded, &session, &input, &policy);
}

#[test]
// r[verify kiln.fleet.dispatch]
fn start_failures_cancel_and_stop() {
    let policy = super::super::FleetPolicy::default();
    let decisions = crate::decision::DecisionLedger::default();
    let attempts = [super::view(
        '1',
        super::super::AttemptViewState::Claimed,
        super::NOW + super::HOUR,
    )];
    let (ledger, session) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &[(
            super::super::Observation::StartFailed {
                reason: "unsupported kind".to_string(),
            },
            super::NOW,
        )],
    );
    let input = super::tick_at(super::NOW, &ledger, &attempts, &decisions);
    let effects = super::super::plan_tick(&input, &policy);
    assert_eq!(
        effects,
        alloc::vec![
            super::super::FleetEffect::Cancel {
                attempt: super::content('1'),
                fence: 1,
                cause: "start failed: unsupported kind".to_string(),
            },
            super::super::FleetEffect::Stop {
                session: session.clone()
            }
        ]
    );
    let recorded = super::super::record_issued(&input, &effects).unwrap_or_else(|_| unreachable!());
    assert!(super::entry_of(&recorded, &session).cancel_requested);
    assert!(
        super::super::plan_tick(
            &super::super::TickInput {
                ledger: &recorded,
                ..input
            },
            &policy
        )
        .is_empty()
    );
}
