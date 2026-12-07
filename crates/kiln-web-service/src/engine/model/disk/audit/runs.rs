pub(crate) fn validate_restored(
    profile: &crate::profile::ServiceProfile,
    state: &mut crate::engine::model::DurableState,
) -> Result<(), String> {
    for run in state.runs.values_mut() {
        run.restore()?;
    }
    for (id, run) in &state.runs {
        validate_single_run(profile, state, id, run)?;
    }
    Ok(())
}

fn validate_single_run(
    profile: &crate::profile::ServiceProfile,
    state: &crate::engine::model::DurableState,
    id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    if run.preview_build.is_some() && run.implementation_verification.is_some()
        || run.implementation_verification.is_some() && !run.is_independent_verification()
    {
        return Err("stored engine execution mixes canonical provenance".into());
    }
    let project = profile
        .projects
        .iter()
        .find(|project| project.id == run.project_id)
        .ok_or("stored project missing")?;
    validate_run_linkage(profile, state, project, id, run)?;
    if (run.phase == "terminal") != run.outcome().is_terminal() {
        return Err("stored execution phase conflicts with outcome".into());
    }
    crate::engine::verify::gate::validate_stored(run)?;
    validate_run_phase(run)?;
    validate_retry_parent(state, project, run)?;
    validate_fanout_child(state, id, run)?;
    Ok(())
}

fn validate_run_linkage(
    profile: &crate::profile::ServiceProfile,
    state: &crate::engine::model::DurableState,
    project: &crate::profile::ProjectProfile,
    id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    if run.is_canonical_nix_build() {
        return crate::engine::verify::cr::validate_canonical_nix_build_record(
            profile,
            &state.runs,
            id,
            run,
        );
    }
    if run.is_independent_verification() {
        return crate::engine::verify::proof::validate_stored_record(profile, project, id, run);
    }
    let source = kiln_ci_core::workflow::WorkflowSourceContext {
        provider: kiln_types::Alias::new("git").map_err(|_| "git alias invalid")?,
        repository: run.source.repository.clone(),
        revision: kiln_types::ExternalRef::new(
            "git",
            "revision",
            run.source.exact_revision.native_id.as_str(),
        )
        .map_err(|_| "stored native revision invalid")?,
    };
    let expected_plan = crate::engine::model::selected_plan(
        crate::engine::model::workflow_plan(
            project,
            &run.plan.idempotency_key,
            &run.pipeline_identity,
            Some(source),
        )?,
        &run.selected_nodes,
    )?;
    if id != run.id
        || run.id != format!("web-run-{}", run.plan.idempotency_key.as_str())
        || run.pipeline_identity != crate::engine::identity(&project.workflow)?
        || run.plan != expected_plan
    {
        return Err("stored execution linkage conflicts with reviewed profile".into());
    }
    Ok(())
}

fn validate_run_phase(run: &crate::engine::model::RunRecord) -> Result<(), String> {
    let is_waiting =
        run.phase == "queued" || run.phase == crate::engine::verify::gate::AWAITING_APPROVAL;
    if !matches!(
        run.phase.as_str(),
        "queued"
            | crate::engine::verify::gate::AWAITING_APPROVAL
            | "dispatch_reserved"
            | "control_reserved"
            | "active"
            | "unknown"
            | "terminal"
    ) || (is_waiting
        && (run.observation.is_some()
            || run.outcome() != kiln_ci_core::domain::Outcome::Pending
            || !run.artifacts.is_empty()
            || !run.logs.is_empty()
            || !run.reports.is_empty()))
    {
        return Err("stored queue phase conflicts with execution".into());
    }
    Ok(())
}

fn validate_retry_parent(
    state: &crate::engine::model::DurableState,
    project: &crate::profile::ProjectProfile,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    let Some(parent_id) = &run.parent_run_id else {
        if !run.selected_nodes.is_empty() {
            return Err("stored retry selection has no parent".into());
        }
        return Ok(());
    };
    let parent = state
        .runs
        .get(parent_id)
        .ok_or("stored retry parent missing")?;
    if parent.ordinal >= run.ordinal
        || parent.project_id != run.project_id
        || !parent.outcome().is_terminal()
    {
        return Err("stored retry parent conflict".into());
    }
    if run.is_engine_owned_execution() || run.selected_nodes.is_empty() {
        return Ok(());
    }
    let observation = parent
        .observation
        .as_ref()
        .ok_or("stored failed retry observation missing")?;
    let mut selected: std::collections::BTreeSet<String> = observation
        .nodes
        .iter()
        .filter(|node| node.state == kiln_ci_core::workflow::WorkflowNodeState::Failed)
        .map(|node| node.node_id.as_str().into())
        .collect();
    if selected.is_empty()
        || observation
            .nodes
            .iter()
            .any(|node| node.state == kiln_ci_core::workflow::WorkflowNodeState::Unknown)
        || run.source != parent.source
    {
        return Err("stored failed retry source or outcome conflict".into());
    }
    for _ in 0..=project.workflow.edges.len() {
        let before = selected.len();
        for edge in &project.workflow.edges {
            if selected.contains(&edge.source) {
                selected.insert(edge.target.clone());
            }
        }
        if selected.len() == before {
            break;
        }
    }
    if selected.into_iter().collect::<Vec<_>>() != run.selected_nodes {
        return Err("stored retry selection conflict".into());
    }
    Ok(())
}

fn validate_fanout_child(
    state: &crate::engine::model::DurableState,
    id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<(), String> {
    if let Some(fanout_id) = &run.fanout_run_id {
        if run.runbook.is_none() {
            return Err("stored fanout child missing runbook binding".into());
        }
        let fanout = state
            .fanouts
            .get(fanout_id)
            .ok_or("stored fanout parent missing")?;
        if !fanout
            .children
            .iter()
            .any(|child| child.run_id.as_deref() == Some(id) && child.project_id == run.project_id)
        {
            return Err("stored fanout child linkage conflict".into());
        }
    }
    Ok(())
}
