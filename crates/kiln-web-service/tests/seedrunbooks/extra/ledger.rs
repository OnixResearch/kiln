struct AttemptRefs {
    handoff_id: kiln_core::types::ContentId,
    verification_id: kiln_core::types::ContentId,
    candidate_ref: kiln_core::types::ExternalRef,
    tree_ref: kiln_core::types::ExternalRef,
    base_ref: kiln_core::types::ExternalRef,
}

fn build_work(
    verification_profile: kiln_core::types::ContentId,
) -> super::super::TestResult<kiln_core::implementation::ImplementationWork> {
    Ok(kiln_core::implementation::ImplementationWork {
        schema: kiln_core::implementation::IMPLEMENTATION_WORK_SCHEMA.into(),
        revision: 1,
        actor: "local:operator".into(),
        repository: "onixresearch/kiln".into(),
        project: "kiln-flake-update".into(),
        base: None,
        title: "flake-update".into(),
        requested_outcome: "update flake lock".into(),
        acceptance: vec![kiln_core::implementation::AcceptanceObligation {
            id: "a1".into(),
            statement: "verified".into(),
        }],
        dependencies: Vec::new(),
        permitted_paths: vec!["flake.lock".into()],
        permitted_effects: std::collections::BTreeSet::from(["write_source".to_owned()]),
        verification_profile,
        budget: kiln_core::implementation::WorkBudget {
            attempts: 2,
            minutes_per_attempt: 30,
        },
        terminal_policy: kiln_core::implementation::TerminalPolicy::VerifiedPullRequest,
        priority: 1,
        aliases: vec![kiln_core::implementation::SourceRef {
            kind: kiln_core::implementation::WorkSourceKind::CairnTask,
            source: kiln_core::types::ExternalRef::new("cairn", "task", "seed-flake/task-1")
                .map_err(|err| format!("source ref: {err:?}"))?,
            native_id: "seed-flake/task-1".into(),
            version: kiln_core::types::ContentId::from_blake3_hex("1".repeat(64))
                .map_err(|err| format!("alias version: {err:?}"))?,
        }],
    })
}

fn build_verification(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    work: &kiln_core::implementation::ImplementationWork,
    refs: &AttemptRefs,
    sha: &str,
    run_id: &str,
) -> kiln_core::implementation::CandidateVerification {
    kiln_core::implementation::CandidateVerification {
        schema: kiln_core::implementation::VERIFICATION_SCHEMA.into(),
        handoff: refs.handoff_id.clone(),
        work_identity: attempt.work_identity.clone(),
        work_revision: attempt.work_revision,
        attempt: attempt.identity.clone(),
        fence: attempt.fence,
        candidate: refs.candidate_ref.clone(),
        tree: refs.tree_ref.clone(),
        base: Some(refs.base_ref.clone()),
        verification_profile: work.verification_profile.clone(),
        run: kiln_core::change_review::CiFact {
            project: "kiln-flake-update".into(),
            repository: "onixresearch/kiln".into(),
            revision: sha.to_owned(),
            run_id: run_id.to_owned(),
            ordinal: 1,
            success: true,
            full_run: true,
            clean: true,
            scope_identity: None,
            terminal: true,
            untrusted: None,
            checks: Vec::new(),
        },
    }
}

fn build_publication(
    attempt: &kiln_core::implementation::ImplementationAttempt,
    work: &kiln_core::implementation::ImplementationWork,
    refs: AttemptRefs,
) -> super::super::TestResult<kiln_core::implementation::PublicationRecord> {
    let prefix = attempt
        .identity
        .as_str()
        .get(..12)
        .ok_or("attempt identity shorter than 12 chars")?;
    let source = work.aliases.first().cloned().ok_or("missing work alias")?;
    Ok(kiln_core::implementation::PublicationRecord {
        schema: kiln_core::implementation::PUBLICATION_SCHEMA.into(),
        plan: kiln_core::implementation::PublicationPlan {
            schema: "kiln.implementation-publication-plan.v1".into(),
            work_identity: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            handoff: refs.handoff_id,
            verification: refs.verification_id,
            repository: "onixresearch/kiln".into(),
            base: refs.base_ref,
            base_branch: "main".into(),
            candidate: refs.candidate_ref,
            tree: refs.tree_ref,
            branch: format!("kiln/impl-{prefix}"),
            title: "Seed flake update".into(),
            body: "Automated flake update".into(),
        },
        phase: kiln_core::implementation::PublicationPhase::PullRequestPublished,
        remote_head: None,
        pull_request: Some(
            kiln_core::types::ExternalRef::new("github", "pull_request", "onixresearch/kiln#999")
                .map_err(|err| format!("pr ref: {err:?}"))?,
        ),
        integration: None,
        source_status: Some(kiln_core::implementation::SourceStatusReceipt {
            schema: kiln_core::implementation::SOURCE_STATUS_SCHEMA.into(),
            work_identity: attempt.work_identity.clone(),
            work_revision: attempt.work_revision,
            attempt: attempt.identity.clone(),
            fence: attempt.fence,
            integration: kiln_core::types::ContentId::from_blake3_hex("4".repeat(64))
                .map_err(|err| format!("integration id: {err:?}"))?,
            source,
            state: "open".into(),
            observed_revision: 1,
        }),
    })
}

