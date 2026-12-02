//! Setup helpers for private Linux Nix cohort outcome tests.

pub(super) fn frozen_program(
    variable: &str,
) -> super::TestResult<kiln_implementer::verification::FrozenProgram> {
    let raw = crate::host::env_var_os(std::ffi::OsStr::new(variable)).ok_or(variable.to_owned())?;
    let path = std::fs::canonicalize(raw)?;
    let blake3 = blake3::hash(&std::fs::read(&path)?).to_hex().to_string();
    Ok(kiln_implementer::verification::FrozenProgram { path, blake3 })
}

pub(super) fn commit_candidate(
    repository_path: &std::path::Path,
    base_revision: &str,
) -> super::TestResult<(git2::Oid, git2::Oid)> {
    let repository = git2::Repository::open(repository_path)?;
    let parent = repository.find_commit(git2::Oid::from_str(base_revision)?)?;
    let tree = parent.tree()?;
    let blob = repository.blob(b"candidate source\n")?;
    let mut builder = repository.treebuilder(Some(&tree))?;
    builder.insert("source.txt", blob, 0o100644)?;
    let tree_oid = builder.write()?;
    let candidate_tree = repository.find_tree(tree_oid)?;
    let signature =
        git2::Signature::new("fixture", "fixture@example.invalid", &git2::Time::new(0, 0))?;
    let candidate = repository.commit(
        Some("refs/heads/candidate"),
        &signature,
        &signature,
        "candidate",
        &candidate_tree,
        &[&parent],
    )?;
    repository.set_head("refs/heads/main")?;
    Ok((candidate, tree_oid))
}

pub(super) fn make_profile_for_outcome(
    expected: kiln_core::implementation::VerificationOutcome,
) -> super::TestResult<kiln_implementer::verification::VerificationProfile> {
    let command = match expected {
        kiln_core::implementation::VerificationOutcome::Verified => {
            "printf observed > observed; exit 0"
        }
        kiln_core::implementation::VerificationOutcome::Rejected => {
            "printf observed > observed; exit 1"
        }
        kiln_core::implementation::VerificationOutcome::Unknown
        | kiln_core::implementation::VerificationOutcome::Incomplete => {
            "printf observed > observed; while :; do :; done"
        }
    };
    let timeout_ms = if expected == kiln_core::implementation::VerificationOutcome::Unknown {
        100
    } else {
        10_000
    };
    let mut profile = kiln_implementer::verification::VerificationProfile {
        schema: "kiln.verification-profile.v1".into(),
        repository: "fixture/repository".into(),
        toolchain: super::super::harness::content('b')?,
        environment_identity: super::super::harness::content('c')?,
        environment: std::collections::BTreeMap::new(),
        checks: vec![kiln_implementer::verification::VerificationCheck {
            id: "job".into(),
            kind: "test".into(),
            program: frozen_program("KILN_VERIFICATION_TEST_SHELL")?,
            arguments: vec!["-c".into(), command.into()],
            prerequisites: vec![],
            acceptance: vec!["case".into()],
            artifacts: vec!["observed".into()],
            timeout_ms,
        }],
        reproducer: None,
        protected_paths: vec!["requirements".into()],
        allow_already_satisfied: false,
        cairn: None,
        proof: None,
    };
    profile.toolchain = profile.derived_toolchain_identity()?;
    profile.environment_identity = profile.derived_environment_identity()?;
    Ok(profile)
}

pub(super) fn configure_service_project(
    service: &mut crate::engine::Engine,
    profile: &kiln_implementer::verification::VerificationProfile,
) -> super::TestResult {
    let project = service
        .profile
        .projects
        .first_mut()
        .ok_or("project missing")?;
    let mut graph = serde_json::to_value(&project.workflow)?;
    *graph
        .pointer_mut("/nodes/0/operation_identity")
        .ok_or("fixture node missing")? = serde_json::json!(
        crate::engine::Engine::implementation_verification_operation(profile, "job")?.as_str()
    );
    project.workflow = serde_json::from_value(graph)?;
    service.profile.bounds.max_artifact_bytes = 64 * 1024;
    service.profile.bounds.max_run_artifact_bytes = 128 * 1024;
    service.profile.bounds.max_total_artifact_bytes = 256 * 1024;
    Ok(())
}

pub(super) fn make_work_item(
    profile: &kiln_implementer::verification::VerificationProfile,
    source: &kiln_core::source::SourceResolution,
) -> super::TestResult<kiln_core::implementation::ImplementationWork> {
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.into(),
        revision: 1,
        actor: "operator".into(),
        repository: profile.repository.clone(),
        project: "fixture".into(),
        base: Some(source.exact_revision.clone()),
        title: "frozen acceptance".into(),
        requested_outcome: "accepted exact candidate".into(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "case".into(),
            statement: "frozen oracle passes".into(),
        }],
        dependencies: vec![],
        permitted_paths: vec!["source.txt".into()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".into()]),
        verification_profile: profile.identity()?,
        budget: kiln_core::implementation::WorkBudget {
            attempts: 1,
            minutes_per_attempt: 1,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::GitHubIssue,
            source: kiln_core::types::ExternalRef::new("github", "issue", "fixture/repository#90")
                .map_err(|error| format!("{error:?}"))?,
            native_id: "fixture/repository#90".into(),
            version: super::super::harness::content('d')?,
        }],
    })
}

