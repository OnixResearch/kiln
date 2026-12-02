pub(crate) struct LifecyclePaths<'a> {
    pub(crate) request: &'a std::path::Path,
    pub(crate) enrollment: &'a std::path::Path,
    pub(crate) service_profile: &'a std::path::Path,
    pub(crate) review_profile: &'a std::path::Path,
    pub(crate) repository: &'a std::path::Path,
    pub(crate) report: &'a std::path::Path,
}

type LifecycleRequest = kiln_implementer::native_publication::NativeGitLifecycleRequest<
    kiln_adapter_git::native_publication::NativeRemoteProfile,
>;

/// Independently observe native lifecycle evidence and retain its receipt.
pub(crate) fn record_lifecycle(paths: &LifecyclePaths<'_>) -> Result<String, String> {
    let request = load_lifecycle_request(paths.request)?;
    let (mut engine, work, native) = open_verified_lifecycle_state(&request, paths.enrollment)?;
    let binding = build_lifecycle_binding(&mut engine, &work, &request, &native)?;

    let repo = git2::Repository::open(paths.repository).map_err(super::support::text)?;
    let config = repo.config().map_err(super::support::text)?;
    let credential = |url: &str, username: Option<&str>, allowed: git2::CredentialType| {
        super::support::acquire_credential(&request.remote, &config, url, username, allowed)
    };

    verify_remote_refs_match(
        &repo,
        &request.remote,
        &native,
        &credential,
        (
            "candidate branch no longer names the exact native Git receipt",
            "native target no longer names the accepted candidate",
        ),
    )?;
    let observation = kiln_adapter_cairn::lifecycle_observation::observe_native_git_lifecycle(
        paths.repository,
        &native,
        &binding,
        &request.receipt_path,
        paths.report,
    )?;
    verify_remote_refs_match(
        &repo,
        &request.remote,
        &native,
        &credential,
        (
            "candidate branch changed during lifecycle observation",
            "native target changed during lifecycle observation",
        ),
    )?;

    let review = kiln_web_service::code_review::observe_native_git_authority_from_profiles(
        paths.service_profile,
        paths.review_profile,
        &request.change_id,
        &request.actor,
    )?;
    let receipt = engine.record_native_cairn_lifecycle(
        &work,
        &request.attempt,
        request.fence,
        &observation,
        &review,
    )?;
    serde_json::to_string_pretty(&receipt).map_err(super::support::text)
}

fn load_lifecycle_request(path: &std::path::Path) -> Result<LifecycleRequest, String> {
    let bytes = super::support::read_bounded(
        path,
        super::support::MAX_REQUEST_BYTES,
        "native Git lifecycle request",
    )?;
    let request: LifecycleRequest = serde_json::from_slice(&bytes).map_err(super::support::text)?;
    if request.schema != kiln_implementer::native_publication::NATIVE_GIT_LIFECYCLE_REQUEST_SCHEMA {
        return Err("unsupported native Git lifecycle request schema".into());
    }
    if request.remote.transport
        == kiln_adapter_git::native_publication::NativeTransport::LocalBareFixture
    {
        return Err("local bare Git cannot qualify lifecycle completion".into());
    }
    Ok(request)
}

fn open_verified_lifecycle_state(
    request: &LifecycleRequest,
    enrollment_path: &std::path::Path,
) -> Result<
    (
        kiln_implementer::Implementer,
        kiln_core::implementation::ImplementationWork,
        kiln_core::implementation::NativeGitReceipt,
    ),
    String,
> {
    let enrollment = super::support::load_enrollment(enrollment_path)?;
    if !enrollment.actors.contains(&request.actor) {
        return Err("lifecycle actor is not in trusted enrollment".into());
    }
    let mut engine = kiln_implementer::Implementer::open(&request.database, enrollment.clone())?;
    if let Some(operator) = &request.local_operator {
        engine.select_local_operator(operator.clone())?;
    }
    let ledger = engine.work()?;
    let work = ledger
        .current()
        .find(|item| item.identity().ok().as_ref() == Some(&request.work))
        .cloned()
        .ok_or("requested lifecycle work is not current")?;
    if work.actor != request.actor || !enrollment.repositories.contains(&work.repository) {
        return Err("lifecycle actor or repository differs from trusted enrollment".into());
    }
    let native = engine
        .native_git_receipt(&request.attempt)?
        .ok_or("accepted native Git receipt is absent")?;
    let expected_remote = kiln_adapter_git::native_publication::remote_identity(&request.remote)
        .map_err(super::support::text)?;
    if native.work_identity != request.work
        || native.attempt != request.attempt
        || native.work_revision != work.revision
        || native.fence != request.fence
        || expected_remote != native.remote_identity
    {
        return Err("lifecycle request does not match retained native receipt authority".into());
    }
    Ok((engine, work, native))
}

fn build_lifecycle_binding(
    engine: &mut kiln_implementer::Implementer,
    work: &kiln_core::implementation::ImplementationWork,
    request: &LifecycleRequest,
    native: &kiln_core::implementation::NativeGitReceipt,
) -> Result<kiln_implementer::publication_effects::CairnLifecycleBinding, String> {
    let attempt = engine
        .attempt(&request.attempt)?
        .ok_or("native Git attempt is absent")?;
    let verification = attempt
        .verification
        .as_ref()
        .ok_or("native Git verification is absent")?;
    let mut completion_checks = verification
        .run
        .checks
        .iter()
        .filter(|check| check.name == "cairn-authoritative-completion");
    let completion = completion_checks
        .next()
        .ok_or("authoritative Cairn completion check is absent")?;
    if completion_checks.next().is_some() {
        return Err("multiple authoritative Cairn completion checks are ambiguous".into());
    }
    if completion.outcome != "pass" || completion.kind != "cairn-agent-completion-v2" {
        return Err("retained authoritative Cairn completion check is not passing".into());
    }
    let completion_id = kiln_core::types::ContentId::from_blake3_hex(
        completion
            .artifact_digest
            .as_deref()
            .ok_or("completion artifact digest is absent")?
            .to_owned(),
    )
    .map_err(super::support::diag)?;
    let source = work
        .aliases
        .iter()
        .find(|source| source.kind == kiln_core::implementation::WorkSourceKind::CairnTask)
        .cloned()
        .ok_or("native lifecycle work has no Cairn task alias")?;
    Ok(
        kiln_implementer::publication_effects::CairnLifecycleBinding {
            source,
            handoff: native.handoff.clone(),
            verification: native.verification.clone(),
            authoritative_completion: completion_id,
            candidate: native.candidate.clone(),
            action: request.action,
        },
    )
}

fn verify_remote_refs_match(
    repo: &git2::Repository,
    remote: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    native: &kiln_core::implementation::NativeGitReceipt,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
    messages: (&str, &str),
) -> Result<(), String> {
    let expected =
        git2::Oid::from_str(native.candidate.native_id.as_str()).map_err(super::support::text)?;
    let branch = kiln_adapter_git::native_publication::read_remote_ref(
        repo,
        remote,
        &native.remote_identity,
        &native.branch_ref,
        credential,
    )
    .map_err(super::support::text)?;
    if branch != Some(expected) {
        return Err(messages.0.to_owned());
    }
    let target = kiln_adapter_git::native_publication::read_remote_ref(
        repo,
        remote,
        &native.remote_identity,
        &native.target_ref,
        credential,
    )
    .map_err(super::support::text)?;
    if target != Some(expected) {
        return Err(messages.1.to_owned());
    }
    Ok(())
}
