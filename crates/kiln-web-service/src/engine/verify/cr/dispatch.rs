//! Canonical native Nix build dispatch and reservation on Engine.

use kiln_provider_api::BuildPort;

struct CleanSource {
    source: kiln_ci_core::source::SourceResolution,
    candidate_id: kiln_types::CandidateId,
    project_id: String,
    config: crate::profile::CanonicalNixBuildProfile,
    source_context: Option<kiln_ci_core::workflow::WorkflowSourceContext>,
    bounds: kiln_ci_core::workflow::WorkflowBounds,
}

impl crate::engine::Engine {
    /// Run one explicitly configured native Nix build as a new canonical CI
    /// run. The caller selects only the already retained source run and
    /// idempotency key; the Nix profile and admitted BuildEffectPlan come from
    /// trusted service configuration and this method persists the intent before
    /// the provider is dispatched.
    pub fn run_canonical_nix_build(
        &mut self,
        source_run_id: &str,
        request_id: &str,
    ) -> Result<String, String> {
        if self.storage_failed || !crate::profile::identifier(request_id) {
            return Err("canonical_nix_build_unavailable_or_request_invalid".into());
        }
        let clean = load_clean_source(self, source_run_id)?;
        let build_profile = clean
            .config
            .profile
            .clone()
            .into_profile()
            .map_err(|failure| format!("canonical_nix_build_profile: {failure:?}"))?;
        let mut adapter = kiln_adapter_nix::NixBuildAdapter::new(
            build_profile,
            kiln_adapter_nix::BoundedNixBuildRuntime,
        )
        .map_err(|failure| format!("canonical_nix_build_adapter: {failure:?}"))?;
        adapter
            .preflight()
            .map_err(|failure| format!("canonical_nix_build_preflight: {failure:?}"))?;
        let source_context = clean
            .source_context
            .ok_or("canonical_nix_build_source_context_missing")?;
        let derived = super::spec::derive_build_plan(super::spec::PlanInput {
            service_id: &self.profile.service_id,
            project_id: &clean.project_id,
            source_run_id,
            request_id,
            config: &clean.config,
            source: &clean.source,
            candidate_id: &clean.candidate_id,
            source_context: Some(source_context),
            bounds: clean.bounds,
        })?;
        kiln_ci_core::workflow::validate_workflow_plan(&derived.workflow_plan)
            .map_err(|error| error.message)?;
        kiln_ci_core::build::validate_build_effect_plan(
            &derived.build_plan,
            clean.config.profile.limits.max_required_products,
        )
        .map_err(|diagnostic| diagnostic.code.to_string())?;
        if self.state.runs.contains_key(&derived.run_id) {
            return handle_existing_build(self, &derived, source_run_id, request_id);
        }
        reserve_build_run(
            self,
            &derived,
            (&clean.project_id, clean.source, &clean.config.node_id),
            (source_run_id, request_id),
        )?;
        run_adapter_and_admit(self, &mut adapter, &derived)?;
        Ok(derived.run_id)
    }
}

fn load_clean_source(
    service: &crate::engine::Engine,
    source_run_id: &str,
) -> Result<CleanSource, String> {
    let source_run = service
        .state
        .runs
        .get(source_run_id)
        .ok_or("canonical_nix_build_source_missing")?;
    if source_run.phase != "terminal"
        || source_run.outcome() != kiln_ci_core::domain::Outcome::Success
        || !source_run.selected_nodes.is_empty()
        || source_run.dirty_snapshot.is_some()
        || source_run.untrusted.is_some()
        || crate::engine::verify::proof::validate_record_provenance(source_run).is_err()
    {
        return Err("canonical_nix_build_source_not_clean_success".into());
    }
    let observation = source_run
        .observation
        .as_ref()
        .ok_or("canonical_nix_build_source_observation_missing")?;
    let project = service
        .profile
        .projects
        .iter()
        .find(|project| project.id == source_run.project_id)
        .ok_or("canonical_nix_build_project_missing")?;
    let config = project
        .canonical_nix_build
        .as_ref()
        .ok_or("canonical_nix_build_not_opted_in")?;
    if source_run.source.exact_revision.native_id.as_str() != config.source_revision {
        return Err("canonical_nix_build_source_revision_mismatch".into());
    }
    Ok(CleanSource {
        source: source_run.source.clone(),
        candidate_id: observation.candidate_id.clone(),
        project_id: project.id.clone(),
        config: config.clone(),
        source_context: source_run.plan.source.clone(),
        bounds: source_run.plan.bounds,
    })
}

