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
    let err = admit_mutation(&req, &ctx).err().unwrap_or_else(|| unreachable!());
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
