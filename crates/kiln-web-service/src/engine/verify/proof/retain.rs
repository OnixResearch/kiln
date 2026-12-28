//! Canonical run-record assembly and artifact publication for verified runs.

pub(super) struct RunAssembly {
    pub(super) source: kiln_ci_core::source::SourceResolution,
    pub(super) pipeline: kiln_types::ContentId,
    pub(super) plan: kiln_ci_core::workflow::WorkflowEffectPlan,
    pub(super) observed: super::ingest::wire::ObservedPlan,
    pub(super) error_code: Option<String>,
    pub(super) independent_receipt: Option<kiln_types::ContentId>,
}

pub(super) fn store_or_match_existing(
    service: &mut crate::engine::Engine,
    ctx: &super::ingest::ExecutionContext,
    executed: &kiln_implementer::verification::VerificationRun,
    assembly: RunAssembly,
    checks: (&[kiln_review_core::change_review::CiCheck], Option<Vec<u8>>),
) -> Result<(), String> {
    if let Some(existing) = service.state.runs.get(&ctx.run_id) {
        if existing.plan != assembly.plan
            || existing.observation.as_ref() != Some(&assembly.observed.observation)
        {
            return Err("canonical verification replay substituted execution evidence".into());
        }
        return Ok(());
    }
    if service.state.runs.len() >= service.profile.bounds.max_runs {
        return Err("canonical run retention exceeded".into());
    }
    let now = crate::engine::host_time_ms()?;
    let provenance = build_provenance(service, ctx, executed, &assembly)?;
    let execution = assembly.observed.execution.clone();
    let is_unknown = assembly.observed.is_unknown;
    let outcome = assembly.observed.outcome;
    let mut record = build_run_record(service, ctx, assembly, provenance, now)?;
    persist_check_artifacts(
        service,
        &mut record,
        executed,
        (&execution, ctx.handoff.candidate.native_id.as_str()),
        (checks.0, checks.1, now),
    )?;
    record.apply(kiln_ci_core::domain::Command::StartRun {
        run_id: kiln_types::RunId::new(ctx.run_id.clone()).map_err(super::debug_text)?,
        attempt_id: record.plan.attempt_id.clone(),
        provider_profile: record.plan.provider_profile.clone(),
        effect_id: record.plan.effect_id.clone(),
    })?;
    if is_unknown {
        record.mark_unknown()?;
    } else {
        record.complete(outcome, Some(execution))?;
    }
    service.state.runs.insert(ctx.run_id.clone(), record);
    service.persist()
}

fn build_provenance(
    service: &crate::engine::Engine,
    ctx: &super::ingest::ExecutionContext,
    executed: &kiln_implementer::verification::VerificationRun,
    assembly: &RunAssembly,
) -> Result<super::Provenance, String> {
    let observation_identity = crate::engine::identity(&assembly.observed.observation)?;
    let binding = super::provenance_binding(&super::BindingInput {
        service: &service.profile.service_id,
        alias: &ctx.work.repository,
        root: &executed.authority().repository_root,
        handoff: &ctx.handoff,
        subject: executed.subject_hash(),
        observation: &observation_identity,
        receipt: assembly.independent_receipt.as_ref(),
    })?;
    Ok(super::Provenance {
        service_id: service.profile.service_id.clone(),
        repository_alias: ctx.work.repository.clone(),
        acquisition_root: executed.authority().repository_root.clone(),
        handoff: ctx.handoff.clone(),
        subject_hash: executed.subject_hash().into(),
        observation_identity,
        independent_receipt: assembly.independent_receipt.clone(),
        binding,
    })
}

fn build_run_record(
    service: &crate::engine::Engine,
    ctx: &super::ingest::ExecutionContext,
    assembly: RunAssembly,
    provenance: super::Provenance,
    now: u64,
) -> Result<crate::engine::model::RunRecord, String> {
    let is_unknown = assembly.observed.is_unknown;
    Ok(crate::engine::model::RunRecord {
        id: ctx.run_id.clone(),
        ordinal: service
            .state
            .version
            .checked_add(1)
            .ok_or("canonical ordinal overflow")?,
        project_id: ctx.project.id.clone(),
        pipeline_identity: assembly.pipeline,
        source: assembly.source,
        requested_reference: None,
        requested_pull_request: None,
        requested_trigger: None,
        plan: assembly.plan,
        events: vec![],
        event_recorded_at_ms: vec![],
        phase: if is_unknown { "unknown" } else { "terminal" }.into(),
        observation: Some(assembly.observed.observation),
        error_code: assembly.error_code,
        superseded_by: None,
        superseded_revision: None,
        artifacts: vec![],
        logs: vec![],
        created_at_ms: Some(now),
        started_at_ms: None,
        completed_at_ms: (!is_unknown).then_some(now),
        parent_run_id: None,
        auto_retry: None,
        selected_nodes: vec![],
        node_timing: std::collections::BTreeMap::new(),
        reports: vec![],
        step_telemetry: vec![],
        dirty_snapshot: None,
        affected: None,
        scope: crate::monorepo::run_scope(&ctx.project)?,
        untrusted: None,
        state: super::empty_domain_state(),
        implementation_verification: Some(provenance),
        preview_build: None,
        runbook: None,
        fanout_run_id: None,
    })
}

