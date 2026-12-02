const REPOSITORY_REF_FIELD_COUNT: usize = 4;
const MAX_ATTEMPT_ID_BYTES: usize = 256;

pub(super) fn admit_execution_binding(
    bound: &super::types::ExecutionBinding,
    node_id: &str,
) -> Result<(), String> {
    kiln_core::workflow::validate_workflow_plan(&bound.plan)
        .map_err(|_| "worker workflow plan invalid")?;
    kiln_core::source::validate_resolution(&bound.binding.source)
        .map_err(|_| "worker persisted source binding invalid")?;
    let source = bound
        .plan
        .source
        .as_ref()
        .ok_or("worker execution source missing")?;
    let execution = bound
        .execution
        .as_ref()
        .ok_or("worker native execution missing")?;
    execution
        .validate()
        .map_err(|_| "worker native execution invalid")?;
    if bound.phase != "active"
        || bound.cancel_requested
        || bound.outcome != kiln_core::domain::Outcome::Pending
        || execution.provider_namespace.as_str() != "lattice"
        || !crate::jobrunner::exec::cfg::component(&bound.binding.run_id)
        || !crate::jobrunner::exec::cfg::component(&bound.binding.project_id)
        || source.revision.provider_namespace
            != bound.binding.source.exact_revision.provider_namespace
        || source.revision.native_id != bound.binding.source.exact_revision.native_id
        || bound.binding.source.exact_revision.native_kind.as_str() != "commit"
        || source.repository != bound.binding.source.repository
        || !bound
            .plan
            .nodes
            .iter()
            .any(|node| node.id.as_str() == node_id)
    {
        return Err("worker active execution binding mismatch".into());
    }
    Ok(())
}

// r[impl kiln.web.remote_workers.source]
// r[impl kiln.web.remote_workers.source.scenario.denied]
pub fn admit_binding(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_core::source::SourceResolution,
    run: &super::types::RunBinding,
) -> Result<(), String> {
    if run
        .repository
        .as_object()
        .is_none_or(|fields| fields.len() != REPOSITORY_REF_FIELD_COUNT)
    {
        return Err("worker repository reference invalid".into());
    }
    let repository: kiln_core::types::ExternalRef =
        serde::Deserialize::deserialize(&run.repository)
            .map_err(|_| "worker repository reference invalid")?;
    repository
        .validate()
        .map_err(|_| "worker repository reference invalid")?;
    let execution: kiln_core::types::ExternalRef = serde::Deserialize::deserialize(&run.execution)
        .map_err(|_| "worker execution reference invalid")?;
    execution
        .validate()
        .map_err(|_| "worker execution reference invalid")?;
    validate_run_fields(profile, source, run, &repository, &execution)?;
    validate_run_nodes(profile, run)?;
    if let Some(runbook) = &run.runbook {
        validate_runbook_env(profile, source, runbook)?;
    }
    Ok(())
}

fn validate_run_fields(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_core::source::SourceResolution,
    run: &super::types::RunBinding,
    repository: &kiln_core::types::ExternalRef,
    execution: &kiln_core::types::ExternalRef,
) -> Result<(), String> {
    if !crate::jobrunner::exec::cfg::component(&run.id)
        || run.project_id != profile.project_id
        || repository.provider_namespace.as_str() != "git"
        || repository.native_kind.as_str() != "repository"
        || repository.native_id.as_str() != profile.source_repository
        || run.source_revision != source.exact_revision.native_id.as_str()
        || run.canonical_tree != source.canonical_tree.as_str()
        || run.attempt_id.is_empty()
        || run.attempt_id.len() > MAX_ATTEMPT_ID_BYTES
        || run.outcome != "Pending"
        || run.log_bounds.maximum_chunk_bytes == 0
        || run.log_bounds.maximum_total_bytes == 0
        || run.log_bounds.maximum_chunks == 0
        || run.log_bounds.maximum_chunk_bytes > run.log_bounds.maximum_total_bytes
        || execution.provider_namespace.as_str() != "lattice"
    {
        return Err("worker active run source or node binding mismatch".into());
    }
    Ok(())
}

fn validate_run_nodes(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    run: &super::types::RunBinding,
) -> Result<(), String> {
    if run.nodes.is_empty()
        || run
            .nodes
            .iter()
            .any(|node| !crate::jobrunner::exec::cfg::component(&node.id))
        || !run
            .nodes
            .iter()
            .any(|node| profile.steps.iter().any(|step| step.node_id == node.id))
        || run.nodes.iter().enumerate().any(|(index, node)| {
            run.nodes
                .iter()
                .take(index)
                .any(|prior| prior.id == node.id)
        })
    {
        return Err("worker active run source or node binding mismatch".into());
    }
    Ok(())
}

fn validate_runbook_env(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    source: &kiln_core::source::SourceResolution,
    runbook: &crate::runbooks::RunbookRunBinding,
) -> Result<(), String> {
    crate::runbooks::validate_stored_binding(runbook)?;
    if runbook
        .source_env
        .get("LATTICE_SOURCE_PROVIDER")
        .map(String::as_str)
        != Some("git")
        || runbook
            .source_env
            .get("LATTICE_SOURCE_REPOSITORY")
            .map(String::as_str)
            != Some(profile.source_repository.as_str())
        || runbook
            .source_env
            .get("LATTICE_SOURCE_REVISION")
            .map(String::as_str)
            != Some(source.exact_revision.native_id.as_str())
    {
        return Err("worker runbook source environment mismatch".into());
    }
    Ok(())
}

pub fn exact_binding(
    expected: &super::types::RunBinding,
    current: &super::types::RunBinding,
) -> Result<(), String> {
    if current.id != expected.id
        || current.attempt_id != expected.attempt_id
        || current.execution != expected.execution
        || current.source_revision != expected.source_revision
        || current.repository != expected.repository
        || current.canonical_tree != expected.canonical_tree
        || current.project_id != expected.project_id
        || current.log_bounds != expected.log_bounds
        || current.nodes != expected.nodes
        || current.project_root != expected.project_root
        || current.runbook != expected.runbook
        || current.outcome != "Pending"
    {
        return Err("worker attempt or execution became stale".into());
    }
    Ok(())
}
