fn build_attempt_binding(
    actual: &kiln_core::implementation::ImplementationAttempt,
    worker_profile: String,
    model: String,
    route_identity: &str,
) -> kiln_core::inventory::AttemptBinding {
    let local_source = "scripted-local-fixture".to_owned();
    kiln_core::inventory::AttemptBinding {
        work_version: actual.work_identity.as_str().to_owned(),
        attempt: actual.identity.as_str().to_owned(),
        fence: actual.fence,
        worker: kiln_core::inventory::FactRef {
            source: local_source.clone(),
            id: worker_profile,
        },
        execution_grant: kiln_core::inventory::FactRef {
            source: local_source.clone(),
            id: actual.identity.as_str().to_owned(),
        },
        model_services: vec![kiln_core::inventory::FactRef {
            source: local_source.clone(),
            id: model,
        }],
        request_admissions: vec![kiln_core::inventory::FactRef {
            source: local_source,
            id: route_identity.to_owned(),
        }],
    }
}

pub(super) fn attach_plan_and_reserve(
    owner: &mut kiln_implementer::Implementer,
    flags: &std::collections::BTreeMap<String, String>,
    ctx: (
        &kiln_core::implementation::ImplementationWork,
        &kiln_core::implementation::ImplementationAttempt,
        &kiln_core::types::ContentId,
        &str,
    ),
    request: &mut serde_json::Value,
    projected: Option<kiln_core::projection::materialization::ProjectedWorkspaceRoute>,
) -> Result<serde_json::Value, String> {
    let (work, actual, policy, route_identity) = ctx;
    let mut plan: kiln_core::implementation::ImplementationDispatchPlan =
        super::read_json(&super::required(flags, "--dispatch-plan-template")?)?;
    validate_plan_template(&plan, work, actual, projected.as_ref())?;
    let (worker_profile, model) = extract_profile_and_model(request, &plan)?;
    let requirements = build_work_needs(actual, policy, &plan, &worker_profile)?;
    let native_profile = kiln_core::types::ContentId::from_blake3_hex(worker_profile.clone())
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let refs = build_attempt_binding(actual, worker_profile, model, route_identity);
    plan.execution = Some(kiln_core::implementation::DispatchExecutionBindings {
        requirements: requirements.clone(),
        attempt: refs,
        native_request_profile: Some(native_profile),
    });
    let plan_identity = kiln_core::implementation::admit_dispatch_plan(work, actual, &plan)
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let seed = request
        .as_object_mut()
        .ok_or("prepared request is not an object")?;
    seed.insert(
        "dispatch_plan".into(),
        serde_json::Value::String(plan_identity.as_str().to_owned()),
    );
    seed.insert(
        "admitted_envelope".into(),
        serde_json::Value::String(String::new()),
    );
    owner.attach_work_needs(&requirements)?;
    let retained = owner
        .work_needs(&actual.work_identity, policy)?
        .ok_or("native work needs attachment not retained")?;
    if retained != requirements {
        return Err("dispatch work needs differs from retained native attachment".into());
    }
    super::slot::reserve_local_fixture(owner, actual, &plan, kiln_web_service::host::wall_ms())?;
    let now = kiln_web_service::host::wall_ms();
    let observations: Vec<kiln_core::fair_admission::EligibilityInput> = owner
        .admission_snapshot()?
        .eligibility
        .into_values()
        .filter(|i| i.valid_until_ms >= now)
        .collect();
    let mut binding = serde_json::json!({
        "schema": "kiln.scripted-execution-binding.v2",
        "scope": "synthetic-local-only",
        "dispatch_plan": plan,
        "dispatch_plan_identity": plan_identity,
        "admission_observations": observations,
        "worker_seed": request
    });
    if let (Some(route), Some(fields)) = (projected, binding.as_object_mut()) {
        fields.insert(
            "projected_workspace_route".into(),
            serde_json::to_value(route).map_err(|e| e.to_string())?,
        );
    }
    Ok(binding)
}

