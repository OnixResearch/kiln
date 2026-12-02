//! Provenance, check-report, and stored-record revalidation for independent runs.

pub(super) fn check_provenance(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    let Some(provenance) = &run.implementation_verification else {
        return if run.is_independent_verification() {
            Err("independent verification provenance is absent".into())
        } else {
            Ok(())
        };
    };
    let observation = run
        .observation
        .as_ref()
        .ok_or("verification observation missing")?;
    let has_matching_tree = matches!(
        &run.source.native_facts,
        kiln_core::source::SourceNativeFacts::Git(facts)
            if facts.native_tree == provenance.handoff.tree
    );
    if !run.is_independent_verification()
        || provenance.repository_alias != provenance.handoff.repository
        || run.source.repository != native_repository_reference(&provenance.acquisition_root)?
        || run.source.exact_revision != provenance.handoff.candidate
        || !has_matching_tree
        || provenance.observation_identity != crate::engine::identity(&observation)?
        || (run.outcome() == kiln_core::domain::Outcome::Success
            && provenance.independent_receipt.is_none())
        || !matches!(run.phase.as_str(), "terminal" | "unknown")
    {
        return Err("canonical verification repository/receipt/source binding differs".into());
    }
    check_binding_and_identity(run, provenance)?;
    check_reports(run)
}

fn check_binding_and_identity(
    run: &crate::engine::model::RunRecord,
    provenance: &super::Provenance,
) -> Result<(), String> {
    let expected = super::provenance_binding(&super::BindingInput {
        service: &provenance.service_id,
        alias: &provenance.repository_alias,
        root: &provenance.acquisition_root,
        handoff: &provenance.handoff,
        subject: &provenance.subject_hash,
        observation: &provenance.observation_identity,
        receipt: provenance.independent_receipt.as_ref(),
    })?;
    let run_identity = crate::engine::identity(&(
        "kiln.implementation.canonical-verification.v1",
        &provenance.service_id,
        &run.project_id,
        &provenance.handoff,
        &provenance.handoff.verification_profile,
    ))?;
    if provenance.binding != expected
        || run.id != format!("web-verification-{}", run_identity.as_str())
        || run.plan.idempotency_key != run_identity
        || provenance.subject_hash.len() != 64
        || !provenance
            .subject_hash
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err("canonical verification durable provenance was substituted".into());
    }
    Ok(())
}

pub(super) fn check_reports(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    let provenance = run
        .implementation_verification
        .as_ref()
        .ok_or("independent verification provenance is absent")?;
    if run.reports.iter().any(|report| {
        !run.plan
            .nodes
            .iter()
            .any(|node| node.id.as_str() == report.node_id)
    }) {
        return Err("canonical verification report names an unknown check".into());
    }
    for node in &run.plan.nodes {
        check_node_report(run, provenance, node)?;
    }
    Ok(())
}

fn check_node_report(
    run: &crate::engine::model::RunRecord,
    provenance: &super::Provenance,
    node: &kiln_core::workflow::WorkflowNode,
) -> Result<(), String> {
    let observed = run
        .observation
        .as_ref()
        .and_then(|observation| {
            observation
                .nodes
                .iter()
                .find(|observed| observed.node_id == node.id)
        })
        .ok_or("verification node observation missing")?;
    let mut reports = run
        .reports
        .iter()
        .filter(|report| report.node_id == node.id.as_str());
    let Some(report) = reports.next() else {
        if run.outcome() == kiln_core::domain::Outcome::Unknown
            && observed.state == kiln_core::workflow::WorkflowNodeState::Unknown
            && !observed.terminal
            && !observed.successful
            && observed.receipt.is_none()
        {
            return Ok(());
        }
        return Err("canonical verification node evidence missing".into());
    };
    if reports.next().is_some() {
        return Err("canonical verification node evidence duplicated".into());
    }
    let artifact = report
        .artifact
        .as_ref()
        .ok_or("verification report artifact missing")?;
    check_report_artifact_linkage(run, observed, report, artifact, node)?;
    let operation = crate::engine::identity(&(
        "kiln.independent-verification.operation.v1",
        &provenance.handoff.verification_profile,
        node.id.as_str(),
    ))?;
    if node.operation_identity != operation {
        return Err("stored verification operation identity differs".into());
    }
    Ok(())
}