fn patch_attempt_rows(
    impl_db: &std::path::Path,
    attempt_id: &str,
    sha: &str,
    verification: &kiln_core::implementation::CandidateVerification,
    pub_rec: &kiln_core::implementation::PublicationRecord,
) -> super::super::TestResult {
    let conn = rusqlite::Connection::open(impl_db)?;
    let bytes: Vec<u8> = conn.query_row(
        "SELECT bytes FROM implementation_state WHERE kind='attempts'",
        [],
        |r| r.get(0),
    )?;
    let mut ledger: kiln_core::implementation::AttemptLedger = serde_json::from_slice(&bytes)?;
    let mut val = serde_json::to_value(&ledger)?;
    let obj = val
        .pointer_mut(&format!("/attempts/{attempt_id}"))
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("missing attempt entry in ledger")?;
    let candidate = kiln_core::types::ExternalRef::new("git", "commit", sha)
        .map_err(|err| format!("candidate ref: {err:?}"))?;
    obj.insert("candidate".into(), serde_json::to_value(candidate)?);
    obj.insert("verification".into(), serde_json::to_value(verification)?);
    obj.insert(
        "verification_outcome".into(),
        serde_json::to_value(kiln_core::implementation::VerificationOutcome::Verified)?,
    );
    obj.insert("publication".into(), serde_json::to_value(pub_rec)?);
    ledger = serde_json::from_value(val)?;
    conn.execute(
        "UPDATE implementation_state SET bytes=?1 WHERE kind='attempts'",
        rusqlite::params![serde_json::to_vec(&ledger)?],
    )?;
    Ok(())
}

pub fn seed_verified_publication(
    impl_db: &std::path::Path,
    sha: &str,
    run_id: &str,
) -> super::super::TestResult {
    let enrollment = kiln_core::implementation::Enrollment {
        repositories: std::collections::BTreeSet::from(["onixresearch/kiln".to_owned()]),
        actors: std::collections::BTreeSet::from(["local:operator".to_owned()]),
    };
    let mut impl_store = kiln_implementer::Implementer::open_with_local_operator(
        impl_db,
        enrollment,
        "local:operator",
    )
    .map_err(|err| format!("open implementer: {err:?}"))?;
    let verification_profile = kiln_core::types::ContentId::from_blake3_hex("9".repeat(64))
        .map_err(|err| format!("verification profile: {err:?}"))?;
    let work = build_work(verification_profile)?;
    impl_store
        .admit(&work, None)
        .map_err(|err| format!("admit work: {err:?}"))?;
    let attempt = impl_store
        .claim_next(1, 60_000)
        .map_err(|err| format!("claim next: {err:?}"))?
        .ok_or("expected claimed attempt")?;
    let refs = AttemptRefs {
        handoff_id: kiln_core::types::ContentId::from_blake3_hex("2".repeat(64))
            .map_err(|err| format!("handoff id: {err:?}"))?,
        verification_id: kiln_core::types::ContentId::from_blake3_hex("3".repeat(64))
            .map_err(|err| format!("verification id: {err:?}"))?,
        candidate_ref: kiln_core::types::ExternalRef::new("git", "commit", sha)
            .map_err(|err| format!("candidate ref: {err:?}"))?,
        tree_ref: kiln_core::types::ExternalRef::new("git", "tree", &"d".repeat(40))
            .map_err(|err| format!("tree ref: {err:?}"))?,
        base_ref: kiln_core::types::ExternalRef::new("git", "commit", &"e".repeat(40))
            .map_err(|err| format!("base ref: {err:?}"))?,
    };
    let verification = build_verification(&attempt, &work, &refs, sha, run_id);
    let pub_rec = build_publication(&attempt, &work, refs)?;
    patch_attempt_rows(
        impl_db,
        attempt.identity.as_str(),
        sha,
        &verification,
        &pub_rec,
    )
}
