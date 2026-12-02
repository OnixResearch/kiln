use alloc::string::ToString;

fn assert_placing_and_started_refusals(
    placing_ledger: &super::super::SessionLedger,
    placing_id: &crate::types::ContentId,
) {
    assert_eq!(
        super::refused(
            placing_ledger,
            placing_id,
            super::super::Observation::Prompted
        ),
        "fleet_session_transition"
    );
    assert_eq!(
        super::refused(
            placing_ledger,
            placing_id,
            super::super::Observation::Handoff {
                commit: "a".repeat(super::super::GIT_SHA1_HEX_BYTES)
            }
        ),
        "fleet_session_transition"
    );
    assert_eq!(
        super::refused(
            placing_ledger,
            &super::content('9'),
            super::super::Observation::Gone
        ),
        "fleet_session_unknown"
    );
    let (started_ledger, started_id) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &[(super::started(), super::NOW)],
    );
    assert_eq!(
        super::refused(&started_ledger, &started_id, super::started()),
        "fleet_session_transition"
    );
    assert_eq!(
        super::refused(
            &started_ledger,
            &started_id,
            super::super::Observation::Captured
        ),
        "fleet_session_transition"
    );
    let mut tampered = super::workspace();
    tampered.branch = "other".to_string();
    assert_eq!(
        super::refused(
            placing_ledger,
            placing_id,
            super::super::Observation::Started {
                agent_name: "kiln-omp-1".to_string(),
                workspace: tampered
            }
        ),
        "fleet_session_workspace"
    );
    assert_eq!(
        super::refused(
            placing_ledger,
            placing_id,
            super::super::Observation::Started {
                agent_name: "two words".to_string(),
                workspace: super::workspace()
            }
        ),
        "fleet_session"
    );
}

fn assert_working_refusals(
    working_ledger: &super::super::SessionLedger,
    working_id: &crate::types::ContentId,
) {
    let upper = "A".repeat(super::super::GIT_SHA1_HEX_BYTES);
    let long = "a".repeat(super::super::GIT_SHA1_HEX_BYTES + 1);
    for commit in ["xyz", upper.as_str(), long.as_str()] {
        assert_eq!(
            super::refused(
                working_ledger,
                working_id,
                super::super::Observation::Handoff {
                    commit: commit.to_string()
                }
            ),
            "fleet_session_handoff"
        );
    }
    assert_eq!(
        super::refused(
            working_ledger,
            working_id,
            super::super::Observation::StartFailed {
                reason: "late".to_string()
            }
        ),
        "fleet_session_transition"
    );
    assert_eq!(
        super::refused(
            working_ledger,
            working_id,
            super::super::Observation::CaptureFailed {
                reason: "x".to_string()
            }
        ),
        "fleet_session_transition"
    );
    assert_eq!(
        super::refused(
            working_ledger,
            working_id,
            super::super::Observation::Cancelled {
                cause: alloc::string::String::new()
            }
        ),
        "fleet_session_cause"
    );
}

fn assert_ended_and_captured_refusals(
    working_ledger: &super::super::SessionLedger,
    working_id: &crate::types::ContentId,
) {
    let handoff = super::super::Observation::Handoff {
        commit: "c".repeat(super::super::GIT_SHA256_HEX_BYTES),
    };
    let ended = [
        super::super::Observation::Gone,
        super::super::Observation::Cancelled {
            cause: "operator".to_string(),
        },
    ];
    for end in ended {
        let ended_ledger = super::super::observe(working_ledger, working_id, end, super::NOW)
            .unwrap_or_else(|_| unreachable!());
        assert!(super::entry_of(&ended_ledger, working_id).state.is_ended());
        assert_eq!(
            super::refused(&ended_ledger, working_id, handoff.clone()),
            "fleet_session_transition"
        );
        assert_eq!(
            super::refused(
                &ended_ledger,
                working_id,
                super::super::Observation::Prompted
            ),
            "fleet_session_transition"
        );
        let seen = super::super::observe(
            &ended_ledger,
            working_id,
            super::status(super::super::AgentStatus::Working),
            super::NOW + 1,
        )
        .unwrap_or_else(|_| unreachable!());
        assert_eq!(
            super::entry_of(&seen, working_id).state,
            super::entry_of(&ended_ledger, working_id).state
        );
    }
    let mut steps = super::working(super::NOW);
    steps.extend([
        (handoff.clone(), super::NOW),
        (super::super::Observation::Captured, super::NOW),
    ]);
    let (captured_ledger, captured_id) =
        super::bind_with(&super::super::SessionLedger::default(), '1', &steps);
    assert_eq!(
        super::refused(&captured_ledger, &captured_id, handoff),
        "fleet_session_transition"
    );
    assert_eq!(
        super::refused(
            &captured_ledger,
            &captured_id,
            super::super::Observation::Cancelled {
                cause: "late".to_string()
            }
        ),
        "fleet_session_transition"
    );
    assert_eq!(
        super::super::observe(
            &captured_ledger,
            &captured_id,
            super::super::Observation::Captured,
            super::NOW
        ),
        Ok(captured_ledger.clone())
    );
}

#[test]
// r[verify kiln.fleet.dispatch]
fn senseless_transitions_are_refused() {
    let (placing_ledger, placing_id) =
        super::bind_with(&super::super::SessionLedger::default(), '1', &[]);
    assert_placing_and_started_refusals(&placing_ledger, &placing_id);
    let (working_ledger, working_id) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &super::working(super::NOW),
    );
    assert_working_refusals(&working_ledger, &working_id);
    assert_ended_and_captured_refusals(&working_ledger, &working_id);
}

#[test]
// r[verify kiln.fleet.dispatch]
fn status_reports_never_invent_liveness() {
    let (ledger, session) = super::bind_with(
        &super::super::SessionLedger::default(),
        '1',
        &super::working(super::NOW),
    );
    let unknown = super::super::observe(
        &ledger,
        &session,
        super::status(super::super::AgentStatus::Unknown),
        super::NOW + 5,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::entry_of(&unknown, &session).state,
        super::super::SessionState::Working
    );
    assert_eq!(
        super::entry_of(&unknown, &session).observed_ms,
        super::NOW + 5
    );
    let blocked = super::super::observe(
        &ledger,
        &session,
        super::status(super::super::AgentStatus::Blocked),
        super::NOW + 10,
    )
    .unwrap_or_else(|_| unreachable!());
    let still = super::super::observe(
        &blocked,
        &session,
        super::status(super::super::AgentStatus::Blocked),
        super::NOW + 20,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::entry_of(&still, &session).state,
        super::super::SessionState::Blocked {
            since_ms: super::NOW + 10
        }
    );
    let (starting, starting_id) = super::bind_with(
        &super::super::SessionLedger::default(),
        '2',
        &[(super::started(), super::NOW)],
    );
    let seen = super::super::observe(
        &starting,
        &starting_id,
        super::status(super::super::AgentStatus::Working),
        super::NOW,
    )
    .unwrap_or_else(|_| unreachable!());
    assert_eq!(
        super::entry_of(&seen, &starting_id).state,
        super::super::SessionState::Starting
    );
    assert!(!super::entry_of(&seen, &starting_id).worked);
}
