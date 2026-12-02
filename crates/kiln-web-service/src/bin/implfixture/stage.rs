pub(super) fn prepare_ci(
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<serde_json::Value, String> {
    super::exact_flags(
        flags,
        &["--verification-profile", "--service-profile-template"],
    )?;
    let verification: kiln_implementer::verification::VerificationProfile =
        super::read_json(&super::required(flags, "--verification-profile")?)?;
    let mut service: kiln_web_service::profile::ServiceProfile =
        super::read_json(&super::required(flags, "--service-profile-template")?)?;
    verification.identity()?;
    if verification.repository != "qualification/disposable" {
        return Err("verification profile is not bound to qualification/disposable".into());
    }
    if !matches!(service.projects.as_slice(), [only] if only.id == "qualification") {
        return Err("CI service seed must contain only the qualification project".into());
    }
    let project = service
        .projects
        .first_mut()
        .ok_or("service template requires one project")?;
    for check in &verification.checks {
        let node = project
            .workflow
            .nodes
            .iter_mut()
            .find(|n| n.id == check.id)
            .ok_or_else(|| format!("service template lacks verification node {}", check.id))?;
        node.kind = check.kind.clone();
        node.operation_identity =
            kiln_web_service::engine::Engine::implementation_verification_operation(
                &verification,
                &check.id,
            )?
            .as_str()
            .to_owned();
    }
    if verification.cairn.is_some() {
        let id = "cairn-authoritative-completion";
        let node = project
            .workflow
            .nodes
            .iter_mut()
            .find(|n| n.id == id)
            .ok_or("service template lacks native Cairn verification node")?;
        node.kind = "cairn-agent-completion-v2".into();
        node.operation_identity =
            kiln_web_service::engine::Engine::implementation_verification_operation(
                &verification,
                id,
            )?
            .as_str()
            .to_owned();
    }
    kiln_web_service::engine::Engine::validate_implementation_verification_project(
        &verification,
        project,
    )?;
    service.admit()?;
    Ok(serde_json::json!({
        "schema": "kiln.scripted-ci-binding.v1",
        "scope": "synthetic-local-only",
        "service_profile": service
    }))
}

pub(super) fn prepare_intake(
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<serde_json::Value, String> {
    super::exact_flags(flags, &["--database", "--enrollment"])?;
    let enrollment: kiln_core::implementation::Enrollment =
        super::read_json(&super::required(flags, "--enrollment")?)?;
    let mut owner = kiln_implementer::Implementer::open(
        &super::required(flags, "--database")?,
        enrollment.clone(),
    )?;
    let work = owner.work()?;
    let ranked = work.ranked();
    let current: Vec<_> = work
        .current()
        .filter(|w| {
            super::fixture_scope(w, &enrollment).is_ok()
                && w.identity()
                    .is_ok_and(|id| ranked.iter().any(|candidate| candidate.identity == id))
        })
        .collect();
    let [current] = current.as_slice() else {
        return Err(format!(
            "expected exactly one current ready fixture work, found {}",
            current.len()
        ));
    };
    let current = *current;
    let winner = current
        .identity()
        .map_err(|e| format!("{}: {}", e.code, e.message))?;
    let now = kiln_web_service::host::wall_ms();
    let mut ledger = owner.admission_snapshot()?;
    if ledger.policy.is_none() {
        if !ledger.items.is_empty()
            || !ledger.accounts.is_empty()
            || !ledger.reservations.is_empty()
            || !ledger.observations.is_empty()
            || !ledger.eligibility.is_empty()
        {
            return Err("refusing to overwrite unrelated partial admission state".into());
        }
        super::admit::setup_local_admission(&mut owner, current, now)?;
        ledger = owner.admission_snapshot()?;
    }
    verify_intake_selection(&mut owner, current, &winner, &ledger, now)?;
    Ok(serde_json::json!({
        "schema": "kiln.scripted-intake-binding.v1",
        "scope": "synthetic-local-only",
        "work": winner
    }))
}

fn verify_intake_selection(
    owner: &mut kiln_implementer::Implementer,
    current: &kiln_core::implementation::ImplementationWork,
    winner: &kiln_core::types::ContentId,
    ledger: &kiln_core::fair_admission::AdmissionLedger,
    now: u64,
) -> Result<(), String> {
    if ledger.policy.as_ref() != Some(&super::admit::local_policy(current)?) {
        return Err("admission policy differs from bounded scripted-local fixture policy".into());
    }
    if !ledger.items.contains_key(winner) {
        return Err(
            "admission policy is configured without the current fixture work queue row".into(),
        );
    }
    let fresh: Vec<kiln_core::fair_admission::EligibilityInput> = ledger
        .eligibility
        .values()
        .filter(|i| i.valid_until_ms >= now)
        .cloned()
        .collect();
    let selected = owner.admission_apply(
        kiln_implementer::admission::AdmissionCommand::Select { inputs: fresh },
        now,
    )?;
    if !matches!(
        &selected,
        kiln_implementer::admission::AdmissionResult::Selected {
            work_version: Some(id)
        } if id == winner
    ) {
        return Err("native admission selector disagrees with unique ready fixture work".into());
    }
    let after = owner.admission_snapshot()?;
    let item = after
        .items
        .get(winner)
        .ok_or("native admission policy lost the fixture queue row")?;
    let provider = super::admit::local_provider()?;
    if after.items.len() != 1
        || item.phase != kiln_core::fair_admission::AdmissionPhase::PreClaim
        || item.reason != kiln_core::fair_admission::AdmissionReason::Eligible
        || item.claim.is_some()
        || item.account != *winner
        || item.campaign.as_str() != "scripted_local"
        || item.tenant.as_str() != "scripted_local"
        || item.repository.as_str() != "qualification-disposable"
        || item.required_owners
            != std::collections::BTreeMap::from([(
                provider.clone(),
                kiln_core::fair_admission::ChargeKind::WorkerRequest,
            )])
        || item.budget != super::admit::local_amounts()?
    {
        return Err(
            "native admission queue row is not the exact pre-claim synthetic fixture row".into(),
        );
    }
    if !after.eligibility.get(winner).is_some_and(|input| {
        input.provider == provider
            && input.reason == kiln_core::fair_admission::AdmissionReason::Eligible
            && input.valid_until_ms > now
    }) {
        return Err("fixture work lacks current local eligibility observation".into());
    }
    Ok(())
}

pub(super) fn prepare_remote(
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<serde_json::Value, String> {
    super::exact_flags(flags, &["--profile"])?;
    let profile: kiln_adapter_git::native_publication::NativeRemoteProfile =
        super::read_json(&super::required(flags, "--profile")?)?;
    if profile.transport != kiln_adapter_git::native_publication::NativeTransport::LocalBareFixture
        || !profile.remote_url.starts_with('/')
        || !std::path::Path::new(&profile.remote_url).is_absolute()
    {
        return Err("fixture remote must be an absolute local bare fixture path".into());
    }
    let path = std::path::Path::new(&profile.remote_url);
    let metadata = std::fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("fixture remote must be a non-symlink local bare directory".into());
    }
    let repository = git2::Repository::open_bare(path).map_err(|e| e.to_string())?;
    if !repository.is_bare() {
        return Err("fixture remote is not a bare Git repository".into());
    }
    let identity = kiln_adapter_git::native_publication::remote_identity(&profile)
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "schema": "kiln.scripted-remote-binding.v1",
        "scope": "synthetic-local-only",
        "remote_identity": identity
    }))
}

pub(super) fn prepare_remote_template(
    flags: &std::collections::BTreeMap<String, String>,
) -> Result<serde_json::Value, String> {
    super::exact_flags(flags, &["--profile"])?;
    let profile: kiln_adapter_git::native_publication::NativeRemoteProfile =
        super::read_json(&super::required(flags, "--profile")?)?;
    let path = std::path::Path::new(&profile.remote_url);
    if profile.transport != kiln_adapter_git::native_publication::NativeTransport::LocalBareFixture
        || !path.is_absolute()
        || path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(
            "fixture remote template must name an absolute normalized local-only path".into(),
        );
    }
    let identity = kiln_adapter_git::native_publication::remote_identity(&profile)
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "schema": "kiln.scripted-remote-binding.v1",
        "scope": "synthetic-local-template",
        "remote_identity": identity
    }))
}
