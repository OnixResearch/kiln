/// Admit a plan against the exact work and attempt it names.
///
/// Returns the canonical plan identity. The plan is data only; admission does
/// not reserve or dispatch it.
// r[impl kiln.implementation.dispatch_plan]
pub fn admit_dispatch_plan(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    plan: &super::ImplementationDispatchPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    validate_binding_and_controls(work, attempt, plan)?;
    validate_workspace(work, plan)?;
    validate_bounds_and_scope(work, plan)?;
    if let Some(execution) = &plan.execution {
        validate_execution_bindings(plan, execution)?;
    }
    super::hash::encode_plan(plan)
}

fn validate_binding_and_controls(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    plan: &super::ImplementationDispatchPlan,
) -> crate::types::CoreResult<()> {
    if plan.schema != super::DISPATCH_PLAN_SCHEMA
        || plan.work_identity.validate().is_err()
        || plan.attempt_identity.validate().is_err()
        || plan.workspace.identity.validate().is_err()
        || plan.expected_output.validate().is_err()
        || plan.provider_profile.as_str().is_empty()
        || plan.provider_profile.as_str().chars().any(char::is_control)
        || plan.work_identity != work.identity()?
        || plan.work_revision != work.revision
        || plan.work_identity != attempt.work_identity
        || plan.work_revision != attempt.work_revision
        || plan.attempt_identity != attempt.identity
        || plan.fence != attempt.fence
        || plan.repository != work.repository
        || plan.base.is_none()
        || plan.base != work.base
        || plan.base != attempt.base
    {
        return Err(refusal(
            "implementation_dispatch_binding",
            "dispatch.plan",
            "dispatch plan does not bind the exact work and attempt",
        ));
    }
    if !plan.controls.cancel || plan.controls.pause || plan.controls.resume {
        return Err(refusal(
            "implementation_dispatch_controls",
            "dispatch.controls",
            "implementation dispatch admits cancellation only",
        ));
    }
    Ok(())
}

fn validate_workspace(
    work: &crate::ImplementationWork,
    plan: &super::ImplementationDispatchPlan,
) -> crate::types::CoreResult<()> {
    // r[impl kiln.fleet.transport.scenario.admission]
    // An interactive worktree must declare the machine's ambient network and
    // credentials, and is admitted only for the interactive profile on work
    // whose operator policy permits interactive agents. The interactive profile
    // is likewise refused in any other isolation, so it never runs a plan that
    // under-declares its ambient authority.
    let is_interactive_profile =
        plan.provider_profile.as_str() == super::INTERACTIVE_PROVIDER_PROFILE;
    let is_interactive_refused = match plan.workspace.isolation {
        super::WorkspaceIsolation::InteractiveWorktree => {
            !is_interactive_profile
                || !work
                    .permitted_effects
                    .contains(super::INTERACTIVE_AGENT_EFFECT)
                || !plan.workspace.network
                || !plan.workspace.credentials
        }
        super::WorkspaceIsolation::IsolatedSnapshot => is_interactive_profile,
    };
    if is_interactive_refused {
        return Err(refusal(
            "implementation_dispatch_workspace",
            "dispatch.workspace",
            "interactive worktrees require the herdr-interactive profile, work permitting interactive_agent, and declared network and credentials",
        ));
    }
    if plan.workspace.isolation == super::WorkspaceIsolation::IsolatedSnapshot
        && (plan.workspace.credentials
            || (plan.workspace.network
                && plan.execution.as_ref().is_none_or(|execution| {
                    execution.attempt.model_services.is_empty()
                        || execution.attempt.request_admissions.is_empty()
                })))
    {
        return Err(refusal(
            "implementation_dispatch_workspace",
            "dispatch.workspace",
            "network requires explicit model-service admissions; ambient credentials are refused",
        ));
    }
    // r[impl kiln.source.projection.materialization.scenario.pinned]
    if let Some(pin) = &plan.workspace.projection
        && (pin.validate().is_err()
            || pin.attempt != plan.attempt_identity
            || pin.fence != plan.fence
            || Some(&pin.source) != plan.base.as_ref()
            || pin.overlay != plan.workspace.identity)
    {
        return Err(refusal(
            "implementation_dispatch_projection",
            "dispatch.workspace.projection",
            "workspace pin does not bind this attempt, fence, base and overlay",
        ));
    }
    Ok(())
}

