//! Fixture RunRecord builder for canonical verification journal tests.

mod parts;

const FIXTURE_EVIDENCE: &[u8] = b"retained canonical observation fixture";

// This fixture exercises canonical journal/projection and effect isolation only;
// actual verifier execution is covered by kiln-implementer's real local fixtures.
pub(in crate::engine::verify::suite) fn make_record(
    service: &crate::engine::Engine,
    source: kiln_core::source::SourceResolution,
    outcome: kiln_core::domain::Outcome,
) -> Result<crate::engine::model::RunRecord, String> {
    let project = service
        .profile
        .projects
        .first()
        .ok_or("fixture project missing")?;
    let handoff = build_handoff(&source)?;
    let run_identity = crate::engine::identity(&(
        "kiln.implementation.canonical-verification.v1",
        &service.profile.service_id,
        &project.id,
        &handoff,
        &handoff.verification_profile,
    ))?;
    let pipeline = crate::engine::identity(&project.workflow)?;
    let plan = build_plan(project, &source, &run_identity, &pipeline)?;
    let execution = kiln_core::types::ExternalRef::new(
        "kiln",
        "independent-verification",
        run_identity.as_str(),
    )
    .map_err(crate::engine::verify::proof::debug_text)?;
    let artifact_hash = blake3::hash(FIXTURE_EVIDENCE).to_hex().to_string();
    let observation = parts::build_observation(
        &plan,
        &handoff.verification_profile,
        &execution,
        &artifact_hash,
        outcome,
    )?;
    let provenance = parts::build_provenance(service, project, handoff, &observation, outcome)?;
    let mut record = parts::build_run_record(
        (
            format!("web-verification-{}", run_identity.as_str()),
            project.id.clone(),
        ),
        (pipeline, source, plan),
        (observation, provenance),
        outcome,
    );
    parts::transition_record(&mut record, outcome, &execution)?;
    attach_evidence(service, &mut record, execution, artifact_hash)?;
    crate::engine::verify::proof::validate_record_provenance(&record)?;
    Ok(record)
}

fn build_handoff(
    source: &kiln_core::source::SourceResolution,
) -> Result<kiln_core::implementation::CandidateHandoff, String> {
    let tree = match &source.native_facts {
        kiln_core::source::SourceNativeFacts::Git(facts) => facts.native_tree.clone(),
        kiln_core::source::SourceNativeFacts::Jujutsu(_)
        | kiln_core::source::SourceNativeFacts::Pijul(_) => {
            return Err("fixture source must be git".into());
        }
    };
    Ok(kiln_core::implementation::CandidateHandoff {
        schema: kiln_core::implementation::CANDIDATE_HANDOFF_SCHEMA.into(),
        work_identity: super::harness::content('b')?,
        work_revision: 1,
        attempt_identity: super::harness::content('c')?,
        fence: 1,
        repository: "enrolled/repository".into(),
        base: Some(source.exact_revision.clone()),
        candidate: source.exact_revision.clone(),
        tree,
        changed_paths: vec!["source.txt".into()],
        acceptance_digest: super::harness::content('d')?,
        verification_profile: super::harness::content('a')?,
        toolchain: super::harness::content('e')?,
        environment: super::harness::content('f')?,
        evidence: vec![],
    })
}

fn build_plan(
    project: &crate::profile::ProjectProfile,
    source: &kiln_core::source::SourceResolution,
    run_identity: &kiln_core::types::ContentId,
    pipeline: &kiln_core::types::ContentId,
) -> Result<kiln_core::workflow::WorkflowEffectPlan, String> {
    let source_context = kiln_core::workflow::WorkflowSourceContext {
        provider: kiln_core::types::Alias::new("git")
            .map_err(crate::engine::verify::proof::debug_text)?,
        repository: source.repository.clone(),
        revision: kiln_core::types::ExternalRef::new(
            "git",
            "revision",
            source.exact_revision.native_id.as_str(),
        )
        .map_err(crate::engine::verify::proof::debug_text)?,
    };
    let mut plan =
        crate::engine::model::workflow_plan(project, run_identity, pipeline, Some(source_context))?;
    plan.provider_profile =
        kiln_core::types::ProviderProfileId::new(crate::engine::verify::proof::VERIFIER_PROVIDER)
            .map_err(crate::engine::verify::proof::debug_text)?;
    Ok(plan)
}

fn attach_evidence(
    service: &crate::engine::Engine,
    record: &mut crate::engine::model::RunRecord,
    execution: kiln_core::types::ExternalRef,
    artifact_hash: String,
) -> Result<(), String> {
    let artifact_id = crate::engine::identity(&(
        "kiln.web-artifact.v1",
        &record.id,
        &record.plan.attempt_id,
        &execution,
        "job",
        "job-verification.json",
        &artifact_hash,
    ))?;
    crate::engine::model::store::publish_retained(
        &service.profile.state_directory.join("artifacts"),
        artifact_id.as_str(),
        FIXTURE_EVIDENCE,
    )?;
    let artifact = crate::engine::model::ArtifactView {
        id: artifact_id.as_str().into(),
        name: "job-verification.json".into(),
        node_id: "job".into(),
        attempt_id: record.plan.attempt_id.clone(),
        bytes: FIXTURE_EVIDENCE.len(),
        blake3: artifact_hash,
        download_path: format!("/api/runs/{}/artifacts/{}", record.id, artifact_id.as_str()),
    };
    record.artifacts.push(artifact.clone());
    record.reports.push(crate::engine::model::ReportRecord {
        id: artifact_id.as_str().into(),
        name: artifact.name.clone(),
        node_id: "job".into(),
        attempt_id: record.plan.attempt_id.clone(),
        source_revision: record.source.exact_revision.native_id.as_str().into(),
        execution,
        kind: crate::reports::ReportKind::Provenance,
        artifact: Some(artifact),
        report: None,
        unavailable: None,
        recorded_at_ms: 0,
    });
    Ok(())
}
