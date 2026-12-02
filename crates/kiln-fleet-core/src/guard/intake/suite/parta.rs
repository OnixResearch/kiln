#[test]
fn admits_valid_operator_mutation_with_matching_cas() {
    let ctx = super::context_with_budget();
    let req = super::super::AdmissionRequest {
        kind: super::super::AdmissionMutationKind::MachinePause,
        actor: alloc::string::String::from("britton-desktop"),
        expected_resource_version: Some(42),
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: Some(alloc::string::String::from("britton-air")),
        target_machine_degraded: false,
    };
    assert_eq!(
        super::super::admit_mutation(&req, &ctx),
        Ok(super::super::AdmissionVerdict {
            admitted_at_rv: 42,
            next_rv: 43,
        })
    );
}

#[test]
fn rejects_stale_cas_with_409_and_current_rv() {
    let ctx = super::context_with_budget();
    let req = super::super::AdmissionRequest {
        kind: super::super::AdmissionMutationKind::MachineSpecUpdate,
        actor: alloc::string::String::from("britton-desktop"),
        expected_resource_version: Some(41),
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    assert!(matches!(
        super::super::admit_mutation(&req, &ctx),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            current_resource_version: 42,
            ..
        }) if code == "fleet_resource_version_conflict"
    ));
}

#[test]
fn rejects_disruption_budget_breach_and_non_operator() {
    let ctx = super::context_with_budget();
    let fdb_req = super::super::AdmissionRequest {
        kind: super::super::AdmissionMutationKind::MachinePause,
        actor: alloc::string::String::from("britton-desktop"),
        expected_resource_version: None,
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: Some(alloc::string::String::from("aspen3")),
        target_machine_degraded: false,
    };
    assert!(matches!(
        super::super::admit_mutation(&fdb_req, &ctx),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            ..
        }) if code == "fleet_disruption_budget_exceeded"
    ));

    let auth_req = super::super::AdmissionRequest {
        kind: super::super::AdmissionMutationKind::MachinePause,
        actor: alloc::string::String::from("aspen3"),
        expected_resource_version: None,
        require_operator: true,
        actor_is_operator: false,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    assert!(matches!(
        super::super::admit_mutation(&auth_req, &ctx),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 403,
            ..
        }) if code == "fleet_operator_required"
    ));
}

#[test]
fn rejects_degraded_resume_and_empty_actor() {
    let ctx = super::context_with_budget();
    let degraded_req = super::super::AdmissionRequest {
        kind: super::super::AdmissionMutationKind::MachineResume,
        actor: alloc::string::String::from("britton-desktop"),
        expected_resource_version: None,
        require_operator: true,
        actor_is_operator: true,
        disruption_candidate: None,
        target_machine_degraded: true,
    };
    assert!(matches!(
        super::super::admit_mutation(&degraded_req, &ctx),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 409,
            ..
        }) if code == "fleet_machine_degraded"
    ));

    let bad_actor = super::super::AdmissionRequest {
        kind: super::super::AdmissionMutationKind::ClaimAcquire,
        actor: alloc::string::String::new(),
        expected_resource_version: None,
        require_operator: false,
        actor_is_operator: false,
        disruption_candidate: None,
        target_machine_degraded: false,
    };
    assert!(matches!(
        super::super::admit_mutation(&bad_actor, &ctx),
        Err(super::super::AdmissionRejection {
            ref code,
            http_status: 400,
            ..
        }) if code == "fleet_admission_actor"
    ));
}
