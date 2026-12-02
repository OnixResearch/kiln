pub(crate) fn validate(
    state: &crate::engine::model::DurableState,
    bounds: &crate::profile::ServiceBounds,
) -> Result<(), String> {
    super::super::snap::validate(state, bounds.max_runs)?;
    if state.runs.len() > bounds.max_runs
        || state.enrolled.len() > bounds.max_projects
        || state.requests.len() > bounds.max_requests
        || state.audit.len() > bounds.max_requests.saturating_mul(4).max(64)
        || state.fanouts.len() > kiln_core::implementation::MAX_FANOUT_RUNS
        || state.runbook_notifications.len() > bounds.max_requests.saturating_mul(4).max(256)
        || state.runs.values().any(|run| {
            run.events.len() > bounds.max_events_per_run
                || run.artifacts.len() > bounds.max_artifacts
        })
    {
        return Err("durable retention bound exceeded".into());
    }
    validate_notifications_and_fanouts(state)?;
    if state
        .access_policy_identity
        .as_deref()
        .is_some_and(|id| !super::super::fs::hex_identity(id))
    {
        return Err("stored access policy identity rejected".into());
    }
    let mut total = 0usize;
    for run in state.runs.values() {
        let run_bytes = validate_run_records(run, bounds)?;
        total = total
            .checked_add(run_bytes)
            .ok_or("artifact total counter overflow")?;
    }
    if total > bounds.max_total_artifact_bytes {
        return Err("artifact total retention exceeded".into());
    }
    Ok(())
}

fn validate_notifications_and_fanouts(
    state: &crate::engine::model::DurableState,
) -> Result<(), String> {
    for (id, delivery) in &state.runbook_notifications {
        if id != &delivery.id
            || !super::super::fs::hex_identity(&delivery.id)
            || !crate::profile::identifier(&delivery.registration_id)
            || !matches!(delivery.subject_kind.as_str(), "dispatch" | "fanout")
            || delivery.subject_id.is_empty()
            || delivery.subject_id.len() > 128
            || !crate::runbooks::valid_runbook_id(&delivery.runbook_id)
            || !matches!(
                delivery.status.as_str(),
                "reserved" | "delivered" | "ambiguous" | "rejected"
            )
        {
            return Err("stored runbook summary notification record invalid".into());
        }
    }
    for (id, fanout) in &state.fanouts {
        if id != &fanout.id {
            return Err("stored fanout identity mismatch".into());
        }
        fanout
            .validate()
            .map_err(|_| "stored fanout run rejected")?;
        for child in &fanout.children {
            if let Some(run_id) = &child.run_id {
                let run = state
                    .runs
                    .get(run_id)
                    .ok_or("stored fanout child run missing")?;
                if run.fanout_run_id.as_deref() != Some(fanout.id.as_str())
                    || run.project_id != child.project_id
                {
                    return Err("stored fanout child back-link conflict".into());
                }
            }
        }
    }
    Ok(())
}

fn validate_run_records(
    run: &crate::engine::model::RunRecord,
    bounds: &crate::profile::ServiceBounds,
) -> Result<usize, String> {
    crate::engine::model::media::logio::validate(run)?;
    crate::engine::api::rep::validate(run)?;
    if run.event_recorded_at_ms.len() > run.events.len()
        || run
            .node_timing
            .keys()
            .any(|id| !run.plan.nodes.iter().any(|node| node.id.as_str() == id))
    {
        return Err("stored observed timing linkage rejected".into());
    }
    let mut run_bytes = 0usize;
    let mut names = std::collections::BTreeSet::new();
    for artifact in &run.artifacts {
        if !super::super::fs::hex_identity(&artifact.id)
            || !super::super::fs::hex_identity(&artifact.blake3)
            || !crate::profile::identifier(&artifact.name)
            || matches!(artifact.name.as_str(), "." | "..")
            || artifact.attempt_id != run.plan.attempt_id
            || !run
                .plan
                .nodes
                .iter()
                .any(|node| node.id.as_str() == artifact.node_id)
            || !names.insert((&artifact.node_id, &artifact.name))
            || artifact.bytes > bounds.max_artifact_bytes
            || artifact.download_path != format!("/api/runs/{}/artifacts/{}", run.id, artifact.id)
        {
            return Err("durable artifact identity rejected".into());
        }
        let observation = run
            .observation
            .as_ref()
            .ok_or("stored artifact has no execution linkage")?;
        let expected = crate::engine::identity(&(
            "kiln.web-artifact.v1",
            &run.id,
            &artifact.attempt_id,
            &observation.execution,
            &artifact.node_id,
            &artifact.name,
            &artifact.blake3,
        ))?;
        if expected.as_str() != artifact.id {
            return Err("stored artifact content identity conflicts with execution linkage".into());
        }
        run_bytes = run_bytes
            .checked_add(artifact.bytes)
            .ok_or("artifact counter overflow")?;
    }
    if run_bytes > bounds.max_run_artifact_bytes {
        return Err("run artifact retention exceeded".into());
    }
    Ok(run_bytes)
}
