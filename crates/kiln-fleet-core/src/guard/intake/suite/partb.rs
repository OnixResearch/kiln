// r[verify kiln.eco.core.authority.replay]
#[test]
fn replay_evaluation_accepts_first_seen_and_detects_exact_replay()
-> Result<(), super::super::AdmissionRejection> {
    let first_req = super::replay_input(
        super::super::AdmissionMutationKind::MachinePause,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-1",
        replay_ledger_core::SlotObservation::Empty,
    );
    let first_decision = super::super::evaluate_mutation_replay(&first_req, 42)?;
    let (scope, attempt, reserved_record) = match first_decision {
        super::super::MutationReplayDecision::FirstSeen {
            scope,
            attempt,
            reserve_command,
        } => {
            assert_eq!(reserve_command.expected_version(), None);
            assert_eq!(
                reserve_command.replacement().state(),
                replay_ledger_core::ReplayState::Reserved { attempt }
            );
            (scope, attempt, reserve_command.replacement())
        }
        super::super::MutationReplayDecision::ExactReplay { .. } => {
            return Err(super::super::reject_bad_input("first_seen", 42));
        }
    };

    let in_flight_req = super::replay_input(
        super::super::AdmissionMutationKind::MachinePause,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-2",
        replay_ledger_core::SlotObservation::Present(reserved_record),
    );
    assert!(matches!(
        super::super::evaluate_mutation_replay(&in_flight_req, 42),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            ..
        }) if code == "fleet_mutation_in_flight"
    ));

    let outcome = super::super::derive_mutation_outcome_digest(br#"{"rv":43}"#, 42)?;
    let commit_cmd = replay_ledger_core::plan_commit(reserved_record, attempt, outcome)
        .map_err(|_| super::super::reject_bad_input("commit", 42))?;
    let committed_record = commit_cmd.replacement();

    let exact_replay_req = super::replay_input(
        super::super::AdmissionMutationKind::MachinePause,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-3",
        replay_ledger_core::SlotObservation::Present(committed_record),
    );
    let replay_decision = super::super::evaluate_mutation_replay(&exact_replay_req, 43)?;
    assert_eq!(
        replay_decision,
        super::super::MutationReplayDecision::ExactReplay { scope, outcome }
    );
    Ok(())
}

// r[verify kiln.eco.core.authority.replay]
#[test]
fn replay_evaluation_rejects_nonce_conflict_unavailable_and_zero_gen()
-> Result<(), super::super::AdmissionRejection> {
    let first_req = super::replay_input(
        super::super::AdmissionMutationKind::MachinePause,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-1",
        replay_ledger_core::SlotObservation::Empty,
    );
    let (attempt, reserved_record) = match super::super::evaluate_mutation_replay(&first_req, 42)? {
        super::super::MutationReplayDecision::FirstSeen {
            attempt,
            reserve_command,
            ..
        } => (attempt, reserve_command.replacement()),
        super::super::MutationReplayDecision::ExactReplay { .. } => {
            return Err(super::super::reject_bad_input("first_seen", 42));
        }
    };
    let outcome = super::super::derive_mutation_outcome_digest(br#"{"rv":43}"#, 42)?;
    let committed_record = replay_ledger_core::plan_commit(reserved_record, attempt, outcome)
        .map_err(|_| super::super::reject_bad_input("commit", 42))?
        .replacement();

    let conflict_req = super::replay_input(
        super::super::AdmissionMutationKind::MachinePause,
        br#"{"machine":"aspen3","reason":"different-target"}"#,
        "att-4",
        replay_ledger_core::SlotObservation::Present(committed_record),
    );
    assert!(matches!(
        super::super::evaluate_mutation_replay(&conflict_req, 43),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            ..
        }) if code == "fleet_mutation_nonce_conflict"
    ));

    let unavailable_req = super::replay_input(
        super::super::AdmissionMutationKind::MachinePause,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-5",
        replay_ledger_core::SlotObservation::Unavailable,
    );
    assert!(matches!(
        super::super::evaluate_mutation_replay(&unavailable_req, 43),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 503,
            ..
        }) if code == "fleet_replay_state_unavailable"
    ));

    let mut bad_gen = first_req;
    bad_gen.authority_generation = 0;
    assert!(matches!(
        super::super::evaluate_mutation_replay(&bad_gen, 43),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 400,
            ..
        }) if code == "fleet_replay_identity_invalid"
    ));
    Ok(())
}
