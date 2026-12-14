use std::io::Read;

pub(crate) const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_ENROLLMENT_BYTES: usize = 64 * 1024;

pub(crate) fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(crate) fn diag(error: kiln_types::Diagnostic) -> String {
    format!("{}: {}", error.code, error.message)
}

pub(crate) fn read_bounded_with(
    path: &std::path::Path,
    maximum: usize,
    open_err: impl FnOnce(std::io::Error) -> String,
    read_err: impl FnOnce(std::io::Error) -> String,
    bound_err: impl FnOnce() -> String,
    exceeded_err: impl FnOnce() -> String,
) -> Result<Vec<u8>, String> {
    let limit = u64::try_from(maximum)
        .ok()
        .and_then(|value| value.checked_add(1))
        .ok_or_else(bound_err)?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(open_err)?
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(read_err)?;
    if bytes.len() > maximum {
        return Err(exceeded_err());
    }
    Ok(bytes)
}

pub(crate) fn read_bounded(
    path: &std::path::Path,
    maximum: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    read_bounded_with(
        path,
        maximum,
        text,
        text,
        || format!("{label} bound does not fit host"),
        || format!("{label} exceeds its size bound"),
    )
}

pub(crate) fn load_native_git_request<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
    label: &str,
    expected_schema: &str,
    schema_of: impl FnOnce(&T) -> &str,
    transport_of: impl FnOnce(&T) -> kiln_adapter_git::native_publication::NativeTransport,
    local_fixture_err: &str,
) -> Result<T, String> {
    let bytes = read_bounded(path, MAX_REQUEST_BYTES, label)?;
    let request: T = serde_json::from_slice(&bytes).map_err(text)?;
    if schema_of(&request) != expected_schema {
        return Err(format!("unsupported {label} schema"));
    }
    if transport_of(&request)
        == kiln_adapter_git::native_publication::NativeTransport::LocalBareFixture
    {
        return Err(local_fixture_err.into());
    }
    Ok(request)
}

pub(crate) fn open_enrolled_implementer(
    enrollment_path: &std::path::Path,
    database_path: &std::path::Path,
    actor: &str,
    required_repository: Option<&str>,
    local_operator: Option<&str>,
    enrollment_err: &str,
) -> Result<(kiln_impl_core::Enrollment, kiln_implementer::Implementer), String> {
    let enrollment = load_enrollment(enrollment_path)?;
    if !enrollment.actors.contains(actor)
        || required_repository.is_some_and(|repo| !enrollment.repositories.contains(repo))
    {
        return Err(enrollment_err.into());
    }
    let mut engine = kiln_implementer::Implementer::open(database_path, enrollment.clone())?;
    if let Some(operator) = local_operator {
        engine.select_local_operator(operator.to_owned())?;
    }
    Ok((enrollment, engine))
}

pub(crate) fn load_enrollment(
    path: &std::path::Path,
) -> Result<kiln_impl_core::Enrollment, String> {
    let bytes = read_bounded(path, MAX_ENROLLMENT_BYTES, "trusted enrollment")?;
    serde_json::from_slice(&bytes)
        .map_err(|error| format!("trusted enrollment is invalid: {error}"))
}

pub(crate) fn current_review(
    service_profile_path: &std::path::Path,
    review_profile_path: &std::path::Path,
    change_id: &str,
    actor: &str,
) -> Result<kiln_implementer::native_publication::NativeGitReviewAuthority, String> {
    kiln_web_service::code_review::observe_native_git_authority_from_profiles(
        service_profile_path,
        review_profile_path,
        change_id,
        actor,
    )
}

pub(crate) fn acquire_credential(
    remote: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    config: &git2::Config,
    url: &str,
    username: Option<&str>,
    allowed: git2::CredentialType,
) -> Result<git2::Cred, git2::Error> {
    if url != remote.remote_url {
        return Err(git2::Error::from_str(
            "credential request URL differs from enrolled remote",
        ));
    }
    match remote.transport {
        kiln_adapter_git::native_publication::NativeTransport::Https => {
            if allowed.contains(git2::CredentialType::USER_PASS_PLAINTEXT) {
                git2::Cred::credential_helper(config, url, username)
            } else {
                Err(git2::Error::from_str(
                    "transport does not permit the requested credential mechanism",
                ))
            }
        }
        kiln_adapter_git::native_publication::NativeTransport::SshStrictHostKey => {
            if allowed.contains(git2::CredentialType::SSH_KEY) {
                git2::Cred::ssh_key_from_agent(username.unwrap_or("git"))
            } else {
                Err(git2::Error::from_str(
                    "transport does not permit the requested credential mechanism",
                ))
            }
        }
        kiln_adapter_git::native_publication::NativeTransport::LocalBareFixture => Err(
            git2::Error::from_str("transport does not permit the requested credential mechanism"),
        ),
    }
}

