//! Canonical source mapping, tampering rejection, and provider isolation tests.

fn expected_check_outcome(outcome: kiln_ci_core::domain::Outcome) -> &'static str {
    match outcome {
        kiln_ci_core::domain::Outcome::Success => "pass",
        kiln_ci_core::domain::Outcome::Unknown => "unknown",
        kiln_ci_core::domain::Outcome::Pending
        | kiln_ci_core::domain::Outcome::DomainFailure
        | kiln_ci_core::domain::Outcome::Denied
        | kiln_ci_core::domain::Outcome::Cancelled
        | kiln_ci_core::domain::Outcome::TimedOut
        | kiln_ci_core::domain::Outcome::ProviderError => "fail",
    }
}

fn assert_forged_and_stripped_rejected(
    service: &mut crate::engine::Engine,
    id: &str,
    native: &kiln_types::ExternalRef,
) -> Result<(), String> {
    let current = service.state.runs.get(id).ok_or("run missing")?;
    let project = service
        .profile
        .projects
        .first()
        .ok_or("fixture project missing")?
        .clone();
    crate::engine::verify::proof::validate_stored_record(&service.profile, &project, id, current)?;
    assert_eq!(current.source.repository, *native);
    let mut changed_project = project.clone();
    changed_project
        .workflow
        .nodes
        .first_mut()
        .ok_or("project workflow has a first node")?
        .operation_identity = "f".repeat(64);
    assert!(
        crate::engine::verify::proof::validate_stored_record(
            &service.profile,
            &changed_project,
            id,
            current,
        )
        .is_err()
    );
    let mut forged = current.clone();
    forged
        .implementation_verification
        .as_mut()
        .ok_or("provenance missing")?
        .repository_alias = "forged/repository".into();
    assert!(crate::engine::verify::proof::validate_record_provenance(&forged).is_err());
    assert!(
        crate::engine::verify::proof::validate_stored_record(
            &service.profile,
            &project,
            id,
            &forged,
        )
        .is_err()
    );
    service.state.runs.insert(id.to_owned(), forged);
    let facts = service.code_review_ci();
    let fact = facts.first().ok_or("fact missing")?;
    assert!(!fact.success);
    assert_eq!(fact.repository, native.native_id.as_str());
    let run = service.state.runs.get_mut(id).ok_or("run missing")?;
    run.implementation_verification = None;
    assert!(crate::engine::verify::proof::validate_record_provenance(run).is_err());
    assert!(
        service
            .code_review_ci()
            .first()
            .is_some_and(|item| !item.success)
    );
    Ok(())
}

#[test]
fn canonical_verification_preserves_native_source_and_maps_only_bound_alias() -> Result<(), String>
{
    for outcome in [
        kiln_ci_core::domain::Outcome::Success,
        kiln_ci_core::domain::Outcome::DomainFailure,
        kiln_ci_core::domain::Outcome::Unknown,
    ] {
        let (_root, mut service, source, _invoked) = super::harness::make_service()?;
        let native = source.repository.clone();
        let record = super::sample::make_record(&service, source, outcome)?;
        let encoded =
            serde_json::to_vec(&record).map_err(crate::engine::verify::proof::debug_text)?;
        let mut record: crate::engine::model::RunRecord =
            serde_json::from_slice(&encoded).map_err(crate::engine::verify::proof::debug_text)?;
        record.restore()?;
        if outcome == kiln_ci_core::domain::Outcome::Success {
            let mut missing = record.clone();
            missing.reports.clear();
            assert!(crate::engine::verify::proof::validate_record_provenance(&missing).is_err());
            let mut substituted = record.clone();
            if let Some(report) = substituted.reports.first_mut() {
                report.id = "f".repeat(64);
            }
            assert!(
                crate::engine::verify::proof::validate_record_provenance(&substituted).is_err()
            );
        }
        let id = record.id.clone();
        service.state.runs.insert(id.clone(), record);
        let facts = service.code_review_ci();
        let fact = facts.first().ok_or("fact missing")?;
        let check = fact.checks.first().ok_or("check missing")?;
        assert_eq!(fact.repository, "enrolled/repository");
        assert_eq!(fact.success, outcome == kiln_ci_core::domain::Outcome::Success);
        assert_eq!(check.outcome, expected_check_outcome(outcome));
        assert!(check.artifact_digest.is_some());
        assert_forged_and_stripped_rejected(&mut service, &id, &native)?;
    }
    Ok(())
}

#[test]
fn verifier_unknown_failed_and_success_records_never_poll_retry_or_control_lattice()
-> Result<(), String> {
    for outcome in [
        kiln_ci_core::domain::Outcome::Unknown,
        kiln_ci_core::domain::Outcome::DomainFailure,
        kiln_ci_core::domain::Outcome::Success,
    ] {
        let (_root, mut service, source, was_invoked) = super::harness::make_service()?;
        let record = super::sample::make_record(&service, source, outcome)?;
        let id = record.id.clone();
        let attempt = record.plan.attempt_id.clone();
        let revision = record.state.revision;
        let execution = record
            .observation
            .as_ref()
            .ok_or("observation missing")?
            .execution
            .clone();
        service.state.runs.insert(id.clone(), record);
        assert!(
            service
                .state
                .runs
                .get(&id)
                .is_some_and(|run| !run.capabilities().cancel)
        );
        service.refresh(&id)?;
        service.auto_retry_failed(&id)?;
        service.poll()?;
        let operator = crate::access::Principal {
            id: "system:operator".into(),
            label: "Embedded operator".into(),
            role: crate::engine::Role::Operator,
            agent: None,
        };
        let rerun_body = serde_json::to_vec(&serde_json::json!({
            "request_id": "rerun-verifier",
            "mode": "exact"
        }))
        .map_err(crate::engine::verify::proof::debug_text)?;
        let rerun = service.rerun(&id, &rerun_body, &operator)?;
        assert_eq!(rerun.status, 409);
        let control_body = serde_json::to_vec(&serde_json::json!({
            "request_id": "control-verifier",
            "action": "cancel",
            "attempt_id": attempt,
            "expected_revision": revision,
            "execution": execution,
            "expected_sequence": 1
        }))
        .map_err(crate::engine::verify::proof::debug_text)?;
        let control = service.control(&id, &control_body)?;
        assert_eq!(control.status, 409);
        assert_eq!(service.state.runs.len(), 1);
        assert!(!was_invoked.load(std::sync::atomic::Ordering::SeqCst));
    }
    Ok(())
}
