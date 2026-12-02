const RESULT_SCHEMA: &str = "kiln.native-git-qualification-result.v1";

pub(crate) struct QualifyOptions<'a> {
    pub(crate) request: &'a std::path::Path,
    pub(crate) enrollment: &'a std::path::Path,
    pub(crate) service_profile: &'a std::path::Path,
    pub(crate) review_profile: &'a std::path::Path,
    pub(crate) should_execute: bool,
}

type QualificationRequest = kiln_implementer::native_publication::NativeGitQualificationRequest<
    kiln_adapter_git::native_publication::NativeRemoteProfile,
>;

#[derive(serde::Serialize)]
struct QualificationResult<'a> {
    schema: &'static str,
    state: &'a str,
    branch: kiln_implementer::native_publication::NativeGitEffectReservation,
    integration: Option<kiln_implementer::native_publication::NativeGitEffectReservation>,
    receipt: Option<kiln_core::implementation::NativeGitReceipt>,
}

/// Execute exactly one operator-authorized native Git qualification request.
/// The caller must pass `--execute`; this command can perform real ref updates.
// r[impl kiln.implementation.native_git]
pub(crate) fn run(options: &QualifyOptions<'_>) -> Result<String, String> {
    if !options.should_execute {
        return Err("native Git qualification requires the explicit --execute flag".into());
    }
    let mut request = load_qualification_request(options.request)?;
    let (mut engine, work) = open_qualification_state(&request, options.enrollment)?;
    let repository =
        git2::Repository::open(&request.repository_path).map_err(super::support::text)?;
    let config = repository.config().map_err(super::support::text)?;
    let credential = |url: &str, username: Option<&str>, allowed: git2::CredentialType| {
        super::support::acquire_credential(&request.remote, &config, url, username, allowed)
    };

    let review = super::support::current_review(
        options.service_profile,
        options.review_profile,
        &request.change_id,
        &request.actor,
    )?;
    let plan_id = engine.prepare_native_git(
        &work,
        &request.attempt,
        request.fence,
        &mut request.plan,
        &review,
    )?;

    let branch = execute_branch_stage(
        &mut engine,
        options,
        &request,
        (&work, &plan_id),
        (&repository, &credential),
    )?;
    if !matches!(
        branch.observed,
        Some(kiln_core::implementation::NativeGitObservation::Branch { .. })
    ) {
        return serialize_result("branch_pending_or_blocked", branch, None, None);
    }

    let mut integration = execute_target_stage(
        &mut engine,
        options,
        &request,
        (&work, &plan_id),
        (&repository, &credential),
    )?;
    let receipt = super::steps::verify_final_refs(
        &repository,
        &request.remote,
        &mut integration,
        &credential,
    )?;
    let state = if receipt.is_some() {
        "confirmed"
    } else {
        "integration_pending_or_blocked"
    };
    serialize_result(state, branch, Some(integration), receipt)
}

fn serialize_result(
    state: &str,
    branch: kiln_implementer::native_publication::NativeGitEffectReservation,
    integration: Option<kiln_implementer::native_publication::NativeGitEffectReservation>,
    receipt: Option<kiln_core::implementation::NativeGitReceipt>,
) -> Result<String, String> {
    serde_json::to_string_pretty(&QualificationResult {
        schema: RESULT_SCHEMA,
        state,
        branch,
        integration,
        receipt,
    })
    .map_err(super::support::text)
}

fn load_qualification_request(path: &std::path::Path) -> Result<QualificationRequest, String> {
    let bytes = super::support::read_bounded(
        path,
        super::support::MAX_REQUEST_BYTES,
        "native Git qualification request",
    )?;
    let request: QualificationRequest =
        serde_json::from_slice(&bytes).map_err(super::support::text)?;
    if request.schema
        != kiln_implementer::native_publication::NATIVE_GIT_QUALIFICATION_REQUEST_SCHEMA
    {
        return Err("unsupported native Git qualification request schema".into());
    }
    if request.remote.transport
        == kiln_adapter_git::native_publication::NativeTransport::LocalBareFixture
    {
        return Err(
            "local bare Git is a test fixture only and cannot qualify native remote completion"
                .into(),
        );
    }
    let remote_id = kiln_adapter_git::native_publication::remote_identity(&request.remote)
        .map_err(super::support::text)?;
    if remote_id != request.plan.remote_identity {
        return Err(
            "remote locator/transport does not match the plan's enrolled remote identity".into(),
        );
    }
    Ok(request)
}

