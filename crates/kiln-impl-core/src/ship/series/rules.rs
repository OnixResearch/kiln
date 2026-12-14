//! Route resolution, layer verification and stack plan admission rules.

use alloc::string::ToString;

/// Resolve the route before any effect: a host without stacked pull requests
/// keeps single pull-request publication, and Origin is refused.
// r[impl kiln.implementation.stack.scenario.route]
pub fn resolve_route(
    requested: super::model::PublicationRoute,
    host_supports_stacks: bool,
) -> crate::types::CoreResult<super::model::PublicationRoute> {
    match requested {
        super::model::PublicationRoute::PullRequest => {
            Ok(super::model::PublicationRoute::PullRequest)
        }
        super::model::PublicationRoute::GithubStack if host_supports_stacks => {
            Ok(super::model::PublicationRoute::GithubStack)
        }
        super::model::PublicationRoute::GithubStack => {
            Ok(super::model::PublicationRoute::PullRequest)
        }
        super::model::PublicationRoute::OriginStack => Err(super::order::refusal(
            "implementation_stack_destination_unsupported",
            "stack.route",
            "Origin stacks need a separately admitted Origin collaboration adapter",
        )),
    }
}

/// Admit one lower layer's verification under the same CI rules as #46.
pub fn admit_layer_verification(
    work: &crate::ImplementationWork,
    attempt: &crate::ImplementationAttempt,
    handoff: &crate::CandidateHandoff,
    layer: &super::model::LayerVerification,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let handoff_identity = crate::admit_candidate_handoff(work, attempt, handoff)?;
    let is_below_top = usize::try_from(layer.position)
        .is_ok_and(|position| (1..super::model::MAX_STACK_LAYERS).contains(&position));
    if layer.schema != super::model::LAYER_VERIFICATION_SCHEMA
        || layer.handoff != handoff_identity
        || layer.work_identity != handoff.work_identity
        || layer.work_revision != handoff.work_revision
        || layer.attempt != handoff.attempt_identity
        || layer.fence != handoff.fence
        || !is_below_top
        || layer.verification_profile != work.verification_profile
        || layer.candidate == handoff.candidate
        || layer.candidate == layer.parent
        || !super::order::is_git_ref(&layer.candidate, "commit")
        || !super::order::is_git_ref(&layer.tree, "tree")
        || !super::order::is_git_ref(&layer.parent, "commit")
    {
        return Err(super::order::refusal(
            "implementation_stack_layer_verification",
            "stack.layer_verification",
            "layer verification does not bind an exact lower layer of the verified attempt",
        ));
    }
    let checks = crate::runner::verdict::admit_verification_run(
        work,
        layer.candidate.native_id.as_str(),
        &layer.run,
    )?;
    let mut bytes = alloc::vec::Vec::new();
    crate::push_str(&mut bytes, super::model::LAYER_VERIFICATION_SCHEMA)?;
    for value in [
        layer.handoff.as_str(),
        layer.work_identity.as_str(),
        layer.attempt.as_str(),
        layer.verification_profile.as_str(),
    ] {
        crate::push_str(&mut bytes, value)?;
    }
    bytes.extend_from_slice(&layer.work_revision.to_be_bytes());
    bytes.extend_from_slice(&layer.fence.to_be_bytes());
    bytes.extend_from_slice(&layer.position.to_be_bytes());
    for reference in [&layer.candidate, &layer.tree, &layer.parent] {
        crate::ship::release::push_external(&mut bytes, reference)?;
    }
    crate::runner::verdict::push_run(&mut bytes, &layer.run, &checks)?;
    crate::content_identity(&bytes)
}

/// Deterministic branch of one layer; the layers of one stack share a prefix.
#[must_use]
pub fn layer_branch(
    work: &crate::types::ContentId,
    attempt: &crate::types::ContentId,
    position: u32,
) -> alloc::string::String {
    let mut hash = blake3::Hasher::new();
    hash.update(super::model::BRANCH_DOMAIN);
    hash.update(work.as_str().as_bytes());
    hash.update(attempt.as_str().as_bytes());
    alloc::format!("kiln/stack-{}-{position}", hash.finalize().to_hex())
}

/// Admit a stack plan for an exactly verified attempt: every layer, its
/// verification, parent and branch chain, and the verified top.
// r[impl kiln.implementation.stack.scenario.plan]
pub fn admit_stack_plan(
    input: super::model::StackPlanInput<'_>,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let handoff_identity =
        crate::admit_candidate_handoff(input.work, input.attempt, input.handoff)?;
    let verification_identity = crate::admit_candidate_verification(
        input.work,
        input.attempt,
        input.handoff,
        input.verification,
    )?;
    let work_identity = input.work.identity()?;
    if !plan_header_matches(
        &input,
        &work_identity,
        &handoff_identity,
        &verification_identity,
    ) {
        return Err(super::order::refusal(
            "implementation_stack_binding",
            "stack.plan",
            "stack plan does not bind the exact verified attempt",
        ));
    }
    for (index, layer) in input.plan.layers.iter().enumerate() {
        validate_plan_layer(&input, &work_identity, &verification_identity, index, layer)?;
    }
    stack_identity(input.plan)
}