pub(super) fn prepare_ledger_attempt(
    ledger: &mut kiln_implementer::Implementer,
    work: &kiln_core::implementation::ImplementationWork,
    profile: &kiln_implementer::verification::VerificationProfile,
    candidate_ids: (git2::Oid, git2::Oid),
) -> super::TestResult<kiln_core::implementation::ImplementationAttempt> {
    ledger.admit(work, None)?;
    let now = crate::engine::host_time_ms()?;
    let attempt = ledger.claim_next(now, 60_000)?.ok_or("claim missing")?;
    record_completed_worker(ledger, &attempt, now)?;
    admit_candidate(ledger, work, (&attempt, profile), now, candidate_ids)?;
    Ok(attempt)
}

fn record_completed_worker(
    ledger: &mut kiln_implementer::Implementer,
    attempt: &kiln_core::implementation::ImplementationAttempt,
    now: u64,
) -> super::TestResult {
    ledger.reserve_dispatch(
        &attempt.identity,
        attempt.fence,
        now,
        &super::super::harness::content('e')?,
        &kiln_core::types::ProviderProfileId::new("fixture-worker")
            .map_err(|error| format!("{error:?}"))?,
    )?;
    ledger.start_execution(
        &attempt.identity,
        attempt.fence,
        now,
        &kiln_core::types::ExternalRef::new("lattice", "run", "real-outcome-fixture")
            .map_err(|error| format!("{error:?}"))?,
    )?;
    ledger.record_worker_observation(
        &attempt.identity,
        attempt.fence,
        &kiln_core::implementation::WorkerObservation {
            terminal: kiln_core::implementation::WorkerTerminalState::Completed,
            worker_profile: Some(super::super::harness::content('f')?),
            harness: Some("fixture".into()),
            model: None,
            usage: kiln_core::implementation::AttemptUsage {
                tokens: kiln_core::implementation::TokenObservation::Absent {
                    reason: kiln_core::implementation::AbsenceReason::NotReported,
                },
                auxiliary_calls: kiln_core::implementation::AuxiliaryCallObservation::Absent {
                    reason: kiln_core::implementation::AbsenceReason::NotReported,
                },
                model_turns: kiln_core::implementation::ModelTurnObservation::Observed { turns: 5 },
            },
        },
    )?;
    Ok(())
}

fn admit_candidate(
    ledger: &mut kiln_implementer::Implementer,
    work: &kiln_core::implementation::ImplementationWork,
    target: (
        &kiln_core::implementation::ImplementationAttempt,
        &kiln_implementer::verification::VerificationProfile,
    ),
    now: u64,
    candidate_ids: (git2::Oid, git2::Oid),
) -> super::TestResult {
    let (attempt, profile) = target;
    let (candidate, tree_oid) = candidate_ids;
    let handoff = kiln_core::implementation::CandidateHandoff {
        schema: kiln_core::implementation::CANDIDATE_HANDOFF_SCHEMA.into(),
        work_identity: attempt.work_identity.clone(),
        work_revision: 1,
        attempt_identity: attempt.identity.clone(),
        fence: attempt.fence,
        repository: work.repository.clone(),
        base: work.base.clone(),
        candidate: kiln_core::types::ExternalRef::new("git", "commit", &candidate.to_string())
            .map_err(|error| format!("{error:?}"))?,
        tree: kiln_core::types::ExternalRef::new("git", "tree", &tree_oid.to_string())
            .map_err(|error| format!("{error:?}"))?,
        changed_paths: vec!["source.txt".into()],
        acceptance_digest: kiln_core::implementation::acceptance_digest(work)
            .map_err(|error| format!("{error:?}"))?,
        verification_profile: profile.identity()?,
        toolchain: profile.toolchain.clone(),
        environment: profile.environment_identity.clone(),
        evidence: vec![kiln_core::implementation::CandidateEvidence {
            identity: super::super::harness::content('1')?,
            kind: kiln_core::implementation::EvidenceKind::Check,
            outcome: kiln_core::implementation::EvidenceOutcome::Unknown,
            reference: kiln_core::types::ExternalRef::new("kiln", "capture", "fixture")
                .map_err(|error| format!("{error:?}"))?,
        }],
    };
    ledger.admit_candidate_handoff(work, &attempt.identity, attempt.fence, now, &handoff)?;
    Ok(())
}