fn handle_existing_build(
    service: &mut crate::engine::Engine,
    derived: &super::spec::DerivedBuild,
    source_run_id: &str,
    request_id: &str,
) -> Result<String, String> {
    let existing = service
        .state
        .runs
        .get(&derived.run_id)
        .ok_or("canonical_nix_build_record_missing")?;
    let evidence = existing
        .preview_build
        .as_ref()
        .ok_or("canonical_nix_build_run_conflict")?;
    if existing.plan != derived.workflow_plan
        || evidence.source_run_id != source_run_id
        || evidence.request_id != request_id
        || evidence.profile_identity != derived.profile_identity
        || evidence.plan != derived.build_plan
    {
        return Err("canonical_nix_build_replay_conflict".into());
    }
    if evidence.observation.is_some() {
        super::eval::finalize_canonical_nix_build(&mut service.state.runs, &derived.run_id)?;
        service.persist()?;
        let retained = service
            .state
            .runs
            .get(&derived.run_id)
            .ok_or("canonical_nix_build_record_missing")?;
        service.validate_canonical_nix_build_record(&derived.run_id, retained)?;
        return Ok(derived.run_id.clone());
    }
    let record = service
        .state
        .runs
        .get_mut(&derived.run_id)
        .ok_or("canonical_nix_build_record_missing")?;
    if !record.outcome().is_terminal() {
        record.error_code = Some("native_nix_build_outcome_unknown".into());
        record.phase = "unknown".into();
        record.mark_unknown()?;
        service.persist()?;
    }
    Err("canonical_nix_build_uncertain_reconcile_required".into())
}

fn reserve_build_run(
    service: &mut crate::engine::Engine,
    derived: &super::spec::DerivedBuild,
    meta: (&str, kiln_ci_core::source::SourceResolution, &str),
    keys: (&str, &str),
) -> Result<(), String> {
    if service.state.runs.len() >= service.profile.bounds.max_runs {
        return Err("canonical_run_retention_exceeded".into());
    }
    let ordinal = service
        .state
        .version
        .checked_add(1)
        .ok_or("canonical ordinal overflow")?;
    let now = crate::engine::host_time_ms()?;
    let mut record = super::eval::build_reserved_record(derived, ordinal, now, meta, keys);
    record.apply(kiln_ci_core::domain::Command::StartRun {
        run_id: kiln_types::RunId::new(derived.run_id.clone())
            .map_err(|error| error.message)?,
        attempt_id: derived.workflow_plan.attempt_id.clone(),
        provider_profile: derived.workflow_plan.provider_profile.clone(),
        effect_id: derived.workflow_plan.effect_id.clone(),
    })?;
    service.state.runs.insert(derived.run_id.clone(), record);
    service.persist()
}

fn run_adapter_and_admit(
    service: &mut crate::engine::Engine,
    adapter: &mut kiln_adapter_nix::NixBuildAdapter<kiln_adapter_nix::BoundedNixBuildRuntime>,
    derived: &super::spec::DerivedBuild,
) -> Result<(), String> {
    let build_observation = match adapter.dispatch(&derived.build_plan) {
        Ok(observation) => observation,
        Err(failure) => {
            mark_build_unknown(
                service,
                &derived.run_id,
                "native_nix_build_dispatch_unknown",
            )?;
            return Err(format!("canonical_nix_build_outcome_unknown: {failure:?}"));
        }
    };
    if let Err(diagnostic) =
        kiln_ci_core::build::admit_build_evaluation(&derived.build_plan, &build_observation)
    {
        let code = diagnostic.code.to_string();
        mark_build_unknown(service, &derived.run_id, &code)?;
        return Err(code);
    }
    let observation = super::eval::build_workflow_observation(
        &derived.workflow_plan,
        &derived.profile_identity,
        &build_observation,
    )?;
    kiln_ci_core::workflow::admit_workflow_observation(&derived.workflow_plan, &observation)
        .map_err(|error| error.message)?;
    {
        let record = service
            .state
            .runs
            .get_mut(&derived.run_id)
            .ok_or("canonical_nix_build_record_missing")?;
        record.observation = Some(observation);
        record
            .preview_build
            .as_mut()
            .ok_or("canonical_nix_build_intent_missing")?
            .observation = Some(build_observation);
    }
    service.persist()?;
    super::eval::finalize_canonical_nix_build(&mut service.state.runs, &derived.run_id)?;
    service.persist()
}

fn mark_build_unknown(
    service: &mut crate::engine::Engine,
    run_id: &str,
    error_code: &str,
) -> Result<(), String> {
    let record = service
        .state
        .runs
        .get_mut(run_id)
        .ok_or("canonical_nix_build_record_missing")?;
    record.error_code = Some(error_code.to_owned());
    record.phase = "unknown".into();
    record.mark_unknown()?;
    service.persist()
}