fn check_report_artifact_linkage(
    run: &crate::engine::model::RunRecord,
    observed: &kiln_core::workflow::WorkflowNodeObservation,
    report: &crate::engine::model::ReportRecord,
    artifact: &crate::engine::model::ArtifactView,
    node: &kiln_core::workflow::WorkflowNode,
) -> Result<(), String> {
    let has_matching_artifact = run.artifacts.iter().any(|retained| {
        retained.id == artifact.id
            && retained.name == artifact.name
            && retained.node_id == artifact.node_id
            && retained.attempt_id == artifact.attempt_id
            && retained.bytes == artifact.bytes
            && retained.blake3 == artifact.blake3
            && retained.download_path == artifact.download_path
    });
    if report.attempt_id != run.plan.attempt_id
        || report.kind != crate::reports::ReportKind::Provenance
        || report.report.is_some()
        || report.unavailable.is_some()
        || report.id != artifact.id
        || report.name != artifact.name
        || !has_matching_artifact
        || report.source_revision != run.source.exact_revision.native_id.as_str()
        || run
            .observation
            .as_ref()
            .is_none_or(|observation| report.execution != observation.execution)
        || artifact.node_id != node.id.as_str()
        || artifact.attempt_id != run.plan.attempt_id
        || observed
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.native_id.as_str() != artifact.blake3)
    {
        return Err("canonical verification check artifact/receipt linkage differs".into());
    }
    Ok(())
}

pub(super) fn check_stored(
    profile: &crate::profile::ServiceProfile,
    project: &crate::profile::ProjectProfile,
    run_id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    check_provenance(run)?;
    let provenance = run
        .implementation_verification
        .as_ref()
        .ok_or("independent verification provenance is absent")?;
    let pipeline = crate::engine::identity(&project.workflow)?;
    let source = kiln_core::workflow::WorkflowSourceContext {
        provider: kiln_core::types::Alias::new("git").map_err(super::debug_text)?,
        repository: run.source.repository.clone(),
        revision: kiln_core::types::ExternalRef::new(
            "git",
            "revision",
            run.source.exact_revision.native_id.as_str(),
        )
        .map_err(super::debug_text)?,
    };
    let mut expected = crate::engine::model::workflow_plan(
        project,
        &run.plan.idempotency_key,
        &pipeline,
        Some(source),
    )?;
    expected.provider_profile = kiln_core::types::ProviderProfileId::new(super::VERIFIER_PROVIDER)
        .map_err(super::debug_text)?;
    if profile.service_id != provenance.service_id
        || run.id != run_id
        || run.project_id != project.id
        || run.pipeline_identity != pipeline
        || run.parent_run_id.is_some()
        || !run.selected_nodes.is_empty()
        || run.preview_build.is_some()
        || run.scope != crate::monorepo::run_scope(project)?
        || run.untrusted.is_some()
        || run.plan != expected
    {
        return Err(
            "stored independent verification differs from the admitted project configuration"
                .into(),
        );
    }
    Ok(())
}

fn native_repository_reference(
    root: &std::path::Path,
) -> Result<kiln_core::types::ExternalRef, String> {
    // LocalGitAdapter identifies a repository with BLAKE3 of the canonical
    // UTF-8 path bytes, not the path itself or packed-Preserves encoding.
    let path = root.to_str().ok_or("non UTF8 verifier acquisition root")?;
    let id = kiln_codec::identity_from_bytes(path.as_bytes()).map_err(super::debug_text)?;
    kiln_core::types::ExternalRef::new("git", "repository", id.as_str()).map_err(super::debug_text)
}
