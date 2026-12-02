//! Profile validation and dedicated verification workflow constructor tests.

mod data;

fn assert_workflow_mutations_rejected(
    profile: &kiln_implementer::verification::VerificationProfile,
    project: &mut crate::profile::ProjectProfile,
    mut workflow: serde_json::Value,
) -> Result<(), String> {
    let mut missing = workflow.clone();
    missing
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("nodes missing")?
        .pop();
    project.workflow =
        serde_json::from_value(missing).map_err(crate::engine::verify::proof::debug_text)?;
    assert!(
        crate::engine::Engine::validate_implementation_verification_project(profile, project)
            .is_err()
    );

    let mut changed_kind = workflow.clone();
    *changed_kind
        .get_mut("nodes")
        .and_then(serde_json::Value::as_array_mut)
        .and_then(|nodes| nodes.get_mut(1))
        .and_then(|node| node.get_mut("kind"))
        .ok_or("node kind missing")? = serde_json::json!("unrelated");
    project.workflow =
        serde_json::from_value(changed_kind).map_err(crate::engine::verify::proof::debug_text)?;
    assert!(
        crate::engine::Engine::validate_implementation_verification_project(profile, project)
            .is_err()
    );

    workflow
        .get_mut("edges")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("edges missing")?
        .pop();
    project.workflow =
        serde_json::from_value(workflow).map_err(crate::engine::verify::proof::debug_text)?;
    assert!(
        crate::engine::Engine::validate_implementation_verification_project(profile, project)
            .is_err()
    );
    Ok(())
}

#[test]
fn native_profile_validator_requires_every_frozen_case_kind_prerequisite_and_cairn_marker()
-> Result<(), String> {
    let (_root, service, _source, _invoked) = super::harness::make_service()?;
    let profile = data::cairn_profile()?;
    let mut project = service
        .profile
        .projects
        .first()
        .ok_or("fixture project missing")?
        .clone();
    assert!(
        crate::engine::Engine::validate_implementation_verification_project(&profile, &project)
            .is_err()
    );
    let mut workflow = serde_json::to_value(&project.workflow)
        .map_err(crate::engine::verify::proof::debug_text)?;
    let native = crate::engine::verify::proof::NATIVE_CHECK;
    let rows = [
        ("job", "test"),
        ("dependent", "lint"),
        (native, "cairn-agent-completion-v2"),
    ];
    let nodes = rows
        .into_iter()
        .map(|(id, kind)| {
            let op = crate::engine::Engine::implementation_verification_operation(&profile, id)?;
            Ok(serde_json::json!({
                "id": id,
                "kind": kind,
                "effect_class": "test",
                "adapter_kind": "local",
                "operation_identity": op.as_str()
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    *workflow.get_mut("nodes").ok_or("nodes missing")? = serde_json::Value::Array(nodes);
    *workflow.get_mut("edges").ok_or("edges missing")? = serde_json::json!([
        { "source": "job", "target": "dependent" },
        { "source": "job", "target": native },
        { "source": "dependent", "target": native }
    ]);
    project.workflow =
        serde_json::from_value(workflow).map_err(crate::engine::verify::proof::debug_text)?;
    assert!(
        crate::engine::Engine::validate_implementation_verification_project(&profile, &project)
            .is_err()
    );
    project
        .workflow
        .nodes
        .sort_by(|left, right| left.id.cmp(&right.id));
    project.workflow.edges.sort_by(|left, right| {
        left.source
            .cmp(&right.source)
            .then_with(|| left.target.cmp(&right.target))
    });
    let sorted = serde_json::to_value(&project.workflow)
        .map_err(crate::engine::verify::proof::debug_text)?;
    assert!(
        crate::engine::Engine::validate_implementation_verification_project(&profile, &project)
            .is_ok()
    );
    assert_workflow_mutations_rejected(&profile, &mut project, sorted)
}

fn assert_constructor_refusals(
    existing: crate::profile::ServiceProfile,
    template: crate::profile::ServiceProfile,
    frozen: &kiln_implementer::verification::VerificationProfile,
) -> Result<(), String> {
    // A check kind the pinned workflow contract does not admit is refused.
    assert!(
        crate::engine::Engine::construct_implementation_verification_service(
            template.clone(),
            &data::frozen_profile("lint")?,
            "fixture",
        )
        .is_err()
    );
    // An existing graph is never replaced or relabelled.
    let replaced = crate::engine::Engine::construct_implementation_verification_service(
        existing, frozen, "fixture",
    );
    assert!(replaced.is_err_and(|error| error.contains("refusing to replace")));
    assert!(
        crate::engine::Engine::construct_implementation_verification_service(
            template.clone(),
            frozen,
            "absent",
        )
        .is_err()
    );
    let mut drifted = frozen.clone();
    drifted.toolchain = super::harness::content('f')?;
    assert!(
        crate::engine::Engine::construct_implementation_verification_service(
            template.clone(),
            &drifted,
            "fixture",
        )
        .is_err()
    );
    let mut reserved = data::frozen_profile("build")?;
    let native = crate::engine::verify::proof::NATIVE_CHECK;
    for (index, check) in reserved.checks.iter_mut().enumerate() {
        if index == 0 {
            check.id = native.into();
        } else {
            check.prerequisites = vec![native.into()];
        }
    }
    reserved.toolchain = reserved.derived_toolchain_identity()?;
    reserved.environment_identity = reserved.derived_environment_identity()?;
    let collided = crate::engine::Engine::construct_implementation_verification_service(
        template, &reserved, "fixture",
    );
    assert!(collided.is_err_and(|error| error.contains("reserved native marker")));
    Ok(())
}

// r[verify kiln.implementation.verification_graph_cli] r[verify kiln.implementation.verification_graph_cli.scenario.constructed] r[verify kiln.implementation.verification_graph_cli.scenario.refused]
#[test]
fn dedicated_graph_constructor_builds_every_frozen_check_and_refuses_existing_graphs()
-> Result<(), String> {
    let (_root, service, _source, _invoked) = super::harness::make_service()?;
    let existing = service.profile.clone();
    let mut template = existing.clone();
    let project = template
        .projects
        .first_mut()
        .ok_or("fixture project missing")?;
    project.workflow.nodes.clear();
    project.workflow.edges.clear();
    let frozen = data::frozen_profile("build")?;
    let built = crate::engine::Engine::construct_implementation_verification_service(
        template.clone(),
        &frozen,
        "fixture",
    )?;
    let project = built.projects.first().ok_or("built project missing")?;
    let ids: Vec<&str> = project
        .workflow
        .nodes
        .iter()
        .map(|node| node.id.as_str())
        .collect();
    assert_eq!(ids, vec!["dependent", "job"]);
    assert_eq!(project.workflow.edges.len(), 1);
    assert!(
        crate::engine::Engine::validate_implementation_verification_project(&frozen, project)
            .is_ok()
    );
    // Every other service field is preserved.
    assert_eq!(built.service_id, template.service_id);
    assert_eq!(built.bounds.max_runs, template.bounds.max_runs);
    assert_constructor_refusals(existing, template, &frozen)
}
