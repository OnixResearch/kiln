use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;

use super::*;

fn context_with_budget() -> AdmissionContext {
    AdmissionContext {
        head_rv: 42,
        budgets: vec![FleetDisruptionBudget {
            name: String::from("aspen-pool"),
            hosts: vec![String::from("aspen1"), String::from("aspen3")],
            max_unavailable: 1,
        }],
        unavailable_hosts: BTreeSet::from([String::from("aspen1")]),
    }
}

#[test]
fn admits_valid_operator_mutation_with_matching_cas() {
    let ctx = context_with_budget();
    let req = AdmissionRequest {
        kind: AdmissionMutationKind::MachineCordon,
        actor: String::from("britton-desktop"),
        expected_resource_version: Some(42),
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: Some(String::from("britton-air")),
        target_machine_degraded: false,
    };
    assert_eq!(
        admit_mutation(&req, &ctx),
        Ok(AdmissionVerdict {
            admitted_at_rv: 42,
            next_rv: 43,
        })
    );
}

#[test]
fn rejects_stale_cas_with_409_and_current_rv() {
    let ctx = context_with_budget();
    let req = AdmissionRequest {
        kind: AdmissionMutationKind::MachineSpecUpdate,
        actor: String::from("britton-desktop"),
        expected_resource_version: Some(41),
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    let err = admit_mutation(&req, &ctx)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_resource_version_conflict");
    assert_eq!(err.http_status, 409);
    assert_eq!(err.current_resource_version, 42);
}

#[test]
fn rejects_disruption_budget_breach_and_non_operator_and_degraded_uncordon() {
    let ctx = context_with_budget();

    // FDB breach: aspen1 already unavailable, max_unavailable=1, disrupting aspen3 denied.
    let fdb_req = AdmissionRequest {
        kind: AdmissionMutationKind::MachineCordon,
        actor: String::from("britton-desktop"),
        expected_resource_version: None,
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: Some(String::from("aspen3")),
        target_machine_degraded: false,
    };
    let err = admit_mutation(&fdb_req, &ctx)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_disruption_budget_exceeded");
    assert_eq!(err.http_status, 409);

    // Non-operator denied 403.
    let auth_req = AdmissionRequest {
        kind: AdmissionMutationKind::MachineCordon,
        actor: String::from("aspen3"),
        expected_resource_version: None,
        require_operator: true,
        actor_is_operator: false,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    let err = admit_mutation(&auth_req, &ctx)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_operator_required");
    assert_eq!(err.http_status, 403);

    // Uncordon on degraded machine denied 409.
    let degraded_req = AdmissionRequest {
        kind: AdmissionMutationKind::MachineUncordon,
        actor: String::from("britton-desktop"),
        expected_resource_version: None,
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: None,
        target_machine_degraded: true,
    };
    let err = admit_mutation(&degraded_req, &ctx)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_machine_degraded");
    assert_eq!(err.http_status, 409);

    // Empty actor denied 400.
    let bad_actor = AdmissionRequest {
        kind: AdmissionMutationKind::ClaimAcquire,
        actor: String::new(),
        expected_resource_version: None,
        require_operator: false,
        actor_is_operator: false,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    let err = admit_mutation(&bad_actor, &ctx)
        .err()
        .unwrap_or_else(|| unreachable!());
    assert_eq!(err.code, "fleet_admission_actor");
    assert_eq!(err.http_status, 400);
}

fn replay_input(
    kind: AdmissionMutationKind,
    payload: &[u8],
    attempt_id: &str,
    slot_observation: replay_ledger_core::SlotObservation,
) -> MutationReplayInput {
    MutationReplayInput {
        tenant: String::from("onix-prod"),
        actor: String::from("britton-desktop"),
        kind,
        payload_canonical: payload.to_vec(),
        nonce: String::from("nonce-2026-001"),
        authority_generation: 3,
        ledger_namespace: String::from("fleet.mutations"),
        attempt_id: String::from(attempt_id),
        slot_observation,
    }
}

// r[verify kiln.eco.core.authority.replay]
#[test]
fn replay_evaluation_accepts_first_seen_detects_exact_replay_and_rejects_conflicts() {
    // 1. First-seen request is admitted and emits a reserve-before-effect CAS creation command.
    let first_req = replay_input(
        AdmissionMutationKind::MachineCordon,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-1",
        replay_ledger_core::SlotObservation::Empty,
    );
    let first_decision =
        evaluate_mutation_replay(&first_req, 42).unwrap_or_else(|err| unreachable!("{err:?}"));
    let (scope, attempt, reserved_record) = match first_decision {
        MutationReplayDecision::FirstSeen {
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
        other => unreachable!("expected FirstSeen, got {other:?}"),
    };

    // 2. While reserved (in-flight), another request on the same scope is refused 409.
    let in_flight_req = replay_input(
        AdmissionMutationKind::MachineCordon,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-2",
        replay_ledger_core::SlotObservation::Present(reserved_record),
    );
    let in_flight_err = evaluate_mutation_replay(&in_flight_req, 42)
        .err()
        .unwrap_or_else(|| unreachable!("expected in-flight conflict"));
    assert_eq!(in_flight_err.code, "fleet_mutation_in_flight");
    assert_eq!(in_flight_err.http_status, 409);

    // 3. After commit, an exact replay is detected and returns the recorded OutcomeDigest.
    let outcome = derive_mutation_outcome_digest(br#"{"rv":43}"#, 42)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    let commit_cmd = replay_ledger_core::plan_commit(reserved_record, attempt, outcome)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    let committed_record = commit_cmd.replacement();

    let exact_replay_req = replay_input(
        AdmissionMutationKind::MachineCordon,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-3",
        replay_ledger_core::SlotObservation::Present(committed_record),
    );
    let replay_decision = evaluate_mutation_replay(&exact_replay_req, 43)
        .unwrap_or_else(|err| unreachable!("{err:?}"));
    assert_eq!(
        replay_decision,
        MutationReplayDecision::ExactReplay { scope, outcome }
    );

    // 4. Conflicting payload reusing the same nonce is rejected 409 before effects.
    let conflict_req = replay_input(
        AdmissionMutationKind::MachineCordon,
        br#"{"machine":"aspen3","reason":"different-target"}"#,
        "att-4",
        replay_ledger_core::SlotObservation::Present(committed_record),
    );
    let conflict_err = evaluate_mutation_replay(&conflict_req, 43)
        .err()
        .unwrap_or_else(|| unreachable!("expected nonce conflict"));
    assert_eq!(conflict_err.code, "fleet_mutation_nonce_conflict");
    assert_eq!(conflict_err.http_status, 409);

    // 5. Unavailable ledger observation and generation=0 both fail closed.
    let unavailable_req = replay_input(
        AdmissionMutationKind::MachineCordon,
        br#"{"machine":"aspen1","reason":"maintenance"}"#,
        "att-5",
        replay_ledger_core::SlotObservation::Unavailable,
    );
    let unavail_err = evaluate_mutation_replay(&unavailable_req, 43)
        .err()
        .unwrap_or_else(|| unreachable!("expected unavailable error"));
    assert_eq!(unavail_err.code, "fleet_replay_state_unavailable");
    assert_eq!(unavail_err.http_status, 503);

    let mut bad_gen = first_req;
    bad_gen.authority_generation = 0;
    let gen_err = evaluate_mutation_replay(&bad_gen, 43)
        .err()
        .unwrap_or_else(|| unreachable!("expected generation=0 rejection"));
    assert_eq!(gen_err.code, "fleet_replay_identity_invalid");
    assert_eq!(gen_err.http_status, 400);
}

// r[verify kiln.eco.core.authority.revocation]
#[test]
fn revocation_evaluation_allows_active_operator_and_refuses_revoked_or_untrusted_views() {
    let snapshot = admit_revocation_snapshot(
        "primary",
        9,
        1_700_000_100,
        1_700_000_000,
        1_700_003_600,
        revocation_view_core::CompletenessObservation::Complete,
        revocation_view_core::AuthenticityObservation::Verified,
        &["compromised-operator", "retired-laptop"],
        64,
        42,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));

    // Active operator on current, verified, complete snapshot is admitted.
    let active_req = OperatorRevocationInput {
        actor: String::from("britton-desktop"),
        source_id: String::from("primary"),
        minimum_generation: 9,
        current_time_secs: 1_700_001_000,
        snapshot: Some(snapshot.clone()),
    };
    assert_eq!(evaluate_operator_revocation(&active_req, 42), Ok(()));

    // Revoked operator is refused 403.
    let revoked_req = OperatorRevocationInput {
        actor: String::from("compromised-operator"),
        ..active_req.clone()
    };
    let revoked_err = evaluate_operator_revocation(&revoked_req, 42)
        .err()
        .unwrap_or_else(|| unreachable!("expected revoked operator refusal"));
    assert_eq!(revoked_err.code, "fleet_operator_revoked");
    assert_eq!(revoked_err.http_status, 403);

    // Stale generation (minimum_generation > snapshot generation) fails closed.
    let stale_gen_req = OperatorRevocationInput {
        minimum_generation: 10,
        ..active_req.clone()
    };
    let stale_err = evaluate_operator_revocation(&stale_gen_req, 42)
        .err()
        .unwrap_or_else(|| unreachable!("expected stale generation refusal"));
    assert_eq!(stale_err.code, "fleet_revocation_view_untrusted");
    assert_eq!(stale_err.http_status, 503);

    // Expired snapshot fails closed.
    let expired_req = OperatorRevocationInput {
        current_time_secs: 1_700_003_601,
        ..active_req.clone()
    };
    let expired_err = evaluate_operator_revocation(&expired_req, 42)
        .err()
        .unwrap_or_else(|| unreachable!("expected expired view refusal"));
    assert_eq!(expired_err.code, "fleet_revocation_view_untrusted");
    assert_eq!(expired_err.http_status, 503);

    // Partial or unverified snapshot fails closed.
    let partial_snapshot = admit_revocation_snapshot(
        "primary",
        9,
        1_700_000_100,
        1_700_000_000,
        1_700_003_600,
        revocation_view_core::CompletenessObservation::Partial,
        revocation_view_core::AuthenticityObservation::Verified,
        &[],
        64,
        42,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let partial_req = OperatorRevocationInput {
        snapshot: Some(partial_snapshot),
        ..active_req.clone()
    };
    let partial_err = evaluate_operator_revocation(&partial_req, 42)
        .err()
        .unwrap_or_else(|| unreachable!("expected partial view refusal"));
    assert_eq!(partial_err.code, "fleet_revocation_view_untrusted");
    assert_eq!(partial_err.http_status, 503);

    let unauth_snapshot = admit_revocation_snapshot(
        "primary",
        9,
        1_700_000_100,
        1_700_000_000,
        1_700_003_600,
        revocation_view_core::CompletenessObservation::Complete,
        revocation_view_core::AuthenticityObservation::Rejected,
        &[],
        64,
        42,
    )
    .unwrap_or_else(|err| unreachable!("{err:?}"));
    let unauth_req = OperatorRevocationInput {
        snapshot: Some(unauth_snapshot),
        ..active_req.clone()
    };
    let unauth_err = evaluate_operator_revocation(&unauth_req, 42)
        .err()
        .unwrap_or_else(|| unreachable!("expected unauthenticated view refusal"));
    assert_eq!(unauth_err.code, "fleet_revocation_view_untrusted");
    assert_eq!(unauth_err.http_status, 403);

    // Missing snapshot fails closed 503.
    let missing_req = OperatorRevocationInput {
        snapshot: None,
        ..active_req
    };
    let missing_err = evaluate_operator_revocation(&missing_req, 42)
        .err()
        .unwrap_or_else(|| unreachable!("expected missing view refusal"));
    assert_eq!(missing_err.code, "fleet_revocation_unavailable");
    assert_eq!(missing_err.http_status, 503);
}
