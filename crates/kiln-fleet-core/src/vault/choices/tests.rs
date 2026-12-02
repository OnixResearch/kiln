use alloc::string::ToString;

fn content(character: char) -> crate::types::ContentId {
    crate::types::ContentId::from_blake3_hex(character.to_string().repeat(64))
        .unwrap_or_else(|_| unreachable!())
}

fn sessions() -> (crate::session::SessionLedger, crate::types::ContentId) {
    let session = crate::session::FleetSession::placing(
        crate::session::Placement {
            attempt: content('a'),
            fence: 3,
            work: content('f'),
            work_revision: 1,
            machine: "aspen3".to_string(),
            kind: "omp".to_string(),
        },
        10,
    )
    .unwrap_or_else(|_| unreachable!());
    let identity = session.identity.clone();
    let ledger = crate::session::bind(&crate::session::SessionLedger::default(), session)
        .unwrap_or_else(|_| unreachable!());
    (ledger, identity)
}

#[test]
// r[verify kiln.fleet.decisions] r[verify kiln.fleet.decisions.scenario.answer]
fn only_the_first_operator_answer_is_recorded_and_prompted() {
    let (_, session) = sessions();
    let (ledger, decision) = super::raise(
        &super::DecisionLedger::default(),
        &session,
        &content('a'),
        "Which schema version should the store use?",
        100,
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(decision.is_open());
    assert_eq!(ledger.open_for_session(&session), Some(&decision));

    let refused = super::answer(
        &ledger,
        &super::DecisionAnswerInput {
            identity: &decision.identity,
            text: "v2",
            by: "aspen1",
            is_operator: false,
            now_ms: 110,
        },
    );
    assert_eq!(
        refused.err().map(|d| d.code),
        Some("fleet_decision_operator".to_string())
    );

    let (answered, prompt) = super::answer(
        &ledger,
        &super::DecisionAnswerInput {
            identity: &decision.identity,
            text: "Use v2.",
            by: "britton-desktop",
            is_operator: true,
            now_ms: 120,
        },
    )
    .unwrap_or_else(|_| unreachable!());
    assert!(prompt.contains("Which schema version should the store use?"));
    assert!(prompt.contains("Use v2."));
    assert!(prompt.contains("britton-desktop"));
    let recorded = answered
        .decisions
        .get(&decision.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(
        recorded.answer,
        Some(super::Answer {
            text: "Use v2.".to_string(),
            by: "britton-desktop".to_string(),
            at_ms: 120,
        })
    );
    assert_eq!(super::answer_prompt(recorded), Some(prompt));
    assert_eq!(answered.latest_answered(&session), Some(recorded));
    assert!(answered.open_for_session(&session).is_none());
}

fn answer_error_code(
    ledger: &super::DecisionLedger,
    identity: &crate::types::ContentId,
    text: &str,
    by: &str,
) -> Option<alloc::string::String> {
    super::answer(
        ledger,
        &super::DecisionAnswerInput {
            identity,
            text,
            by,
            is_operator: true,
            now_ms: 130,
        },
    )
    .err()
    .map(|d| d.code)
}

#[test]
fn duplicate_unknown_and_malformed_answers_are_refused() {
    let (_, session) = sessions();
    let (ledger, decision) = super::raise(
        &super::DecisionLedger::default(),
        &session,
        &content('a'),
        "Which schema?",
        100,
    )
    .unwrap_or_else(|_| unreachable!());
    let (answered, _) = super::answer(
        &ledger,
        &super::DecisionAnswerInput {
            identity: &decision.identity,
            text: "Use v2.",
            by: "britton-desktop",
            is_operator: true,
            now_ms: 120,
        },
    )
    .unwrap_or_else(|_| unreachable!());

    assert_eq!(
        answer_error_code(&answered, &decision.identity, "Use v3.", "britton-desktop"),
        Some("fleet_decision_answered".to_string())
    );
    let missing = content('e');
    assert_eq!(
        answer_error_code(&answered, &missing, "x", "britton-desktop"),
        Some("fleet_decision_unknown".to_string())
    );
    for (text, by) in [
        ("", "britton-desktop"),
        ("x", "britton desktop"),
        ("x\0", "op"),
    ] {
        assert_eq!(
            answer_error_code(&ledger, &decision.identity, text, by),
            Some("fleet_decision_answer".to_string())
        );
    }
}

#[test]
// r[verify kiln.fleet.decisions]
fn one_open_decision_per_session() {
    let (_, session) = sessions();
    let (ledger, first) = super::raise(
        &super::DecisionLedger::default(),
        &session,
        &content('a'),
        "q1",
        1,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::raise(&ledger, &session, &content('a'), "q2", 2)
            .err()
            .map(|d| d.code),
        Some("fleet_decision_open".to_string())
    );
    assert_eq!(
        super::raise(&ledger, &content('b'), &content('a'), "", 2)
            .err()
            .map(|d| d.code),
        Some("fleet_decision_question".to_string())
    );
    assert!(
        super::raise(
            &ledger,
            &content('b'),
            &content('a'),
            &"q".repeat(super::MAX_QUESTION_BYTES + 1),
            2
        )
        .is_err()
    );
    let (ledger, _) = super::answer(
        &ledger,
        &super::DecisionAnswerInput {
            identity: &first.identity,
            text: "ok",
            by: "op",
            is_operator: true,
            now_ms: 3,
        },
    )
    .unwrap_or_else(|_| unreachable!());
    let (ledger, second) =
        super::raise(&ledger, &session, &content('a'), "q2", 4).unwrap_or_else(|_| unreachable!());
    assert_eq!(ledger.open_for_session(&session), Some(&second));
    assert_eq!(
        ledger.latest_answered(&session).map(|d| &d.identity),
        Some(&first.identity)
    );
}

#[test]
// r[verify kiln.fleet.decisions]
fn decisions_for_ended_sessions_close_without_delivery() {
    let (sessions, session) = sessions();
    let (ledger, open) = super::raise(
        &super::DecisionLedger::default(),
        &session,
        &content('a'),
        "q",
        1,
    )
    .unwrap_or_else(|_| unreachable!());
    let (orphan_ledger, orphan) = super::raise(&ledger, &content('c'), &content('d'), "q", 1)
        .unwrap_or_else(|_| unreachable!());
    let (kept, closed) = super::close_for_ended_sessions(&orphan_ledger, &sessions, 5);
    assert_eq!(closed, alloc::vec![orphan.identity.clone()]);
    assert!(kept.open_for_session(&session).is_some());

    let ended = crate::session::observe(
        &sessions,
        &session,
        crate::session::Observation::StartFailed {
            reason: "herdr unavailable".to_string(),
        },
        6,
    )
    .unwrap_or_else(|_| unreachable!());
    let (closed_ledger, closed) = super::close_for_ended_sessions(&kept, &ended, 7);
    assert_eq!(closed, alloc::vec![open.identity.clone()]);
    let record = closed_ledger
        .decisions
        .get(&open.identity)
        .unwrap_or_else(|| unreachable!());
    assert_eq!(record.closed_ms, Some(7));
    assert!(record.answer.is_none());
    assert_eq!(super::answer_prompt(record), None);
    assert_eq!(
        super::answer(
            &closed_ledger,
            &super::DecisionAnswerInput {
                identity: &open.identity,
                text: "late",
                by: "op",
                is_operator: true,
                now_ms: 8,
            }
        )
        .err()
        .map(|d| d.code),
        Some("fleet_decision_closed".to_string())
    );
    let (again, none) = super::close_for_ended_sessions(&closed_ledger, &ended, 9);
    assert!(none.is_empty());
    assert_eq!(again, closed_ledger);
}
