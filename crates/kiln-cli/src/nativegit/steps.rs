pub(crate) fn dispatch_branch_effect(
    mode: kiln_implementer::native_publication::NativeGitDispatch,
    plan: &kiln_impl_core::NativeGitPlan,
    remote: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    git: (
        &git2::Repository,
        &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
    ),
) -> Result<Option<kiln_impl_core::NativeGitObservation>, String> {
    if mode != kiln_implementer::native_publication::NativeGitDispatch::FirstDispatch {
        return Ok(Some(super::support::read_ref_observation(
            super::support::RefObservationTarget::Branch,
            git.0,
            remote,
            plan,
            git.1,
        )?));
    }
    let remote_target = kiln_adapter_git::native_publication::read_remote_ref(
        git.0,
        remote,
        &plan.remote_identity,
        &plan.target_ref,
        git.1,
    )
    .map_err(super::support::text)?;
    let expected_old = git2::Oid::from_str(plan.expected_old_target.native_id.as_str())
        .map_err(super::support::text)?;
    if remote_target != Some(expected_old) {
        return Ok(Some(kiln_impl_core::NativeGitObservation::Rejected {
            operation: plan.branch_operation.clone(),
            code: "target_advanced".into(),
            reason: "remote target advanced before candidate branch publication".into(),
        }));
    }
    let candidate_oid =
        git2::Oid::from_str(plan.candidate.native_id.as_str()).map_err(super::support::text)?;
    let result = kiln_adapter_git::native_publication::push_exact_ref(
        git.0,
        remote,
        &plan.remote_identity,
        candidate_oid,
        &plan.branch_ref,
        git2::Oid::ZERO_SHA1,
        git.1,
    )
    .map_err(super::support::text)?;
    Ok(Some(super::support::branch_observation(plan, result)))
}

pub(crate) fn dispatch_target_effect(
    mode: kiln_implementer::native_publication::NativeGitDispatch,
    plan: &kiln_impl_core::NativeGitPlan,
    remote: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    git: (
        &git2::Repository,
        &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
    ),
) -> Result<Option<kiln_impl_core::NativeGitObservation>, String> {
    if let Some(blocked) = super::support::branch_guard_observation(git.0, remote, plan, git.1)? {
        return Ok(Some(blocked));
    }
    if mode != kiln_implementer::native_publication::NativeGitDispatch::FirstDispatch {
        return Ok(Some(super::support::read_ref_observation(
            super::support::RefObservationTarget::Target,
            git.0,
            remote,
            plan,
            git.1,
        )?));
    }
    let candidate_oid =
        git2::Oid::from_str(plan.candidate.native_id.as_str()).map_err(super::support::text)?;
    let expected_old = git2::Oid::from_str(plan.expected_old_target.native_id.as_str())
        .map_err(super::support::text)?;
    let result = kiln_adapter_git::native_publication::push_exact_ref(
        git.0,
        remote,
        &plan.remote_identity,
        candidate_oid,
        &plan.target_ref,
        expected_old,
        git.1,
    )
    .map_err(super::support::text)?;
    if let Some(blocked) = super::support::branch_guard_observation(git.0, remote, plan, git.1)? {
        return Ok(Some(blocked));
    }
    Ok(Some(super::support::target_observation(plan, result)))
}

pub(crate) fn verify_final_refs(
    repository: &git2::Repository,
    remote: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    integration: &mut kiln_implementer::native_publication::NativeGitEffectReservation,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
) -> Result<Option<kiln_impl_core::NativeGitReceipt>, String> {
    let is_branch_exact = matches!(
        super::support::read_ref_observation(
            super::support::RefObservationTarget::Branch,
            repository,
            remote,
            &integration.plan,
            credential,
        )?,
        kiln_impl_core::NativeGitObservation::Branch {
            ref remote,
            ref branch_ref,
            ref commit,
        } if remote == &integration.plan.remote_identity
            && branch_ref == &integration.plan.branch_ref
            && commit == &integration.plan.candidate,
    );
    let is_target_exact = matches!(
        super::support::read_ref_observation(
            super::support::RefObservationTarget::Target,
            repository,
            remote,
            &integration.plan,
            credential,
        )?,
        kiln_impl_core::NativeGitObservation::Target {
            ref remote,
            ref target_ref,
            ref resulting,
            ..
        } if remote == &integration.plan.remote_identity
            && target_ref == &integration.plan.target_ref
            && resulting == &integration.plan.candidate,
    );
    let receipt = if is_branch_exact && is_target_exact {
        integration.receipt.clone()
    } else {
        None
    };
    if receipt.is_none() {
        integration.receipt = None;
    }
    Ok(receipt)
}
