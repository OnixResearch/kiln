pub(super) fn encode_plan(
    plan: &super::ImplementationDispatchPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    super::super::push_str(&mut bytes, super::DISPATCH_PLAN_SCHEMA)?;
    super::super::push_str(&mut bytes, plan.work_identity.as_str())?;
    bytes.extend_from_slice(&plan.work_revision.to_be_bytes());
    super::super::push_str(&mut bytes, plan.attempt_identity.as_str())?;
    bytes.extend_from_slice(&plan.fence.to_be_bytes());
    super::super::push_str(&mut bytes, &plan.repository)?;
    super::super::push_external(&mut bytes, plan.base.as_ref())?;
    super::super::push_str(&mut bytes, plan.workspace.identity.as_str())?;
    super::super::push_str(&mut bytes, plan.workspace.isolation.label())?;
    bytes.push(u8::from(plan.workspace.network));
    bytes.push(u8::from(plan.workspace.credentials));
    super::super::push_str(&mut bytes, plan.provider_profile.as_str())?;
    let mut paths: alloc::vec::Vec<&str> = plan
        .permitted_paths
        .iter()
        .map(alloc::string::String::as_str)
        .collect();
    paths.sort_unstable();
    for path in paths {
        super::super::push_str(&mut bytes, path)?;
    }
    for effect in &plan.permitted_effects {
        super::super::push_str(&mut bytes, effect)?;
    }
    super::super::push_str(&mut bytes, plan.expected_output.as_str())?;
    bytes.push(u8::from(plan.controls.cancel));
    bytes.push(u8::from(plan.controls.pause));
    bytes.push(u8::from(plan.controls.resume));
    bytes.extend_from_slice(&plan.deadline_minutes.to_be_bytes());
    bytes.extend_from_slice(&plan.token_budget.to_be_bytes());
    bytes.extend_from_slice(&plan.invocation_budget.to_be_bytes());
    bytes.push(u8::from(plan.execution.is_some()));
    if let Some(execution) = &plan.execution {
        encode_execution(&mut bytes, execution)?;
    }
    // Appended only when present, so a plan without a pin keeps its identity.
    if let Some(pin) = &plan.workspace.projection {
        encode_projection(&mut bytes, pin)?;
    }
    crate::content_identity(&bytes)
}

fn encode_execution(
    bytes: &mut impl core::iter::Extend<u8>,
    execution: &super::DispatchExecutionBindings,
) -> crate::types::CoreResult<()> {
    super::super::push_str(
        bytes,
        if execution.native_request_profile.is_some() {
            "kiln.implementation-execution-bindings.v3"
        } else {
            "kiln.implementation-execution-bindings.v2"
        },
    )?;
    let requirements = execution.requirements.identity().map_err(|_| {
        super::check::refusal(
            "implementation_dispatch_requirements",
            "dispatch.execution",
            "requirements identity is invalid",
        )
    })?;
    super::super::push_str(bytes, requirements.as_str())?;
    let binding = &execution.attempt;
    for reference in core::iter::once(&binding.worker)
        .chain(core::iter::once(&binding.execution_grant))
        .chain(binding.model_services.iter())
        .chain(binding.request_admissions.iter())
    {
        super::super::push_str(bytes, &reference.source)?;
        super::super::push_str(bytes, &reference.id)?;
    }
    bytes.extend((binding.model_services.len() as u64).to_be_bytes());
    bytes.extend((binding.request_admissions.len() as u64).to_be_bytes());
    if let Some(profile) = &execution.native_request_profile {
        super::super::push_str(bytes, profile.as_str())?;
    }
    Ok(())
}

fn encode_projection(
    bytes: &mut impl core::iter::Extend<u8>,
    pin: &kiln_ci_core::workspace_pin::WorkspacePin,
) -> crate::types::CoreResult<()> {
    super::super::push_str(bytes, kiln_ci_core::workspace_pin::WORKSPACE_PIN_SCHEMA)?;
    for identity in [
        &pin.repository,
        &pin.definition,
        &pin.manifest,
        &pin.profile,
        &pin.input,
        &pin.overlay,
    ] {
        super::super::push_str(bytes, identity.as_str())?;
    }
    super::super::push_str(bytes, pin.source.provider_namespace.as_str())?;
    super::super::push_str(bytes, pin.source.native_kind.as_str())?;
    super::super::push_str(bytes, pin.source.native_id.as_str())?;
    Ok(())
}
