fn diag<T>(result: Result<T, kiln_core::Diagnostic>) -> super::super::kit::TestResult<T> {
    result.map_err(|err| format!("{err:?}").into())
}

fn build_implementation_work()
-> super::super::kit::TestResult<kiln_core::implementation::ImplementationWork> {
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.into(),
        revision: 1,
        actor: "operator".into(),
        repository: "onixresearch/kiln".into(),
        project: "kiln".into(),
        base: None,
        title: "change-1: task-1".into(),
        requested_outcome: "implement".into(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "a1".into(),
            statement: "verified".into(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".into()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_owned()]),
        verification_profile: diag(kiln_core::types::ContentId::from_blake3_hex("9".repeat(64)))?,
        budget: kiln_core::implementation::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 30,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: diag(kiln_core::types::ExternalRef::new(
                "cairn",
                "task",
                "change-1/task-1",
            ))?,
            native_id: "change-1/task-1".into(),
            version: diag(kiln_core::types::ContentId::from_blake3_hex("1".repeat(64)))?,
        }],
    })
}

fn build_verification(
    work: &kiln_core::implementation::ImplementationWork,
    attempt: &kiln_core::implementation::ImplementationAttempt,
    sha1: &str,
) -> super::super::kit::TestResult<kiln_core::implementation::CandidateVerification> {
    Ok(kiln_core::implementation::CandidateVerification {
        schema: kiln_core::implementation::VERIFICATION_SCHEMA.into(),
        handoff: diag(kiln_core::types::ContentId::from_blake3_hex("2".repeat(64)))?,
        work_identity: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        candidate: diag(kiln_core::types::ExternalRef::new("git", "commit", sha1))?,
        tree: diag(kiln_core::types::ExternalRef::new(
            "git",
            "tree",
            &"d".repeat(40),
        ))?,
        base: Some(diag(kiln_core::types::ExternalRef::new(
            "git",
            "commit",
            &"e".repeat(40),
        ))?),
        verification_profile: work.verification_profile.clone(),
        run: kiln_core::change_review::CiFact {
            project: "kiln".into(),
            repository: "onixresearch/kiln".into(),
            revision: sha1.to_owned(),
            run_id: "verify-run-77".into(),
            ordinal: 1,
            success: true,
            full_run: true,
            clean: true,
            scope_identity: None,
            terminal: true,
            untrusted: None,
            checks: Vec::new(),
        },
    })
}

fn build_publication(
    work: &kiln_core::implementation::ImplementationWork,
    attempt: &kiln_core::implementation::ImplementationAttempt,
    sha1: &str,
) -> super::super::kit::TestResult<kiln_core::implementation::PublicationRecord> {
    Ok(kiln_core::implementation::PublicationRecord {
        schema: kiln_core::implementation::PUBLICATION_SCHEMA.into(),
        plan: kiln_core::implementation::PublicationPlan {
            schema: "kiln.implementation-publication-plan.v1".into(),
            work_identity: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            handoff: diag(kiln_core::types::ContentId::from_blake3_hex("2".repeat(64)))?,
            verification: diag(kiln_core::types::ContentId::from_blake3_hex("3".repeat(64)))?,
            repository: "onixresearch/kiln".into(),
            base: diag(kiln_core::types::ExternalRef::new(
                "git",
                "commit",
                &"e".repeat(40),
            ))?,
            base_branch: "main".into(),
            candidate: diag(kiln_core::types::ExternalRef::new("git", "commit", sha1))?,
            tree: diag(kiln_core::types::ExternalRef::new(
                "git",
                "tree",
                &"d".repeat(40),
            ))?,
            branch: "feat/rollup".into(),
            title: "Rollup PR".into(),
            body: "Body".into(),
        },
        phase: kiln_core::implementation::PublicationPhase::PullRequestPublished,
        remote_head: None,
        pull_request: Some(diag(kiln_core::types::ExternalRef::new(
            "github",
            "pull_request",
            "onixresearch/kiln#100",
        ))?),
        integration: None,
        source_status: Some(kiln_core::implementation::SourceStatusReceipt {
            schema: kiln_core::implementation::SOURCE_STATUS_SCHEMA.into(),
            work_identity: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            integration: diag(kiln_core::types::ContentId::from_blake3_hex("4".repeat(64)))?,
            source: work.aliases.first().cloned().ok_or("missing work alias")?,
            state: "open".into(),
            observed_revision: 1,
        }),
    })
}

pub fn populate_impl_work_db(
    impl_db: &std::path::Path,
    sha1: &str,
) -> super::super::kit::TestResult {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["operator".to_owned()]),
    };
    let mut implementer =
        kiln_implementer::Implementer::open_with_local_operator(impl_db, enrollment, "operator")?;
    let work = build_implementation_work()?;
    implementer.admit(&work, None)?;
    let attempt = implementer
        .claim_next(1, 60_000)?
        .ok_or("failed to claim implementation attempt")?;
    let verification = build_verification(&work, &attempt, sha1)?;
    let pub_rec = build_publication(&work, &attempt, sha1)?;

    let conn = rusqlite::Connection::open(impl_db)?;
    let bytes: Vec<u8> = conn.query_row(
        "SELECT bytes FROM implementation_state WHERE kind='attempts'",
        [],
        |row| row.get(0),
    )?;
    let mut ledger: kiln_core::implementation::AttemptLedger = serde_json::from_slice(&bytes)?;
    let mut attempts_val = serde_json::to_value(&ledger)?;
    let att_obj = attempts_val
        .pointer_mut(&format!("/attempts/{}", attempt.identity.as_str()))
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("missing attempt in ledger")?;
    att_obj.insert(
        "candidate".into(),
        serde_json::to_value(diag(kiln_core::types::ExternalRef::new(
            "git", "commit", sha1,
        ))?)?,
    );
    att_obj.insert("verification".into(), serde_json::to_value(&verification)?);
    att_obj.insert(
        "verification_outcome".into(),
        serde_json::to_value(kiln_core::implementation::VerificationOutcome::Unknown)?,
    );
    att_obj.insert("publication".into(), serde_json::to_value(&pub_rec)?);
    ledger = serde_json::from_value(attempts_val)?;
    conn.execute(
        "UPDATE implementation_state SET bytes=?1 WHERE kind='attempts'",
        rusqlite::params![serde_json::to_vec(&ledger)?],
    )?;
    Ok(())
}