fn validate_plan_template(
    plan: &kiln_core::implementation::ImplementationDispatchPlan,
    work: &kiln_core::implementation::ImplementationWork,
    actual: &kiln_core::implementation::ImplementationAttempt,
    projected: Option<&kiln_core::projection::materialization::ProjectedWorkspaceRoute>,
) -> Result<(), String> {
    let is_paths_invalid = match projected {
        Some(route) => {
            plan.permitted_paths != work.permitted_paths
                || plan.workspace.projection.as_ref() != Some(&route.pin)
                || plan.workspace.identity != route.pin.overlay
                || route.verify_permitted(&plan.permitted_paths).is_err()
        }
        None => plan.permitted_paths != vec!["src/scripted_model_result.txt".to_owned()],
    };
    if plan.schema != kiln_core::implementation::DISPATCH_PLAN_SCHEMA
        || plan.work_identity != actual.work_identity
        || plan.work_revision != actual.work_revision
        || plan.attempt_identity != actual.identity
        || plan.fence != actual.fence
        || plan.repository != work.repository
        || plan.base != work.base
        || plan.provider_profile.as_str() != "scripted-local-omp"
        || is_paths_invalid
        || plan.permitted_effects != std::collections::BTreeSet::from(["write_source".to_owned()])
        || plan.permitted_effects != work.permitted_effects
        || plan.deadline_minutes != 2
        || plan.invocation_budget != 4
        || plan.token_budget != 4096
        || plan.workspace.network
        || plan.workspace.credentials
    {
        return Err("dispatch template differs from exact scripted local work/profile/workspace/budget contract".into());
    }
    Ok(())
}

fn extract_profile_and_model(
    request: &serde_json::Value,
    plan: &kiln_core::implementation::ImplementationDispatchPlan,
) -> Result<(String, String), String> {
    let envelope = request
        .get("envelope")
        .and_then(serde_json::Value::as_object)
        .ok_or("request envelope missing")?;
    if kiln_adapter_lattice::request_network::request_network(request) != Some(false)
        || envelope
            .get("workspace_id")
            .and_then(serde_json::Value::as_str)
            != Some(plan.workspace.identity.as_str())
    {
        return Err("prepared request differs from immutable dispatch workspace/network".into());
    }
    let worker_profile = envelope
        .get("worker_profile")
        .and_then(serde_json::Value::as_str)
        .ok_or("prepared worker profile missing")?
        .to_owned();
    let model = request
        .pointer("/omp/model")
        .and_then(serde_json::Value::as_str)
        .ok_or("prepared request model declaration missing")?;
    if model != "lattice/scripted-v1" {
        return Err("prepared request is not the reviewed scripted local model".into());
    }
    Ok((worker_profile, model.to_owned()))
}

fn build_work_needs(
    actual: &kiln_core::implementation::ImplementationAttempt,
    policy: &kiln_core::types::ContentId,
    plan: &kiln_core::implementation::ImplementationDispatchPlan,
    worker_profile: &str,
) -> Result<kiln_core::inventory::WorkNeedsAttachment, String> {
    kiln_core::inventory::WorkNeedsAttachment::new(
        actual.work_identity.clone(),
        actual.work_revision,
        policy.clone(),
        kiln_core::inventory::WorkNeeds {
            work_version: actual.work_identity.as_str().to_owned(),
            task_family: "scripted_implementation".into(),
            output_contract: plan.expected_output.as_str().to_owned(),
            definition: kiln_core::inventory::FactRef {
                source: "scripted-local-fixture".into(),
                id: "implementation-contract".into(),
            },
            profile_revision: worker_profile.to_owned(),
            policy_ref: policy.as_str().to_owned(),
            harness: "omp".into(),
            tools: vec!["write".into()],
            sandbox: "isolated_snapshot".into(),
            execution_backend: "native_lattice_local".into(),
            model_backend: "scripted_local".into(),
            context_tokens: 4096,
            execution_resources: vec![kiln_core::inventory::ResourceRequirement {
                unit: "worker_requests".into(),
                amount: 1,
            }],
            modalities: vec!["text".into()],
            model_artifact: None,
            qualification_subject: "scripted-local-only".into(),
            qualification_corpus: "qualification-disposable".into(),
            qualification_protocol: "scripted-local-omp-v1".into(),
        },
    )
    .map_err(str::to_string)
}
