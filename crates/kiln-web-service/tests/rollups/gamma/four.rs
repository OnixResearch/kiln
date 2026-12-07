fn diag<T>(result: Result<T, kiln_types::Diagnostic>) -> super::super::kit::TestResult<T> {
    result.map_err(|err| format!("{err:?}").into())
}

fn build_implementation_work()
-> super::super::kit::TestResult<kiln_impl_core::ImplementationWork> {
    Ok(kiln_impl_core::ImplementationWork {
        schema: kiln_impl_core::IMPLEMENTATION_WORK_SCHEMA.into(),
        revision: 1,
        actor: "operator".into(),
        repository: "onixresearch/kiln".into(),
        project: "kiln".into(),
        base: None,
        title: "change-1: task-1".into(),
        requested_outcome: "implement".into(),
        acceptance: vec![kiln_impl_core::AcceptanceObligation {
            id: "a1".into(),
            statement: "verified".into(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["crates".into()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_owned()]),
        verification_profile: diag(kiln_types::ContentId::from_blake3_hex("9".repeat(64)))?,
        budget: kiln_impl_core::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 30,
        },
        terminal_policy: kiln_impl_core::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_impl_core::SourceRef {
            kind: kiln_impl_core::WorkSourceKind::CairnTask,
            source: diag(kiln_types::ExternalRef::new(
                "cairn",
                "task",
                "change-1/task-1",
            ))?,
            native_id: "change-1/task-1".into(),
            version: diag(kiln_types::ContentId::from_blake3_hex("1".repeat(64)))?,
        }],
    })
}

fn build_verification(
    work: &kiln_impl_core::ImplementationWork,
    attempt: &kiln_impl_core::ImplementationAttempt,
    sha1: &str,
) -> super::super::kit::TestResult<kiln_impl_core::CandidateVerification> {
    Ok(kiln_impl_core::CandidateVerification {
        schema: kiln_impl_core::VERIFICATION_SCHEMA.into(),
        handoff: diag(kiln_types::ContentId::from_blake3_hex("2".repeat(64)))?,
        work_identity: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        candidate: diag(kiln_types::ExternalRef::new("git", "commit", sha1))?,
        tree: diag(kiln_types::ExternalRef::new(
            "git",
            "tree",
            &"d".repeat(40),
        ))?,
        base: Some(diag(kiln_types::ExternalRef::new(
            "git",
            "commit",
            &"e".repeat(40),
        ))?),
        verification_profile: work.verification_profile.clone(),
        run: kiln_review_core::change_review::CiFact {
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
    work: &kiln_impl_core::ImplementationWork,
    attempt: &kiln_impl_core::ImplementationAttempt,
    sha1: &str,
) -> super::super::kit::TestResult<kiln_impl_core::PublicationRecord> {
    Ok(kiln_impl_core::PublicationRecord {
        schema: kiln_impl_core::PUBLICATION_SCHEMA.into(),
        plan: kiln_impl_core::PublicationPlan {
            schema: "kiln.implementation-publication-plan.v1".into(),
            work_identity: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            handoff: diag(kiln_types::ContentId::from_blake3_hex("2".repeat(64)))?,
            verification: diag(kiln_types::ContentId::from_blake3_hex("3".repeat(64)))?,
            repository: "onixresearch/kiln".into(),
            base: diag(kiln_types::ExternalRef::new(
                "git",
                "commit",
                &"e".repeat(40),
            ))?,
            base_branch: "main".into(),
            candidate: diag(kiln_types::ExternalRef::new("git", "commit", sha1))?,
            tree: diag(kiln_types::ExternalRef::new(
                "git",
                "tree",
                &"d".repeat(40),
            ))?,
            branch: "feat/rollup".into(),
            title: "Rollup PR".into(),
            body: "Body".into(),
        },
        phase: kiln_impl_core::PublicationPhase::PullRequestPublished,
        remote_head: None,
        pull_request: Some(diag(kiln_types::ExternalRef::new(
            "github",
            "pull_request",
            "onixresearch/kiln#100",
        ))?),
        integration: None,
        source_status: Some(kiln_impl_core::SourceStatusReceipt {
            schema: kiln_impl_core::SOURCE_STATUS_SCHEMA.into(),
            work_identity: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            integration: diag(kiln_types::ContentId::from_blake3_hex("4".repeat(64)))?,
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
    let enrollment = kiln_impl_core::Enrollment {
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
    let mut ledger: kiln_impl_core::AttemptLedger = serde_json::from_slice(&bytes)?;
    let mut attempts_val = serde_json::to_value(&ledger)?;
    let att_obj = attempts_val
        .pointer_mut(&format!("/attempts/{}", attempt.identity.as_str()))
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("missing attempt in ledger")?;
    att_obj.insert(
        "candidate".into(),
        serde_json::to_value(diag(kiln_types::ExternalRef::new(
            "git", "commit", sha1,
        ))?)?,
    );
    att_obj.insert("verification".into(), serde_json::to_value(&verification)?);
    att_obj.insert(
        "verification_outcome".into(),
        serde_json::to_value(kiln_impl_core::VerificationOutcome::Unknown)?,
    );
    att_obj.insert("publication".into(), serde_json::to_value(&pub_rec)?);
    ledger = serde_json::from_value(attempts_val)?;
    conn.execute(
        "UPDATE implementation_state SET bytes=?1 WHERE kind='attempts'",
        rusqlite::params![serde_json::to_vec(&ledger)?],
    )?;
    Ok(())
}