pub(crate) fn branch_observation(
    plan: &kiln_impl_core::NativeGitPlan,
    result: kiln_adapter_git::native_publication::PushObservation,
) -> kiln_impl_core::NativeGitObservation {
    match result {
        kiln_adapter_git::native_publication::PushObservation::Confirmed { .. } => {
            kiln_impl_core::NativeGitObservation::Branch {
                remote: plan.remote_identity.clone(),
                branch_ref: plan.branch_ref.clone(),
                commit: plan.candidate.clone(),
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Rejected { reason } => {
            kiln_impl_core::NativeGitObservation::Rejected {
                operation: plan.branch_operation.clone(),
                code: "remote_rejected".into(),
                reason,
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Unknown { reason } => {
            kiln_impl_core::NativeGitObservation::Unknown {
                operation: plan.branch_operation.clone(),
                reason,
            }
        }
    }
}

pub(crate) fn target_observation(
    plan: &kiln_impl_core::NativeGitPlan,
    result: kiln_adapter_git::native_publication::PushObservation,
) -> kiln_impl_core::NativeGitObservation {
    match result {
        kiln_adapter_git::native_publication::PushObservation::Confirmed { .. } => {
            kiln_impl_core::NativeGitObservation::Target {
                remote: plan.remote_identity.clone(),
                target_ref: plan.target_ref.clone(),
                previous: plan.expected_old_target.clone(),
                resulting: plan.candidate.clone(),
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Rejected { reason } => {
            kiln_impl_core::NativeGitObservation::Rejected {
                operation: plan.integration_operation.clone(),
                code: "remote_protection_or_race".into(),
                reason,
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Unknown { reason } => {
            kiln_impl_core::NativeGitObservation::Unknown {
                operation: plan.integration_operation.clone(),
                reason,
            }
        }
    }
}

struct RemoteRefQuery<'a> {
    ref_name: &'a str,
    operation: &'a kiln_types::ContentId,
    absent_reason: &'a str,
}

fn observe_remote_ref(
    repository: &git2::Repository,
    profile: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    plan: &kiln_impl_core::NativeGitPlan,
    query: RemoteRefQuery<'_>,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
    on_match: impl FnOnce() -> kiln_impl_core::NativeGitObservation,
    on_mismatch: impl FnOnce(git2::Oid) -> kiln_impl_core::NativeGitObservation,
) -> Result<kiln_impl_core::NativeGitObservation, String> {
    let observed = kiln_adapter_git::native_publication::read_remote_ref(
        repository,
        profile,
        &plan.remote_identity,
        query.ref_name,
        credential,
    )
    .map_err(text)?;
    match observed {
        Some(oid) if oid.to_string() == plan.candidate.native_id.as_str() => Ok(on_match()),
        Some(oid) => Ok(on_mismatch(oid)),
        None => Ok(kiln_impl_core::NativeGitObservation::Unknown {
            operation: query.operation.clone(),
            reason: query.absent_reason.into(),
        }),
    }
}

pub(crate) enum RefObservationTarget {
    Branch,
    Target,
}

pub(crate) fn read_ref_observation(
    kind: RefObservationTarget,
    repository: &git2::Repository,
    profile: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    plan: &kiln_impl_core::NativeGitPlan,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
) -> Result<kiln_impl_core::NativeGitObservation, String> {
    let query = match kind {
        RefObservationTarget::Branch => RemoteRefQuery {
            ref_name: &plan.branch_ref,
            operation: &plan.branch_operation,
            absent_reason: "candidate branch is absent on remote",
        },
        RefObservationTarget::Target => RemoteRefQuery {
            ref_name: &plan.target_ref,
            operation: &plan.integration_operation,
            absent_reason: "target ref is absent on remote",
        },
    };
    observe_remote_ref(
        repository,
        profile,
        plan,
        query,
        credential,
        || match kind {
            RefObservationTarget::Branch => kiln_impl_core::NativeGitObservation::Branch {
                remote: plan.remote_identity.clone(),
                branch_ref: plan.branch_ref.clone(),
                commit: plan.candidate.clone(),
            },
            RefObservationTarget::Target => kiln_impl_core::NativeGitObservation::Target {
                remote: plan.remote_identity.clone(),
                target_ref: plan.target_ref.clone(),
                previous: plan.expected_old_target.clone(),
                resulting: plan.candidate.clone(),
            },
        },
        |oid| match kind {
            RefObservationTarget::Branch => kiln_impl_core::NativeGitObservation::Rejected {
                operation: plan.branch_operation.clone(),
                code: "branch_changed".into(),
                reason: format!("candidate branch now points to {oid}"),
            },
            RefObservationTarget::Target => kiln_impl_core::NativeGitObservation::Unknown {
                operation: plan.integration_operation.clone(),
                reason: format!("target now points to {oid}; exact operation result is unresolved"),
            },
        },
    )
}

pub(crate) fn branch_guard_observation(
    repository: &git2::Repository,
    profile: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    plan: &kiln_impl_core::NativeGitPlan,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
) -> Result<Option<kiln_impl_core::NativeGitObservation>, String> {
    match read_ref_observation(
        RefObservationTarget::Branch,
        repository,
        profile,
        plan,
        credential,
    )? {
        kiln_impl_core::NativeGitObservation::Branch {
            remote,
            branch_ref,
            commit,
        } if remote == plan.remote_identity
            && branch_ref == plan.branch_ref
            && commit == plan.candidate =>
        {
            Ok(None)
        }
        kiln_impl_core::NativeGitObservation::Branch { commit, .. } => {
            Ok(Some(kiln_impl_core::NativeGitObservation::Rejected {
                operation: plan.integration_operation.clone(),
                code: "candidate_branch_changed".into(),
                reason: format!(
                    "candidate branch no longer names the exact candidate: {}",
                    commit.native_id.as_str()
                ),
            }))
        }
        kiln_impl_core::NativeGitObservation::Rejected { reason, .. } => {
            Ok(Some(kiln_impl_core::NativeGitObservation::Rejected {
                operation: plan.integration_operation.clone(),
                code: "candidate_branch_changed".into(),
                reason,
            }))
        }
        kiln_impl_core::NativeGitObservation::Unknown { reason, .. } => {
            Ok(Some(kiln_impl_core::NativeGitObservation::Unknown {
                operation: plan.integration_operation.clone(),
                reason,
            }))
        }
        kiln_impl_core::NativeGitObservation::Target { .. } => {
            Err("branch read returned a target observation".into())
        }
    }
}