fn validate_bounds_and_scope(
    work: &crate::ImplementationWork,
    plan: &super::ImplementationDispatchPlan,
) -> crate::types::CoreResult<()> {
    if plan.deadline_minutes == 0
        || plan.deadline_minutes > work.budget.minutes_per_attempt
        || plan.token_budget == 0
        || plan.token_budget > super::MAX_DISPATCH_TOKENS
        || plan.invocation_budget == 0
        || plan.invocation_budget > super::MAX_DISPATCH_INVOCATIONS
        || plan.permitted_paths.len() > super::MAX_DISPATCH_PATHS
        || plan.permitted_effects.len() > super::MAX_DISPATCH_EFFECTS
        || plan.permitted_paths.is_empty()
        || plan.permitted_effects.is_empty()
    {
        return Err(refusal(
            "implementation_dispatch_bounds",
            "dispatch.bounds",
            "dispatch deadline or budgets are empty or exceed their bounds",
        ));
    }
    let admitted_paths: alloc::collections::BTreeSet<&str> = work
        .permitted_paths
        .iter()
        .map(alloc::string::String::as_str)
        .collect();
    let mut seen_paths = alloc::collections::BTreeSet::new();
    for path in &plan.permitted_paths {
        if !admitted_paths.contains(path.as_str()) || !seen_paths.insert(path.as_str()) {
            return Err(refusal(
                "implementation_dispatch_paths",
                "dispatch.permitted_paths",
                "dispatch paths are duplicated or not admitted by the work",
            ));
        }
    }
    for effect in &plan.permitted_effects {
        if !work.permitted_effects.contains(effect) {
            return Err(refusal(
                "implementation_dispatch_effects",
                "dispatch.permitted_effects",
                "dispatch effect is not admitted by the work",
            ));
        }
    }
    Ok(())
}

fn validate_execution_bindings(
    plan: &super::ImplementationDispatchPlan,
    execution: &super::DispatchExecutionBindings,
) -> crate::types::CoreResult<()> {
    if execution
        .native_request_profile
        .as_ref()
        .is_some_and(|profile| profile.validate().is_err())
    {
        return Err(refusal(
            "implementation_dispatch_request_profile",
            "dispatch.execution.native_request_profile",
            "native request profile is invalid",
        ));
    }
    execution
        .requirements
        .validate_for(
            &plan.work_identity,
            plan.work_revision,
            &execution.requirements.policy_identity,
        )
        .map_err(|_| {
            refusal(
                "implementation_dispatch_requirements",
                "dispatch.execution.requirements",
                "requirements do not bind the exact admitted work version",
            )
        })?;
    let binding = &execution.attempt;
    if binding.work_version != plan.work_identity.as_str()
        || binding.attempt != plan.attempt_identity.as_str()
        || binding.fence != plan.fence
        || binding.model_services.len() > crate::inventory::MAX_REQUIREMENTS
        || binding.request_admissions.len() > crate::inventory::MAX_REQUIREMENTS
    {
        return Err(refusal(
            "implementation_dispatch_execution",
            "dispatch.execution",
            "execution, model admission or worker references are crossed or unbounded",
        ));
    }
    let mut seen = alloc::collections::BTreeSet::new();
    for reference in core::iter::once(&binding.worker)
        .chain(core::iter::once(&binding.execution_grant))
        .chain(binding.model_services.iter())
        .chain(binding.request_admissions.iter())
    {
        if reference.source.is_empty()
            || reference.id.is_empty()
            || reference.source.len() > crate::inventory::MAX_PUBLIC_TEXT
            || reference.id.len() > crate::inventory::MAX_PUBLIC_TEXT
            || reference
                .source
                .chars()
                .chain(reference.id.chars())
                .any(char::is_control)
            || !seen.insert((reference.source.as_str(), reference.id.as_str()))
        {
            return Err(refusal(
                "implementation_dispatch_execution",
                "dispatch.execution",
                "provider references are malformed, duplicated or ambiguous",
            ));
        }
    }
    Ok(())
}

pub(super) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
