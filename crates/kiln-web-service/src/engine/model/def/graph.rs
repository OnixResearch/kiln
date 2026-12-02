pub fn workflow_plan(
    project: &crate::profile::ProjectProfile,
    run: &kiln_core::types::ContentId,
    pipeline: &kiln_core::types::ContentId,
    source: Option<kiln_core::workflow::WorkflowSourceContext>,
) -> Result<kiln_core::workflow::WorkflowEffectPlan, String> {
    let config = &project.workflow;
    let result = (|| -> Result<_, kiln_core::types::Diagnostic> {
        Ok(kiln_core::workflow::WorkflowEffectPlan {
            effect_id: kiln_core::types::EffectId::new(format!("web-effect-{}", run.as_str()))?,
            attempt_id: kiln_core::types::AttemptId::new(format!("web-attempt-{}", run.as_str()))?,
            candidate_id: kiln_core::types::CandidateId::new(format!(
                "web-candidate-{}",
                run.as_str()
            ))?,
            pipeline_revision_id: kiln_core::types::PipelineRevisionId::new(format!(
                "web-pipeline-{}",
                pipeline.as_str()
            ))?,
            workflow_policy_id: kiln_core::types::PolicyId::new(config.policy_id.clone())?,
            provider_profile: kiln_core::types::ProviderProfileId::new(
                config.provider_profile_id.clone(),
            )?,
            idempotency_key: run.clone(),
            platform: kiln_core::types::Alias::new(config.platform.clone())?,
            source,
            nodes: config
                .nodes
                .iter()
                .map(|node| {
                    Ok(kiln_core::workflow::WorkflowNode {
                        id: kiln_core::types::Alias::new(node.id.clone())?,
                        kind: kiln_core::types::Alias::new(node.kind.clone())?,
                        effect_class: node.effect_class.into(),
                        adapter_kind: kiln_core::types::Alias::new(node.adapter_kind.clone())?,
                        operation_identity: kiln_core::types::ContentId::from_blake3_hex(
                            node.operation_identity.clone(),
                        )?,
                    })
                })
                .collect::<Result<_, kiln_core::types::Diagnostic>>()?,
            edges: config
                .edges
                .iter()
                .map(|edge| {
                    Ok(kiln_core::workflow::WorkflowEdge {
                        source: kiln_core::types::Alias::new(edge.source.clone())?,
                        target: kiln_core::types::Alias::new(edge.target.clone())?,
                    })
                })
                .collect::<Result<_, kiln_core::types::Diagnostic>>()?,
            controls: config.controls,
            bounds: config.bounds,
        })
    })();
    let plan = result.map_err(|_| "workflow identity rejected")?;
    kiln_core::workflow::validate_workflow_plan(&plan).map_err(|_| "workflow plan rejected")?;
    Ok(plan)
}

pub fn duration(start: Option<u64>, end: Option<u64>) -> Option<u64> {
    end?.checked_sub(start?)
}

pub(crate) fn selected_plan(
    mut plan: kiln_core::workflow::WorkflowEffectPlan,
    selected: &[String],
) -> Result<kiln_core::workflow::WorkflowEffectPlan, String> {
    if !selected.is_empty() {
        let ids: std::collections::BTreeSet<_> = selected.iter().map(String::as_str).collect();
        if ids.len() != selected.len()
            || ids
                .iter()
                .any(|id| !plan.nodes.iter().any(|node| node.id.as_str() == *id))
        {
            return Err("retry node selection rejected".into());
        }
        plan.nodes.retain(|node| ids.contains(node.id.as_str()));
        plan.edges.retain(|edge| {
            ids.contains(edge.source.as_str()) && ids.contains(edge.target.as_str())
        });
        kiln_core::workflow::validate_workflow_plan(&plan).map_err(|_| "retry graph rejected")?;
    }
    Ok(plan)
}
