//! Pure workflow construction and reviewed-node admission for frozen profiles.

fn validate_frozen_profile(
    profile: &kiln_implementer::verification::VerificationProfile,
) -> Result<(), String> {
    if profile.schema != "kiln.verification-profile.v1"
        || profile.checks.is_empty()
        || profile.toolchain != profile.derived_toolchain_identity()?
        || profile.environment_identity != profile.derived_environment_identity()?
    {
        return Err("frozen verification profile/schema/cohort is inconsistent".into());
    }
    Ok(())
}

fn build_workflow_items(
    profile: &kiln_implementer::verification::VerificationProfile,
    bounds: kiln_ci_core::workflow::WorkflowBounds,
) -> Result<(Vec<serde_json::Value>, Vec<serde_json::Value>), String> {
    let node_count = profile.checks.len() + usize::from(profile.cairn.is_some());
    let edge_count = profile
        .checks
        .iter()
        .map(|check| check.prerequisites.len())
        .sum::<usize>()
        + if profile.cairn.is_some() {
            profile.checks.len()
        } else {
            0
        };
    if node_count > bounds.max_nodes || edge_count > bounds.max_edges {
        return Err("frozen verification workflow exceeds configured bounds".into());
    }
    let mut nodes = Vec::with_capacity(node_count);
    let mut edges = Vec::with_capacity(edge_count);
    for check in &profile.checks {
        if check.id == super::NATIVE_CHECK {
            return Err("frozen check collides with reserved native marker".into());
        }
        let op = crate::engine::Engine::implementation_verification_operation(profile, &check.id)?;
        nodes.push(serde_json::json!({
            "id": check.id,
            "kind": check.kind,
            "effect_class": "test",
            "adapter_kind": "local",
            "operation_identity": op.as_str(),
        }));
        for prerequisite in &check.prerequisites {
            edges.push(serde_json::json!({ "source": prerequisite, "target": check.id }));
        }
    }
    if profile.cairn.is_some() {
        let op = crate::engine::Engine::implementation_verification_operation(
            profile,
            super::NATIVE_CHECK,
        )?;
        nodes.push(serde_json::json!({
            "id": super::NATIVE_CHECK,
            "kind": "cairn-agent-completion-v2",
            "effect_class": "read",
            "adapter_kind": "local",
            "operation_identity": op.as_str(),
        }));
        for check in &profile.checks {
            edges.push(serde_json::json!({ "source": check.id, "target": super::NATIVE_CHECK }));
        }
    }
    Ok((nodes, edges))
}

fn apply_workflow_items(
    project: &mut crate::profile::ProjectProfile,
    nodes: Vec<serde_json::Value>,
    edges: Vec<serde_json::Value>,
) -> Result<(), String> {
    let mut workflow =
        serde_json::to_value(&project.workflow).map_err(|error| error.to_string())?;
    *workflow.get_mut("nodes").ok_or("workflow nodes missing")? = serde_json::Value::Array(nodes);
    *workflow.get_mut("edges").ok_or("workflow edges missing")? = serde_json::Value::Array(edges);
    project.workflow = serde_json::from_value(workflow).map_err(|error| error.to_string())?;
    project
        .workflow
        .nodes
        .sort_by(|left, right| left.id.cmp(&right.id));
    project.workflow.edges.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.target.cmp(&right.target))
    });
    Ok(())
}

impl crate::engine::Engine {
    /// Reviewed project nodes must bind these exact frozen operation identities.
    pub fn implementation_verification_operation(
        profile: &kiln_implementer::verification::VerificationProfile,
        check: &str,
    ) -> Result<kiln_types::ContentId, String> {
        crate::engine::identity(&(
            "kiln.independent-verification.operation.v1",
            profile.identity()?,
            check,
        ))
    }