fn plan_header_matches(
    input: &super::model::StackPlanInput<'_>,
    work_identity: &crate::types::ContentId,
    handoff_identity: &crate::types::ContentId,
    verification_identity: &crate::types::ContentId,
) -> bool {
    let count = input.plan.layers.len();
    input.attempt.phase == crate::AttemptPhase::Verified
        && input.attempt.handoff.as_ref() == Some(input.handoff)
        && input.attempt.candidate.as_ref() == Some(&input.handoff.candidate)
        && input.attempt.verification.as_ref() == Some(input.verification)
        && input.plan.schema == super::model::STACK_SCHEMA
        && input.plan.work_identity == *work_identity
        && input.plan.work_revision == input.work.revision
        && input.plan.attempt == input.attempt.identity
        && input.plan.fence == input.attempt.fence
        && input.plan.handoff == *handoff_identity
        && input.plan.verification == *verification_identity
        && input.plan.repository == input.work.repository
        && crate::ship::release::github_repository(&input.plan.repository)
        && Some(&input.plan.base) == input.handoff.base.as_ref()
        && crate::ship::release::bounded_branch(&input.plan.trunk_branch)
        && matches!(
            input.work.terminal_policy,
            crate::TerminalPolicy::VerifiedPullRequest | crate::TerminalPolicy::VerifiedIntegrated
        )
        && (super::model::MIN_STACK_LAYERS..=super::model::MAX_STACK_LAYERS).contains(&count)
        && count.checked_sub(1) == Some(input.layer_verifications.len())
}

fn validate_plan_layer(
    input: &super::model::StackPlanInput<'_>,
    work_identity: &crate::types::ContentId,
    verification_identity: &crate::types::ContentId,
    index: usize,
    layer: &super::model::StackLayerPlan,
) -> crate::types::CoreResult<()> {
    let count = input.plan.layers.len();
    let next_index = index
        .checked_add(1)
        .ok_or_else(super::order::layer_refusal)?;
    let position = u32::try_from(next_index).map_err(|_| super::order::layer_refusal())?;
    let (parent, base_branch) = match index
        .checked_sub(1)
        .and_then(|below| input.plan.layers.get(below))
    {
        None => (&input.plan.base, &input.plan.trunk_branch),
        Some(below) => (&below.candidate, &below.branch),
    };
    let is_verified = if next_index == count {
        layer.candidate == input.handoff.candidate
            && layer.tree == input.handoff.tree
            && layer.verification == *verification_identity
    } else {
        input
            .layer_verifications
            .get(index)
            .is_some_and(|evidence| {
                evidence.position == position
                    && evidence.candidate == layer.candidate
                    && evidence.tree == layer.tree
                    && evidence.parent == layer.parent
                    && admit_layer_verification(input.work, input.attempt, input.handoff, evidence)
                        .ok()
                        .as_ref()
                        == Some(&layer.verification)
            })
    };
    if layer.position != position
        || &layer.parent != parent
        || &layer.base_branch != base_branch
        || layer.branch != layer_branch(work_identity, &input.attempt.identity, position)
        || !super::order::is_git_ref(&layer.candidate, "commit")
        || !super::order::is_git_ref(&layer.tree, "tree")
        || input
            .plan
            .layers
            .iter()
            .take(index)
            .any(|other| other.candidate == layer.candidate)
        || !is_verified
        || !crate::ship::release::bounded(&layer.title, crate::ship::release::MAX_TITLE_BYTES)
        || !crate::ship::release::bounded(&layer.body, crate::ship::release::MAX_BODY_BYTES)
    {
        return Err(super::order::layer_refusal());
    }
    Ok(())
}

/// Deterministic identity over every binding of a plan.
pub fn stack_identity(
    plan: &super::model::StackPlan,
) -> crate::types::CoreResult<crate::types::ContentId> {
    let mut bytes = alloc::vec::Vec::new();
    crate::push_str(&mut bytes, super::model::STACK_SCHEMA)?;
    for value in [
        plan.work_identity.as_str(),
        plan.attempt.as_str(),
        plan.handoff.as_str(),
        plan.verification.as_str(),
        plan.repository.as_str(),
        plan.trunk_branch.as_str(),
    ] {
        crate::push_str(&mut bytes, value)?;
    }
    bytes.extend_from_slice(&plan.work_revision.to_be_bytes());
    bytes.extend_from_slice(&plan.fence.to_be_bytes());
    crate::ship::release::push_external(&mut bytes, &plan.base)?;
    let count = u32::try_from(plan.layers.len()).map_err(|_| super::order::layer_refusal())?;
    bytes.extend_from_slice(&count.to_be_bytes());
    for layer in &plan.layers {
        bytes.extend_from_slice(&layer.position.to_be_bytes());
        for reference in [&layer.candidate, &layer.tree, &layer.parent] {
            crate::ship::release::push_external(&mut bytes, reference)?;
        }
        for value in [
            layer.verification.as_str(),
            layer.branch.as_str(),
            layer.base_branch.as_str(),
            layer.title.as_str(),
            layer.body.as_str(),
        ] {
            crate::push_str(&mut bytes, value)?;
        }
    }
    crate::content_identity(&bytes)
}

/// Single-layer views for publishing each layer's branch and pull request with
/// the existing #47 transport. They are views of an admitted stack plan and
/// are never admissible as single pull-request plans.
#[must_use]
pub fn layer_publication_plans(
    plan: &super::model::StackPlan,
) -> alloc::vec::Vec<crate::PublicationPlan> {
    plan.layers
        .iter()
        .map(|layer| crate::PublicationPlan {
            schema: crate::PUBLICATION_SCHEMA.to_string(),
            work_identity: plan.work_identity.clone(),
            work_revision: plan.work_revision,
            attempt: plan.attempt.clone(),
            fence: plan.fence,
            handoff: plan.handoff.clone(),
            verification: layer.verification.clone(),
            repository: plan.repository.clone(),
            base: layer.parent.clone(),
            base_branch: layer.base_branch.clone(),
            candidate: layer.candidate.clone(),
            tree: layer.tree.clone(),
            branch: layer.branch.clone(),
            title: layer.title.clone(),
            body: layer.body.clone(),
        })
        .collect()
}
