/// Return `true` when `role` permits `action`.
#[must_use]
pub const fn role_permits(role: super::TokenRole, action: super::ApiTokenAction) -> bool {
    match role {
        super::TokenRole::Admin => true,
        super::TokenRole::RepoWriter => matches!(
            action,
            super::ApiTokenAction::ReadFleet
                | super::ApiTokenAction::ManageClaims
                | super::ApiTokenAction::TriggerBuild
                | super::ApiTokenAction::ManageEffects
                | super::ApiTokenAction::ApprovePr
                | super::ApiTokenAction::WorkMutate
                | super::ApiTokenAction::CairnWrite
                | super::ApiTokenAction::PaneObserve
                | super::ApiTokenAction::PaneControl
        ),
        super::TokenRole::PrAuthor => matches!(
            action,
            super::ApiTokenAction::ReadFleet
                | super::ApiTokenAction::ManageClaims
                | super::ApiTokenAction::TriggerBuild
                | super::ApiTokenAction::PaneObserve
                | super::ApiTokenAction::CairnWrite
        ),
        super::TokenRole::ReadOnly => matches!(
            action,
            super::ApiTokenAction::ReadFleet | super::ApiTokenAction::PaneObserve
        ),
    }
}

fn repository_part(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
}

pub(super) fn is_valid_repository(repository: &str) -> bool {
    !repository.is_empty()
        && repository.len() <= super::MAX_TOKEN_REPO_BYTES
        && repository.split_once('/').is_some_and(|(owner, name)| {
            repository_part(owner) && repository_part(name) && !name.contains('/')
        })
}

pub(super) fn is_valid_repo_pattern(pattern: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return pattern.len() <= super::MAX_TOKEN_REPO_BYTES && repository_part(prefix);
    }
    is_valid_repository(pattern)
}

/// Match `repository` (`owner/repo`) against `pattern` (exact, `*`, or `owner/*`,
/// ASCII case-insensitive).
#[must_use]
pub fn repo_matches_scope(repository: &str, pattern: &str) -> bool {
    if !is_valid_repository(repository) {
        return false;
    }
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return pattern.len() <= super::MAX_TOKEN_REPO_BYTES
            && repository_part(prefix)
            && repository
                .split_once('/')
                .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(prefix));
    }
    is_valid_repository(pattern) && repository.eq_ignore_ascii_case(pattern)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff: u8 = crate::support::zero_u8();
    for (&lhs, &rhs) in left.iter().zip(right.iter()) {
        diff |= lhs ^ rhs;
    }
    core::hint::black_box(diff) == 0
}

fn check_revocation_snapshot(
    record: &super::ApiTokenRecord,
    now_ms: u64,
    snapshot: &revocation_view_core::RevocationSnapshot,
) -> crate::types::CoreResult<()> {
    let requirement = revocation_view_core::CurrentnessRequirement {
        source: snapshot.source(),
        minimum_generation: snapshot.generation(),
        current_time: revocation_view_core::UnixTime::from_seconds(
            now_ms / super::MILLIS_PER_SECOND,
        ),
    };
    for (field, subject) in [
        ("token_id", record.token_id.as_str()),
        ("owner", record.owner.as_str()),
    ] {
        let entry = crate::admission::derive_revocation_entry(subject, 0)
            .map_err(|err| crate::support::refusal(&err.code, field, &err.message))?;
        match revocation_view_core::lookup(snapshot, requirement, entry) {
            revocation_view_core::LookupDecision::NotRevoked => {}
            revocation_view_core::LookupDecision::Revoked => {
                return Err(crate::support::refusal(
                    "fleet_token_revoked",
                    field,
                    "api token or owner is revoked in revocation snapshot",
                ));
            }
            revocation_view_core::LookupDecision::Unknown(reason) => {
                return Err(crate::support::refusal(
                    "fleet_revocation_view_untrusted",
                    "revocation_snapshot",
                    &alloc::format!("revocation snapshot cannot certify {field}: {reason:?}"),
                ));
            }
        }
    }
    Ok(())
}

/// Authenticate a plaintext API token against `records`, enforcing constant-time
/// digest verification, expiry, record revocation, optional `revocation_view_core`
/// snapshot checks on both `token_id` and `owner`, role permission, and repository scope.
///
/// # Errors
/// Refuses malformed/unmatched tokens, expired or revoked tokens, untrusted/revoked
/// revocation snapshots, insufficient token roles, and out-of-scope repositories.
pub fn verify_api_token(
    input: &super::VerifyApiTokenInput<'_>,
) -> crate::types::CoreResult<super::ApiTokenAuthResult> {
    let candidate_digest = super::issue::hash_api_token(input.plaintext)?;

    let mut matched: Option<&super::ApiTokenRecord> = None;
    let mut any_matching_revoked = false;
    for record in input.records {
        if constant_time_eq(record.digest_blake3.as_bytes(), candidate_digest.as_bytes()) {
            if record.revoked_at_ms.is_some() {
                any_matching_revoked = true;
            }
            if matched.is_none() {
                matched = Some(record);
            }
        }
    }

    let record = matched.ok_or_else(|| {
        crate::support::refusal(
            "fleet_token_invalid",
            "token",
            "api token does not match any active record",
        )
    })?;

    if any_matching_revoked || record.revoked_at_ms.is_some() {
        return Err(crate::support::refusal(
            "fleet_token_revoked",
            "revoked_at_ms",
            "api token has been revoked",
        ));
    }
    if input.now_ms >= record.expires_ms {
        return Err(crate::support::refusal(
            "fleet_token_expired",
            "expires_ms",
            "api token has expired",
        ));
    }
    if let Some(snapshot) = input.revocation_snapshot {
        check_revocation_snapshot(record, input.now_ms, snapshot)?;
    }
    if !role_permits(record.role, input.action) {
        return Err(crate::support::refusal(
            "fleet_token_forbidden",
            "role",
            "api token role does not permit requested action",
        ));
    }
    if let Some(repo) = input.repository
        && !record
            .allowed_repos
            .iter()
            .any(|pattern| repo_matches_scope(repo, pattern))
    {
        return Err(crate::support::refusal(
            "fleet_token_repo_denied",
            "repository",
            "api token is not scoped for requested repository",
        ));
    }

    Ok(super::ApiTokenAuthResult {
        token_id: record.token_id.clone(),
        owner: record.owner.clone(),
        role: record.role,
    })
}

/// Mark an [`super::ApiTokenRecord`] as revoked at `now_ms`.
///
/// # Errors
/// Refuses already-revoked token records.
pub fn revoke_api_token(
    record: &super::ApiTokenRecord,
    now_ms: u64,
) -> crate::types::CoreResult<super::ApiTokenRecord> {
    if record.revoked_at_ms.is_some() {
        return Err(crate::support::refusal(
            "fleet_token_already_revoked",
            "revoked_at_ms",
            "api token is already revoked",
        ));
    }
    let mut updated = record.clone();
    updated.revoked_at_ms = Some(now_ms);
    Ok(updated)
}