    // r[impl kiln.implementation.verification_graph_cli]
    /// Construct the dedicated canonical CI graph for one frozen verification
    /// profile in an explicitly empty template project. Pure configuration: it
    /// never replaces an existing graph, executes a check or records evidence.
    pub fn construct_implementation_verification_service(
        mut service: crate::profile::ServiceProfile,
        verification: &kiln_implementer::verification::VerificationProfile,
        project_id: &str,
    ) -> Result<crate::profile::ServiceProfile, String> {
        validate_frozen_profile(verification)?;
        let project = service
            .projects
            .iter_mut()
            .find(|project| project.id == project_id)
            .ok_or("selected dedicated project is absent from template")?;
        // Never replace/relabel an existing CI graph with a passing subset. The
        // operator must explicitly supply a new dedicated construction template.
        if !project.workflow.nodes.is_empty() || !project.workflow.edges.is_empty() {
            return Err("refusing to replace an existing CI graph; selected dedicated template nodes/edges must be empty".into());
        }
        let (nodes, edges) = build_workflow_items(verification, project.workflow.bounds)?;
        apply_workflow_items(project, nodes, edges)?;
        Self::validate_implementation_verification_project(verification, project)?;
        service.admit()?;
        Ok(service)
    }

    /// Pure configuration admission, not check execution or candidate success.
    /// Used by the dedicated fixture constructor and the same all-check graph
    /// relation that canonical runtime ingestion enforces.
    pub fn validate_implementation_verification_project(
        profile: &kiln_implementer::verification::VerificationProfile,
        project: &crate::profile::ProjectProfile,
    ) -> Result<(), String> {
        let mut checks: Vec<kiln_review_core::change_review::CiCheck> = profile
            .checks
            .iter()
            .map(|check| kiln_review_core::change_review::CiCheck {
                name: check.id.clone(),
                kind: check.kind.clone(),
                outcome: "unknown".into(),
                artifact_digest: None,
            })
            .collect();
        if profile.cairn.is_some() {
            checks.push(kiln_review_core::change_review::CiCheck {
                name: super::NATIVE_CHECK.into(),
                kind: "cairn-agent-completion-v2".into(),
                outcome: "unknown".into(),
                artifact_digest: None,
            });
        }
        let pipeline = crate::engine::identity(&project.workflow)?;
        let plan =
            crate::engine::model::workflow_plan(project, &profile.identity()?, &pipeline, None)?;
        validate_reviewed_nodes(profile, &checks, &plan)
    }
}

pub(super) fn validate_reviewed_nodes(
    profile: &kiln_implementer::verification::VerificationProfile,
    checks: &[kiln_review_core::change_review::CiCheck],
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
) -> Result<(), String> {
    if checks.len() != plan.nodes.len() {
        return Err("reviewed CI workflow does not cover exact verification check set".into());
    }
    for node in &plan.nodes {
        let check = checks
            .iter()
            .find(|check| check.name == node.id.as_str())
            .ok_or("reviewed CI node is not an executed verification check")?;
        if node.kind.as_str() != check.kind
            || node.operation_identity
                != crate::engine::Engine::implementation_verification_operation(
                    profile,
                    &check.name,
                )?
        {
            return Err(
                "reviewed CI kind/operation differs from frozen independently executed profile"
                    .into(),
            );
        }
    }
    validate_reviewed_edges(profile, checks, plan)
}

fn validate_reviewed_edges(
    profile: &kiln_implementer::verification::VerificationProfile,
    checks: &[kiln_review_core::change_review::CiCheck],
    plan: &kiln_ci_core::workflow::WorkflowEffectPlan,
) -> Result<(), String> {
    let mut expected: std::collections::BTreeSet<(String, String)> = profile
        .checks
        .iter()
        .flat_map(|check| {
            check
                .prerequisites
                .iter()
                .map(move |parent| (parent.clone(), check.id.clone()))
        })
        .collect();
    if checks.iter().any(|check| check.name == super::NATIVE_CHECK) {
        expected.extend(
            profile
                .checks
                .iter()
                .map(|check| (check.id.clone(), super::NATIVE_CHECK.into())),
        );
    }
    let actual: std::collections::BTreeSet<(String, String)> = plan
        .edges
        .iter()
        .map(|edge| (edge.source.as_str().into(), edge.target.as_str().into()))
        .collect();
    if actual != expected {
        return Err("reviewed CI prerequisites differ from frozen verification profile".into());
    }
    Ok(())
}
