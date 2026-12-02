pub struct HandoffParams<'a> {
    pub work_verified: &'a kiln_core::implementation::ImplementationWork,
    pub work_verified_id: &'a kiln_core::types::ContentId,
    pub attempt1_id: &'a kiln_core::types::ContentId,
    pub fence1: u64,
    pub base_ref: &'a kiln_core::types::ExternalRef,
    pub cand_ref: &'a kiln_core::types::ExternalRef,
}

fn build_handoff(
    params: &HandoffParams<'_>,
    tree_ref: &kiln_core::types::ExternalRef,
) -> Result<kiln_core::implementation::CandidateHandoff, Box<dyn std::error::Error>> {
    let acc_digest = kiln_core::implementation::acceptance_digest(params.work_verified)
        .map_err(|error| std::io::Error::other(format!("{error:?}")))?;
    Ok(kiln_core::implementation::CandidateHandoff {
        schema: kiln_core::implementation::CANDIDATE_HANDOFF_SCHEMA.to_owned(),
        work_identity: params.work_verified_id.clone(),
        work_revision: 1,
        attempt_identity: params.attempt1_id.clone(),
        fence: params.fence1,
        repository: "onix/kiln".to_owned(),
        base: Some(params.base_ref.clone()),
        candidate: params.cand_ref.clone(),
        tree: tree_ref.clone(),
        changed_paths: vec!["crates/a.rs".into()],
        acceptance_digest: acc_digest,
        verification_profile: super::content_hash("9")?,
        toolchain: super::content_hash("7")?,
        environment: super::content_hash("8")?,
        evidence: vec![kiln_core::implementation::CandidateEvidence {
            identity: super::content_hash("4")?,
            kind: kiln_core::implementation::EvidenceKind::Check,
            outcome: kiln_core::implementation::EvidenceOutcome::Passed,
            reference: super::external_ref("kiln", "check", "unit")?,
        }],
    })
}

fn record_handoff_and_verification(
    implementer: &mut kiln_implementer::Implementer,
    params: &HandoffParams<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    let tree_ref = super::external_ref("git", "tree", &"3".repeat(40))?;
    let handoff = build_handoff(params, &tree_ref)?;
    let attempt = implementer
        .attempt(params.attempt1_id)?
        .ok_or("missing attempt1")?;
    let handoff_id = kiln_core::implementation::admit_candidate_handoff(
        params.work_verified,
        &attempt,
        &handoff,
    )
    .map_err(|error| std::io::Error::other(format!("{error:?}")))?;
    let _admitted = implementer.admit_candidate_handoff(
        params.work_verified,
        params.attempt1_id,
        params.fence1,
        1_300,
        &handoff,
    )?;
    implementer.begin_verification(params.attempt1_id, params.fence1, 1_400)?;
    let verification = kiln_core::implementation::CandidateVerification {
        schema: kiln_core::implementation::VERIFICATION_SCHEMA.to_owned(),
        handoff: handoff_id,
        work_identity: params.work_verified_id.clone(),
        work_revision: 1,
        attempt: params.attempt1_id.clone(),
        fence: params.fence1,
        candidate: params.cand_ref.clone(),
        tree: tree_ref,
        base: Some(params.base_ref.clone()),
        verification_profile: super::content_hash("9")?,
        run: kiln_core::change_review::CiFact {
            project: "kiln".into(),
            repository: "onix/kiln".into(),
            revision: "2".repeat(40),
            ordinal: 1,
            run_id: "run-verify-1".into(),
            terminal: true,
            success: true,
            full_run: true,
            clean: true,
            untrusted: None,
            scope_identity: None,
            checks: vec![kiln_core::change_review::CiCheck {
                name: "cargo-test".into(),
                kind: "test".into(),
                outcome: "pass".into(),
                artifact_digest: Some("f".repeat(64)),
            }],
        },
    };
    let _recorded = implementer.record_verification(
        params.work_verified,
        params.attempt1_id,
        params.fence1,
        1_500,
        &handoff,
        &verification,
    )?;
    Ok(())
}

pub fn verify_first_attempt(
    implementer: &mut kiln_implementer::Implementer,
    work_verified: &kiln_core::implementation::ImplementationWork,
    work_verified_id: &kiln_core::types::ContentId,
    base_ref: &kiln_core::types::ExternalRef,
    cand_ref: &kiln_core::types::ExternalRef,
) -> Result<(kiln_core::types::ContentId, u64), Box<dyn std::error::Error>> {
    let claim1 = implementer
        .claim_next(1_000, 60_000)?
        .ok_or("missing claim1")?;
    let attempt1_id = claim1.identity.clone();
    let fence1 = claim1.fence;
    let dispatch_plan_id = super::content_hash("7")?;
    let dispatch_provider = kiln_core::types::ProviderProfileId::new("lattice")
        .map_err(|error| std::io::Error::other(format!("{error:?}")))?;
    let _reserved = implementer.reserve_dispatch(
        &attempt1_id,
        fence1,
        1_050,
        &dispatch_plan_id,
        &dispatch_provider,
    )?;
    let wf_ref = super::external_ref("lattice", "workflow", "wf-1")?;
    implementer.start_execution(&attempt1_id, fence1, 1_100, &wf_ref)?;
    implementer.record_metrics(
        &attempt1_id,
        fence1,
        5_200,
        kiln_core::implementation::AttemptUsage {
            tokens: kiln_core::implementation::TokenObservation::Observed { tokens: 1_500 },
            auxiliary_calls: kiln_core::implementation::AuxiliaryCallObservation::Observed {
                calls: 3,
            },
            model_turns: kiln_core::implementation::ModelTurnObservation::Observed { turns: 6 },
        },
        Vec::new(),
    )?;
    record_handoff_and_verification(
        implementer,
        &HandoffParams {
            work_verified,
            work_verified_id,
            attempt1_id: &attempt1_id,
            fence1,
            base_ref,
            cand_ref,
        },
    )?;
    Ok((attempt1_id, fence1))
}