fn persist_check_artifacts(
    service: &mut crate::engine::Engine,
    record: &mut crate::engine::model::RunRecord,
    executed: &kiln_implementer::verification::VerificationRun,
    binding: (&kiln_types::ExternalRef, &str),
    items: (
        &[kiln_review_core::change_review::CiCheck],
        Option<Vec<u8>>,
        u64,
    ),
) -> Result<(), String> {
    let mut total_bytes = service
        .state
        .runs
        .values()
        .flat_map(|run| &run.artifacts)
        .try_fold(0_usize, |sum, artifact| sum.checked_add(artifact.bytes))
        .ok_or("artifact total overflow")?;
    let mut run_bytes = 0_usize;
    let (checks, mut native_unmet, now) = items;
    for check in checks {
        let bytes = load_check_bytes(
            executed,
            check,
            &mut native_unmet,
            service.profile.bounds.max_artifact_bytes,
        )?;
        let digest = blake3::hash(&bytes).to_hex().to_string();
        if check.artifact_digest.as_deref() != Some(digest.as_str()) {
            return Err("canonical retained check artifact substituted".into());
        }
        run_bytes = run_bytes
            .checked_add(bytes.len())
            .ok_or("run artifact byte overflow")?;
        total_bytes = total_bytes
            .checked_add(bytes.len())
            .ok_or("total artifact byte overflow")?;
        let bounds = &service.profile.bounds;
        if record.artifacts.len() >= bounds.max_artifacts
            || record.reports.len() >= bounds.max_artifacts
            || bytes.len() > bounds.max_artifact_bytes
            || run_bytes > bounds.max_run_artifact_bytes
            || total_bytes > bounds.max_total_artifact_bytes
        {
            return Err("canonical verification artifact retention exceeded".into());
        }
        publish_check_artifact(service, record, (check, &bytes, &digest), binding, now)?;
    }
    Ok(())
}

fn load_check_bytes(
    executed: &kiln_implementer::verification::VerificationRun,
    check: &kiln_review_core::change_review::CiCheck,
    native_unmet: &mut Option<Vec<u8>>,
    max_artifact_bytes: usize,
) -> Result<Vec<u8>, String> {
    if check.name != super::NATIVE_CHECK {
        return executed.check_artifact(&check.name);
    }
    match native_unmet.take() {
        Some(bytes) => Ok(bytes),
        None => super::ingest::read_material(
            &executed
                .evidence_directory()
                .join("cairn-completion-material.json"),
            max_artifact_bytes,
        ),
    }
}

fn publish_check_artifact(
    service: &mut crate::engine::Engine,
    record: &mut crate::engine::model::RunRecord,
    payload: (&kiln_review_core::change_review::CiCheck, &[u8], &str),
    binding: (&kiln_types::ExternalRef, &str),
    now: u64,
) -> Result<(), String> {
    let (check, bytes, digest) = payload;
    let (execution, source_revision) = binding;
    let name = format!("{}-verification.json", check.name);
    let artifact_id = crate::engine::identity(&(
        "kiln.web-artifact.v1",
        &record.id,
        &record.plan.attempt_id,
        execution,
        &check.name,
        &name,
        digest,
    ))?
    .as_str()
    .to_owned();
    if let Err(error) = crate::engine::model::store::publish_retained(
        &service.profile.state_directory.join("artifacts"),
        &artifact_id,
        bytes,
    ) {
        service.storage_failed = true;
        return Err(error);
    }
    let artifact = crate::engine::model::ArtifactView {
        id: artifact_id.clone(),
        name: name.clone(),
        node_id: check.name.clone(),
        attempt_id: record.plan.attempt_id.clone(),
        bytes: bytes.len(),
        blake3: crate::reports::Blake3Hex::parse(digest)?,
        download_path: format!("/api/runs/{}/artifacts/{artifact_id}", record.id),
    };
    record.artifacts.push(artifact.clone());
    record.reports.push(crate::engine::model::ReportRecord {
        id: artifact_id,
        name,
        node_id: check.name.clone(),
        attempt_id: record.plan.attempt_id.clone(),
        source_revision: source_revision.to_owned(),
        execution: execution.clone(),
        kind: crate::reports::ReportKind::Provenance,
        artifact: Some(artifact),
        report: None,
        unavailable: None,
        recorded_at_ms: now,
    });
    Ok(())
}
