//! Durable persistence and read-only/mutable restore tests for verified runs.

#[test]
fn unknown_verification_restores_without_unearned_check_evidence() -> Result<(), String> {
    let (_root, mut service, source, _invoked) = super::harness::make_service()?;
    let profile = service.profile.clone();
    let mut run =
        super::sample::make_record(&service, source, kiln_ci_core::domain::Outcome::Unknown)?;
    run.reports.clear();
    run.artifacts.clear();
    let run_id = run.id.clone();
    service.state.runs.insert(run_id.clone(), run);
    service.persist()?;
    drop(service);
    let (_store, state) = crate::engine::model::store::Store::open_read_only(&profile)?;
    let restored = state.runs.get(&run_id).ok_or("restored run missing")?;
    assert_eq!(restored.outcome(), kiln_ci_core::domain::Outcome::Unknown);
    assert!(restored.reports.is_empty());
    Ok(())
}

#[test]
fn canonical_verification_restores_mutably_and_read_only() -> Result<(), String> {
    let (_root, mut service, source, _invoked) = super::harness::make_service()?;
    let profile = service.profile.clone();
    let run = super::sample::make_record(&service, source, kiln_ci_core::domain::Outcome::Success)?;
    let run_id = run.id.clone();
    service.state.runs.insert(run_id.clone(), run);
    service.persist()?;
    drop(service);

    let (store, state) = crate::engine::model::store::Store::open_read_only(&profile)?;
    assert!(state.runs.contains_key(&run_id));
    drop(state);
    drop(store);

    let (reopened, _invoked) = super::harness::reopen_service(profile)?;
    assert!(reopened.state.runs.contains_key(&run_id));
    Ok(())
}

#[test]
fn forged_verification_provenance_fails_mutable_and_read_only_restore() -> Result<(), String> {
    let (_root, mut service, source, _invoked) = super::harness::make_service()?;
    let profile = service.profile.clone();
    let run = super::sample::make_record(&service, source, kiln_ci_core::domain::Outcome::Success)?;
    let run_id = run.id.clone();
    service.state.runs.insert(run_id.clone(), run);
    service.persist()?;
    service
        .state
        .runs
        .get_mut(&run_id)
        .and_then(|item| item.implementation_verification.as_mut())
        .ok_or("provenance missing")?
        .binding = super::harness::content('f')?;
    service.persist()?;
    drop(service);

    assert!(crate::engine::model::store::Store::open_read_only(&profile).is_err());
    assert!(super::harness::reopen_service(profile).is_err());
    Ok(())
}
