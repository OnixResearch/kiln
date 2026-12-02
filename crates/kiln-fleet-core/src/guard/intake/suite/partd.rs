fn reserve_sample_mutation()
-> Result<replay_ledger_core::ReplayRecord, super::super::AdmissionRejection> {
    let first_req = super::super::MutationReplayInput {
        tenant: alloc::string::String::from("onix-prod"),
        actor: alloc::string::String::from("britton-desktop"),
        kind: super::super::AdmissionMutationKind::MachinePause,
        payload_canonical: br#"{"machine":"aspen1"}"#.to_vec(),
        nonce: alloc::string::String::from("nonce-recovery-1"),
        authority_generation: 3,
        ledger_namespace: alloc::string::String::from("fleet.mutations"),
        attempt_id: alloc::string::String::from("att-owner"),
        slot_observation: replay_ledger_core::SlotObservation::Empty,
    };
    match super::super::evaluate_mutation_replay(&first_req, 42)? {
        super::super::MutationReplayDecision::FirstSeen {
            reserve_command, ..
        } => Ok(reserve_command.replacement()),
        super::super::MutationReplayDecision::ExactReplay { .. } => {
            Err(super::super::reject_bad_input("first_seen", 42))
        }
    }
}

fn sample_protected_input(
    snapshot: revocation_view_core::RevocationSnapshot,
) -> super::super::ProtectedAdmissionInput {
    super::super::ProtectedAdmissionInput {
        request: super::super::AdmissionRequest {
            kind: super::super::AdmissionMutationKind::MachinePause,
            actor: alloc::string::String::from("britton-desktop"),
            expected_resource_version: Some(14),
            require_operator: true,
            actor_is_operator: true,
            disruption_candidate: Some(alloc::string::String::from("aspen1")),
            target_machine_degraded: false,
        },
        revocation: Some(super::super::OperatorRevocationInput {
            actor: alloc::string::String::from("britton-desktop"),
            source_id: alloc::string::String::from("primary"),
            minimum_generation: 9,
            current_time_secs: 1_700_001_000,
            snapshot: Some(snapshot),
        }),
        replay: super::super::MutationReplayInput {
            tenant: alloc::string::String::from("onix-prod"),
            actor: alloc::string::String::from("britton-desktop"),
            kind: super::super::AdmissionMutationKind::MachinePause,
            payload_canonical: br#"{"machine":"aspen1"}"#.to_vec(),
            nonce: alloc::string::String::from("nonce-protected-1"),
            authority_generation: 9,
            ledger_namespace: alloc::string::String::from("fleet.mutations"),
            attempt_id: alloc::string::String::from("att-1"),
            slot_observation: replay_ledger_core::SlotObservation::Empty,
        },
    }
}

// r[verify kiln.eco.core.authority.replay]
#[test]
fn replay_recovery_plans_cancel_commit_uncertain_and_rejects_foreign_owner()
-> Result<(), super::super::AdmissionRejection> {
    let reserved = reserve_sample_mutation()?;
    assert!(matches!(
        super::super::plan_mutation_replay_recovery(
            reserved,
            "att-intruder",
            &super::super::MutationRecoveryOutcome::NotStarted,
            42
        ),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 403,
            ..
        }) if code == "fleet_replay_foreign_attempt"
    ));

    let cancel_cmd = super::super::plan_mutation_replay_recovery(
        reserved,
        "att-owner",
        &super::super::MutationRecoveryOutcome::NotStarted,
        42,
    )?;
    assert!(matches!(
        cancel_cmd.replacement().state(),
        replay_ledger_core::ReplayState::Cancelled { .. }
    ));

    let uncertain_cmd = super::super::plan_mutation_replay_recovery(
        reserved,
        "att-owner",
        &super::super::MutationRecoveryOutcome::Unknown,
        42,
    )?;
    assert!(matches!(
        uncertain_cmd.replacement().state(),
        replay_ledger_core::ReplayState::Uncertain { .. }
    ));

    let committed = super::super::plan_mutation_replay_recovery(
        reserved,
        "att-owner",
        &super::super::MutationRecoveryOutcome::Completed {
            outcome_bytes: br#"{"rv":43}"#.to_vec(),
        },
        42,
    )?
    .replacement();
    assert!(matches!(
        committed.state(),
        replay_ledger_core::ReplayState::Committed { .. }
    ));
    assert!(matches!(
        super::super::plan_mutation_replay_recovery(
            committed,
            "att-owner",
            &super::super::MutationRecoveryOutcome::NotStarted,
            43
        ),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            ..
        }) if code == "fleet_replay_not_reserved"
    ));
    Ok(())
}

// r[verify kiln.eco.core.admission_lifecycle.admit]
#[test]
fn protected_admission_enforces_cas_revocation_and_replay_synchronously()
-> Result<(), super::super::AdmissionRejection> {
    let context = super::super::AdmissionContext {
        head_rv: 14,
        budgets: alloc::vec![crate::scheduling::FleetDisruptionBudget {
            name: alloc::string::String::from("aspen-pool"),
            hosts: alloc::vec![
                alloc::string::String::from("aspen1"),
                alloc::string::String::from("aspen3"),
            ],
            max_unavailable: 1,
        }],
        unavailable_hosts: alloc::collections::BTreeSet::new(),
    };
    let snapshot = super::test_snapshot(9, &["revoked-operator"])?;
    let valid_input = sample_protected_input(snapshot.clone());

    let admitted = super::super::admit_protected_mutation(&valid_input, &context)?;
    assert_eq!(admitted.verdict.admitted_at_rv, 14);
    assert_eq!(admitted.verdict.next_rv, 15);
    assert!(matches!(
        admitted.replay,
        super::super::MutationReplayDecision::FirstSeen { .. }
    ));

    let mut stale_rv = valid_input.clone();
    stale_rv.request.expected_resource_version = Some(12);
    assert!(matches!(
        super::super::admit_protected_mutation(&stale_rv, &context),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            current_resource_version: 14,
            ..
        }) if code == "fleet_resource_version_conflict"
    ));

    let mut revoked_op = valid_input;
    revoked_op.request.actor = alloc::string::String::from("revoked-operator");
    revoked_op.revocation = Some(super::super::OperatorRevocationInput {
        actor: alloc::string::String::from("revoked-operator"),
        source_id: alloc::string::String::from("primary"),
        minimum_generation: 9,
        current_time_secs: 1_700_001_000,
        snapshot: Some(snapshot),
    });
    assert!(matches!(
        super::super::admit_protected_mutation(&revoked_op, &context),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 403,
            ..
        }) if code == "fleet_operator_revoked"
    ));
    Ok(())
}
