use std::io::Read;

pub(crate) const MAX_REQUEST_BYTES: usize = 16 * 1024 * 1024;
const MAX_ENROLLMENT_BYTES: usize = 64 * 1024;

pub(crate) fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

pub(crate) fn diag(error: kiln_core::types::Diagnostic) -> String {
    format!("{}: {}", error.code, error.message)
}

pub(crate) fn read_bounded(
    path: &std::path::Path,
    maximum: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let limit = u64::try_from(maximum)
        .map_err(|_| format!("{label} bound does not fit host"))?
        .checked_add(1)
        .ok_or_else(|| format!("{label} bound overflows"))?;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(text)?
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(text)?;
    if bytes.len() > maximum {
        return Err(format!("{label} exceeds its size bound"));
    }
    Ok(bytes)
}

pub(crate) fn load_enrollment(
    path: &std::path::Path,
) -> Result<kiln_core::implementation::Enrollment, String> {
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
    plan: &kiln_core::implementation::NativeGitPlan,
    result: kiln_adapter_git::native_publication::PushObservation,
) -> kiln_core::implementation::NativeGitObservation {
    match result {
        kiln_adapter_git::native_publication::PushObservation::Confirmed { .. } => {
            kiln_core::implementation::NativeGitObservation::Branch {
                remote: plan.remote_identity.clone(),
                branch_ref: plan.branch_ref.clone(),
                commit: plan.candidate.clone(),
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Rejected { reason } => {
            kiln_core::implementation::NativeGitObservation::Rejected {
                operation: plan.branch_operation.clone(),
                code: "remote_rejected".into(),
                reason,
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Unknown { reason } => {
            kiln_core::implementation::NativeGitObservation::Unknown {
                operation: plan.branch_operation.clone(),
                reason,
            }
        }
    }
}

pub(crate) fn target_observation(
    plan: &kiln_core::implementation::NativeGitPlan,
    result: kiln_adapter_git::native_publication::PushObservation,
) -> kiln_core::implementation::NativeGitObservation {
    match result {
        kiln_adapter_git::native_publication::PushObservation::Confirmed { .. } => {
            kiln_core::implementation::NativeGitObservation::Target {
                remote: plan.remote_identity.clone(),
                target_ref: plan.target_ref.clone(),
                previous: plan.expected_old_target.clone(),
                resulting: plan.candidate.clone(),
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Rejected { reason } => {
            kiln_core::implementation::NativeGitObservation::Rejected {
                operation: plan.integration_operation.clone(),
                code: "remote_protection_or_race".into(),
                reason,
            }
        }
        kiln_adapter_git::native_publication::PushObservation::Unknown { reason } => {
            kiln_core::implementation::NativeGitObservation::Unknown {
                operation: plan.integration_operation.clone(),
                reason,
            }
        }
    }
}

pub(crate) fn read_branch_observation(
    repository: &git2::Repository,
    profile: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    plan: &kiln_core::implementation::NativeGitPlan,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
) -> Result<kiln_core::implementation::NativeGitObservation, String> {
    let observed = kiln_adapter_git::native_publication::read_remote_ref(
        repository,
        profile,
        &plan.remote_identity,
        &plan.branch_ref,
        credential,
    )
    .map_err(text)?;
    match observed {
        Some(oid) if oid.to_string() == plan.candidate.native_id.as_str() => {
            Ok(kiln_core::implementation::NativeGitObservation::Branch {
                remote: plan.remote_identity.clone(),
                branch_ref: plan.branch_ref.clone(),
                commit: plan.candidate.clone(),
            })
        }
        Some(oid) => Ok(kiln_core::implementation::NativeGitObservation::Rejected {
            operation: plan.branch_operation.clone(),
            code: "branch_changed".into(),
            reason: format!("candidate branch now points to {oid}"),
        }),
        None => Ok(kiln_core::implementation::NativeGitObservation::Unknown {
            operation: plan.branch_operation.clone(),
            reason: "candidate branch is absent on remote".into(),
        }),
    }
}

pub(crate) fn branch_guard_observation(
    repository: &git2::Repository,
    profile: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    plan: &kiln_core::implementation::NativeGitPlan,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
) -> Result<Option<kiln_core::implementation::NativeGitObservation>, String> {
    match read_branch_observation(repository, profile, plan, credential)? {
        kiln_core::implementation::NativeGitObservation::Branch {
            remote,
            branch_ref,
            commit,
        } if remote == plan.remote_identity
            && branch_ref == plan.branch_ref
            && commit == plan.candidate =>
        {
            Ok(None)
        }
        kiln_core::implementation::NativeGitObservation::Branch { commit, .. } => Ok(Some(
            kiln_core::implementation::NativeGitObservation::Rejected {
                operation: plan.integration_operation.clone(),
                code: "candidate_branch_changed".into(),
                reason: format!(
                    "candidate branch no longer names the exact candidate: {}",
                    commit.native_id.as_str()
                ),
            },
        )),
        kiln_core::implementation::NativeGitObservation::Rejected { reason, .. } => Ok(Some(
            kiln_core::implementation::NativeGitObservation::Rejected {
                operation: plan.integration_operation.clone(),
                code: "candidate_branch_changed".into(),
                reason,
            },
        )),
        kiln_core::implementation::NativeGitObservation::Unknown { reason, .. } => Ok(Some(
            kiln_core::implementation::NativeGitObservation::Unknown {
                operation: plan.integration_operation.clone(),
                reason,
            },
        )),
        kiln_core::implementation::NativeGitObservation::Target { .. } => {
            Err("branch read returned a target observation".into())
        }
    }
}

pub(crate) fn read_target_observation(
    repository: &git2::Repository,
    profile: &kiln_adapter_git::native_publication::NativeRemoteProfile,
    plan: &kiln_core::implementation::NativeGitPlan,
    credential: &impl Fn(&str, Option<&str>, git2::CredentialType) -> Result<git2::Cred, git2::Error>,
) -> Result<kiln_core::implementation::NativeGitObservation, String> {
    let observed = kiln_adapter_git::native_publication::read_remote_ref(
        repository,
        profile,
        &plan.remote_identity,
        &plan.target_ref,
        credential,
    )
    .map_err(text)?;
    match observed {
        Some(oid) if oid.to_string() == plan.candidate.native_id.as_str() => {
            Ok(kiln_core::implementation::NativeGitObservation::Target {
                remote: plan.remote_identity.clone(),
                target_ref: plan.target_ref.clone(),
                previous: plan.expected_old_target.clone(),
                resulting: plan.candidate.clone(),
            })
        }
        Some(oid) => Ok(kiln_core::implementation::NativeGitObservation::Unknown {
            operation: plan.integration_operation.clone(),
            reason: format!("target now points to {oid}; exact operation result is unresolved"),
        }),
        None => Ok(kiln_core::implementation::NativeGitObservation::Unknown {
            operation: plan.integration_operation.clone(),
            reason: "target ref is absent on remote".into(),
        }),
    }
}
