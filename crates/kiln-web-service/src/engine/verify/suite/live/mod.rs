//! Real controller execution: a Completed worker is not a verified pass.

mod setup;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn assert_outcome_persisted(
    mut ledger: kiln_implementer::Implementer,
    database: &std::path::Path,
    enrollment: kiln_core::implementation::Enrollment,
    attempt_id: &kiln_core::types::ContentId,
    expected: kiln_core::implementation::VerificationOutcome,
) -> TestResult {
    let is_verified = expected == kiln_core::implementation::VerificationOutcome::Verified;
    let finished = ledger.attempt(attempt_id)?.ok_or("attempt missing")?;
    assert_eq!(finished.verification_outcome, Some(expected));
    assert_eq!(finished.verification.is_some(), is_verified);
    let expected_phase = if is_verified {
        kiln_core::implementation::AttemptPhase::Verified
    } else {
        kiln_core::implementation::AttemptPhase::Verifying
    };
    assert_eq!(finished.phase, expected_phase);
    assert!(
        finished.metrics.is_none(),
        "observations never opt into a metrics receipt"
    );
    drop(ledger);
    let restored = kiln_implementer::Implementer::open(database, enrollment)?
        .attempt(attempt_id)?
        .ok_or("restored attempt missing")?;
    assert_eq!(
        restored
            .worker_observation
            .as_ref()
            .map(|worker| worker.terminal),
        Some(kiln_core::implementation::WorkerTerminalState::Completed)
    );
    assert_eq!(restored.verification_outcome, Some(expected));
    Ok(())
}

fn run_single_outcome(expected: kiln_core::implementation::VerificationOutcome) -> TestResult {
    let root = tempfile::Builder::new()
        .prefix("kiln-outcomes-")
        .tempdir_in(
            crate::host::env_var_os(std::ffi::OsStr::new("KILN_VERIFICATION_TEST_ROOT"))
                .ok_or("private test root is required")?,
        )?;
    let (root, mut service, source, _invoked) = super::harness::service_in(root)?;
    let repository_path = service
        .profile
        .projects
        .first()
        .ok_or("project missing")?
        .repository_path
        .clone();
    let candidate_ids =
        setup::commit_candidate(&repository_path, source.exact_revision.native_id.as_str())?;
    let profile = setup::make_profile_for_outcome(expected)?;
    setup::configure_service_project(&mut service, &profile)?;
    let work = setup::make_work_item(&profile, &source)?;
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from([work.repository.clone()]),
        actors: std::collections::BTreeSet::from([work.actor.clone()]),
    };
    let database = root.path().join("attempts.sqlite");
    let mut ledger = kiln_implementer::Implementer::open_with_local_operator(
        &database,
        enrollment.clone(),
        "test-operator",
    )?;
    let attempt = setup::prepare_ledger_attempt(&mut ledger, &work, &profile, candidate_ids)?;
    let scratch_root = root.path().join("verification");
    std::fs::create_dir(&scratch_root)?;
    let authority = kiln_implementer::verification::VerifierAuthority {
        repository: work.repository.clone(),
        repository_root: repository_path,
        scratch_root,
        git: setup::frozen_program("KILN_VERIFICATION_TEST_GIT")?,
        worker_uid: u32::MAX,
    };
    let result = service.verify_implementation_candidate(
        &mut ledger,
        &attempt.identity,
        attempt.fence,
        &profile,
        &authority,
    );
    let is_verified = expected == kiln_core::implementation::VerificationOutcome::Verified;
    assert_eq!(result.is_ok(), is_verified, "{result:?}");
    assert_outcome_persisted(ledger, &database, enrollment, &attempt.identity, expected)
}

#[test]
#[ignore = "requires KILN_VERIFICATION_TEST_ROOT/GIT/SHELL private Linux Nix cohort"]
// r[verify kiln.implementation.outcome_metrics.scenario.authority]
fn completed_worker_keeps_real_controller_outcomes_separate_after_restart() -> TestResult {
    for expected in [
        kiln_core::implementation::VerificationOutcome::Verified,
        kiln_core::implementation::VerificationOutcome::Rejected,
        kiln_core::implementation::VerificationOutcome::Unknown,
    ] {
        run_single_outcome(expected)?;
    }
    Ok(())
}