fn open_qualification_state(
    request: &QualificationRequest,
    enrollment_path: &std::path::Path,
) -> Result<
    (
        kiln_implementer::Implementer,
        kiln_core::implementation::ImplementationWork,
    ),
    String,
> {
    let enrollment = super::support::load_enrollment(enrollment_path)?;
    if !enrollment.actors.contains(&request.actor)
        || !enrollment.repositories.contains(&request.plan.repository)
    {
        return Err("qualification actor/repository is not in trusted enrollment".into());
    }
    let mut engine = kiln_implementer::Implementer::open(&request.database, enrollment)?;
    if let Some(operator) = &request.local_operator {
        engine.select_local_operator(operator.clone())?;
    }
    let ledger = engine.work()?;
    let work = ledger
        .current()
        .chain(ledger.superseded().iter())
        .find(|item| item.identity().ok().as_ref() == Some(&request.work))
        .cloned()
        .ok_or("requested work is not retained in Implementer state")?;
    if work.actor != request.actor || work.repository != request.plan.repository {
        return Err("qualification actor/repository does not match retained work".into());
    }
    let attempt = engine
        .attempt(&request.attempt)?
        .ok_or("attempt is not retained")?;
    if attempt.work_identity != request.work || attempt.work_revision != work.revision {
        return Err("qualification attempt does not own requested work".into());
    }
    Ok((engine, work))
}

fn execute_branch_stage(
    engine: &mut kiln_implementer::Implementer,
    options: &QualifyOptions<'_>,
    request: &QualificationRequest,
    work_plan: (
        &kiln_core::implementation::ImplementationWork,
        &kiln_core::types::ContentId,
    ),
    git: (
        &git2::Repository,
        &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
    ),
) -> Result<kiln_implementer::native_publication::NativeGitEffectReservation, String> {
    engine.consume_native_git_effect_with_current_authority(
        kiln_implementer::native_publication::NativeGitEffectSelection {
            work: work_plan.0,
            attempt: &request.attempt,
            fence: request.fence,
            plan_identity: work_plan.1,
            kind: kiln_implementer::native_publication::NativeGitEffectKind::BranchPublication,
        },
        || {
            super::support::current_review(
                options.service_profile,
                options.review_profile,
                &request.change_id,
                &request.actor,
            )
        },
        |mode, plan| super::steps::dispatch_branch_effect(mode, plan, &request.remote, git),
    )
}

fn execute_target_stage(
    engine: &mut kiln_implementer::Implementer,
    options: &QualifyOptions<'_>,
    request: &QualificationRequest,
    work_plan: (
        &kiln_core::implementation::ImplementationWork,
        &kiln_core::types::ContentId,
    ),
    git: (
        &git2::Repository,
        &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
    ),
) -> Result<kiln_implementer::native_publication::NativeGitEffectReservation, String> {
    engine.consume_native_git_effect_with_current_authority(
        kiln_implementer::native_publication::NativeGitEffectSelection {
            work: work_plan.0,
            attempt: &request.attempt,
            fence: request.fence,
            plan_identity: work_plan.1,
            kind: kiln_implementer::native_publication::NativeGitEffectKind::TargetIntegration,
        },
        || {
            super::support::current_review(
                options.service_profile,
                options.review_profile,
                &request.change_id,
                &request.actor,
            )
        },
        |mode, plan| super::steps::dispatch_target_effect(mode, plan, &request.remote, git),
    )
}
