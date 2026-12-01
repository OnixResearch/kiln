//! Pure `no_std + alloc` scoped, revocable API tokens and PR contributor approval gates.
//!
//! All functions here are pure state transitions and verifications over
//! recorded snapshots and caller-supplied timestamps; shells own token stores,
//! CSPRNG token generation, revocation snapshot delivery, and HTTP/CLI surfaces.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use revocation_view_core::{
    CurrentnessRequirement, LookupDecision, RevocationSnapshot, UnixTime,
    lookup as lookup_revocation,
};
use serde::{Deserialize, Serialize};

use super::admission::derive_revocation_entry;
use super::{bounded_line, bounded_token, content_identity, push_field, refusal};
use crate::types::CoreResult;

/// Required plaintext prefix for Kiln API tokens.
pub const API_TOKEN_PREFIX: &str = "kiln_";
/// Minimum plaintext byte length for an API token.
pub const MIN_API_TOKEN_BYTES: usize = 24;
/// Maximum plaintext byte length for an API token.
pub const MAX_API_TOKEN_BYTES: usize = 256;
/// Maximum UTF-8 byte length for a token label.
pub const MAX_TOKEN_LABEL_BYTES: usize = 128;
/// Maximum repository scope patterns attached to a single token.
pub const MAX_TOKEN_REPOS: usize = 32;
/// Default token time-to-live in seconds (30 days).
pub const DEFAULT_TOKEN_TTL_SECS: u64 = 30 * 86_400;
/// Maximum token time-to-live in seconds (365 days).
pub const MAX_TOKEN_TTL_SECS: u64 = 365 * 86_400;
/// Minimum token time-to-live in seconds (1 minute).
pub const MIN_TOKEN_TTL_SECS: u64 = 60;
/// Maximum UTF-8 byte length for a PR approval/rejection reason.
pub const MAX_APPROVAL_REASON_BYTES: usize = 256;

const MAX_TOKEN_OWNER_BYTES: usize = super::admission::MAX_ADMISSION_ACTOR_BYTES;
const MAX_TOKEN_REPO_BYTES: usize = 256;
const MAX_PR_FIELD_BYTES: usize = 256;
const MILLIS_PER_SECOND: u64 = 1_000;

const API_TOKEN_HASH_DOMAIN: &str = "kiln.fleet.api_token.hash.v1";
const API_TOKEN_ID_DOMAIN: &str = "kiln.fleet.api_token.id.v1";
const PR_APPROVAL_ID_DOMAIN: &str = "kiln.fleet.pr_approval.id.v1";

/// Authorization role bound to an API token.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenRole {
    Admin,
    RepoWriter,
    PrAuthor,
    ReadOnly,
}

impl TokenRole {
    const fn as_tag(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::RepoWriter => "repo_writer",
            Self::PrAuthor => "pr_author",
            Self::ReadOnly => "read_only",
        }
    }
}

/// Fleet/CI action checked against a token's role.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApiTokenAction {
    ReadFleet,
    ManageClaims,
    TriggerBuild,
    ManageEffects,
    ApprovePr,
    ManageTokens,
    AdminControl,
    WorkMutate,
    CairnWrite,
    ProjectManage,
    PaneObserve,
    PaneControl,
}

/// Persisted metadata and BLAKE3 digest for one minted API token.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApiTokenRecord {
    pub token_id: String,
    pub label: String,
    pub owner: String,
    pub role: TokenRole,
    pub allowed_repos: Vec<String>,
    pub digest_blake3: String,
    pub created_ms: u64,
    pub expires_ms: u64,
    pub revoked_at_ms: Option<u64>,
}

/// Caller-supplied specification for minting an [`ApiTokenRecord`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApiTokenMintSpec {
    pub label: String,
    pub owner: String,
    pub role: TokenRole,
    pub allowed_repos: Vec<String>,
    pub ttl_secs: Option<u64>,
}

/// Verified token identity returned by [`verify_api_token`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApiTokenAuthResult {
    pub token_id: String,
    pub owner: String,
    pub role: TokenRole,
}

/// Forge contributor relationship for pull-request trust evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthorAssociation {
    Owner,
    Member,
    Collaborator,
    Contributor,
    FirstTimeContributor,
    None,
}

impl AuthorAssociation {
    const fn as_tag(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Member => "member",
            Self::Collaborator => "collaborator",
            Self::Contributor => "contributor",
            Self::FirstTimeContributor => "first_time_contributor",
            Self::None => "none",
        }
    }
}

/// Approval state for an untrusted pull-request candidate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrApprovalStatus {
    Pending,
    Approved,
    Rejected,
}

/// Candidate-bound approval record for a pull request from an untrusted contributor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrApprovalRecord {
    pub approval_id: String,
    pub repository: String,
    pub pull_request_number: u64,
    pub candidate_id: String,
    pub revision: String,
    pub author: String,
    pub association: AuthorAssociation,
    pub status: PrApprovalStatus,
    pub decided_by: Option<String>,
    pub decided_ms: Option<u64>,
    pub reason: Option<String>,
    pub created_ms: u64,
}

/// Return `true` when `role` permits `action`.
#[must_use]
pub const fn role_permits(role: TokenRole, action: ApiTokenAction) -> bool {
    match role {
        TokenRole::Admin => true,
        TokenRole::RepoWriter => matches!(
            action,
            ApiTokenAction::ReadFleet
                | ApiTokenAction::ManageClaims
                | ApiTokenAction::TriggerBuild
                | ApiTokenAction::ManageEffects
                | ApiTokenAction::ApprovePr
                | ApiTokenAction::WorkMutate
                | ApiTokenAction::CairnWrite
                | ApiTokenAction::PaneObserve
                | ApiTokenAction::PaneControl
        ),
        TokenRole::PrAuthor => matches!(
            action,
            ApiTokenAction::ReadFleet
                | ApiTokenAction::ManageClaims
                | ApiTokenAction::TriggerBuild
                | ApiTokenAction::PaneObserve
                | ApiTokenAction::CairnWrite
        ),
        TokenRole::ReadOnly => matches!(
            action,
            ApiTokenAction::ReadFleet | ApiTokenAction::PaneObserve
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

fn is_valid_repository(repository: &str) -> bool {
    !repository.is_empty()
        && repository.len() <= MAX_TOKEN_REPO_BYTES
        && repository.split_once('/').is_some_and(|(owner, name)| {
            repository_part(owner) && repository_part(name) && !name.contains('/')
        })
}

fn is_valid_repo_pattern(pattern: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    if let Some(prefix) = pattern.strip_suffix("/*") {
        return pattern.len() <= MAX_TOKEN_REPO_BYTES && repository_part(prefix);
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
        return pattern.len() <= MAX_TOKEN_REPO_BYTES
            && repository_part(prefix)
            && repository
                .split_once('/')
                .is_some_and(|(owner, _)| owner.eq_ignore_ascii_case(prefix));
    }
    is_valid_repository(pattern) && repository.eq_ignore_ascii_case(pattern)
}

/// Validate and hash a plaintext API token into a domain-tagged BLAKE3 hex digest.
///
/// # Errors
/// Refuses tokens missing the `kiln_` prefix, outside `MIN_API_TOKEN_BYTES..=MAX_API_TOKEN_BYTES`,
/// or containing whitespace, control characters, or non-ASCII bytes.
pub fn hash_api_token(plaintext: &str) -> CoreResult<String> {
    if !plaintext.starts_with(API_TOKEN_PREFIX) {
        return Err(refusal(
            "fleet_token_prefix",
            "token",
            "api token must start with the required prefix",
        ));
    }
    if plaintext.len() < MIN_API_TOKEN_BYTES || !bounded_token(plaintext, MAX_API_TOKEN_BYTES) {
        return Err(refusal(
            "fleet_token_format",
            "token",
            "api token must be bounded ASCII graphic text within length bounds",
        ));
    }
    let mut bytes = Vec::new();
    push_field(&mut bytes, API_TOKEN_HASH_DOMAIN, "domain")?;
    push_field(&mut bytes, plaintext, "token")?;
    Ok(content_identity(&bytes)?.as_str().to_string())
}

/// Validate `spec` and `plaintext_token` and mint a new [`ApiTokenRecord`].
///
/// # Errors
/// Refuses invalid token format, invalid label/owner/repository patterns, excess
/// repository scopes, out-of-range TTL, or timestamp overflow.
pub fn mint_api_token_record(
    spec: &ApiTokenMintSpec,
    plaintext_token: &str,
    now_ms: u64,
) -> CoreResult<ApiTokenRecord> {
    if !bounded_line(&spec.label, MAX_TOKEN_LABEL_BYTES) {
        return Err(refusal(
            "fleet_token_label",
            "label",
            "token label must be non-empty single-line text within byte bound",
        ));
    }
    if !bounded_line(&spec.owner, MAX_TOKEN_OWNER_BYTES) {
        return Err(refusal(
            "fleet_token_owner",
            "owner",
            "token owner must be non-empty single-line text within byte bound",
        ));
    }
    if spec.allowed_repos.len() > MAX_TOKEN_REPOS {
        return Err(refusal(
            "fleet_token_repos_limit",
            "allowed_repos",
            "allowed_repos exceeds maximum repository scope count",
        ));
    }
    for pattern in &spec.allowed_repos {
        if !is_valid_repo_pattern(pattern) {
            return Err(refusal(
                "fleet_token_repo_pattern",
                "allowed_repos",
                "repository scope pattern must be `owner/repo`, `owner/*`, or `*`",
            ));
        }
    }

    let ttl_secs = spec.ttl_secs.unwrap_or(DEFAULT_TOKEN_TTL_SECS);
    if !(MIN_TOKEN_TTL_SECS..=MAX_TOKEN_TTL_SECS).contains(&ttl_secs) {
        return Err(refusal(
            "fleet_token_ttl",
            "ttl_secs",
            "token TTL must be within configured minimum and maximum bounds",
        ));
    }
    let ttl_ms = ttl_secs.checked_mul(MILLIS_PER_SECOND).ok_or_else(|| {
        refusal(
            "fleet_token_ttl_overflow",
            "ttl_secs",
            "token TTL overflows milliseconds",
        )
    })?;
    let expires_ms = now_ms.checked_add(ttl_ms).ok_or_else(|| {
        refusal(
            "fleet_token_expiry_overflow",
            "now_ms",
            "token expiry overflows u64",
        )
    })?;

    let digest_blake3 = hash_api_token(plaintext_token)?;

    let mut id_bytes = Vec::new();
    push_field(&mut id_bytes, API_TOKEN_ID_DOMAIN, "domain")?;
    push_field(&mut id_bytes, &digest_blake3, "digest_blake3")?;
    push_field(&mut id_bytes, &spec.owner, "owner")?;
    push_field(&mut id_bytes, &spec.label, "label")?;
    push_field(&mut id_bytes, spec.role.as_tag(), "role")?;
    push_field(&mut id_bytes, &now_ms.to_string(), "created_ms")?;
    push_field(&mut id_bytes, &expires_ms.to_string(), "expires_ms")?;
    let token_id = content_identity(&id_bytes)?.as_str().to_string();

    Ok(ApiTokenRecord {
        token_id,
        label: spec.label.clone(),
        owner: spec.owner.clone(),
        role: spec.role,
        allowed_repos: spec.allowed_repos.clone(),
        digest_blake3,
        created_ms: now_ms,
        expires_ms,
        revoked_at_ms: None,
    })
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&lhs, &rhs) in left.iter().zip(right.iter()) {
        diff |= lhs ^ rhs;
    }
    core::hint::black_box(diff) == 0
}

/// Authenticate a plaintext API token against `records`, enforcing constant-time
/// digest verification, expiry, record revocation, optional `revocation_view_core`
/// snapshot checks on both `token_id` and `owner`, role permission, and repository scope.
///
/// # Errors
/// Refuses malformed/unmatched tokens, expired or revoked tokens, untrusted/revoked
/// revocation snapshots, insufficient token roles, and out-of-scope repositories.
pub fn verify_api_token(
    plaintext: &str,
    records: &[ApiTokenRecord],
    action: ApiTokenAction,
    repository: Option<&str>,
    now_ms: u64,
    revocation_snapshot: Option<&RevocationSnapshot>,
) -> CoreResult<ApiTokenAuthResult> {
    let candidate_digest = hash_api_token(plaintext)?;

    let mut matched: Option<&ApiTokenRecord> = None;
    for record in records {
        if constant_time_eq(record.digest_blake3.as_bytes(), candidate_digest.as_bytes())
            && matched.is_none()
        {
            matched = Some(record);
        }
    }

    let record = matched.ok_or_else(|| {
        refusal(
            "fleet_token_invalid",
            "token",
            "api token does not match any active record",
        )
    })?;

    if record.revoked_at_ms.is_some() {
        return Err(refusal(
            "fleet_token_revoked",
            "revoked_at_ms",
            "api token has been revoked",
        ));
    }

    if now_ms >= record.expires_ms {
        return Err(refusal(
            "fleet_token_expired",
            "expires_ms",
            "api token has expired",
        ));
    }

    if let Some(snapshot) = revocation_snapshot {
        let requirement = CurrentnessRequirement {
            source: snapshot.source(),
            minimum_generation: snapshot.generation(),
            current_time: UnixTime::from_seconds(now_ms / MILLIS_PER_SECOND),
        };
        for (field, subject) in [
            ("token_id", record.token_id.as_str()),
            ("owner", record.owner.as_str()),
        ] {
            let entry = derive_revocation_entry(subject, 0)
                .map_err(|err| refusal(&err.code, field, &err.message))?;
            match lookup_revocation(snapshot, requirement, entry) {
                LookupDecision::NotRevoked => {}
                LookupDecision::Revoked => {
                    return Err(refusal(
                        "fleet_token_revoked",
                        field,
                        "api token or owner is revoked in revocation snapshot",
                    ));
                }
                LookupDecision::Unknown(reason) => {
                    return Err(refusal(
                        "fleet_revocation_view_untrusted",
                        "revocation_snapshot",
                        &format!("revocation snapshot cannot certify {field}: {reason:?}"),
                    ));
                }
            }
        }
    }

    if !role_permits(record.role, action) {
        return Err(refusal(
            "fleet_token_forbidden",
            "role",
            "api token role does not permit requested action",
        ));
    }

    if let Some(repo) = repository
        && !record
            .allowed_repos
            .iter()
            .any(|pattern| repo_matches_scope(repo, pattern))
    {
        return Err(refusal(
            "fleet_token_repo_denied",
            "repository",
            "api token is not scoped for requested repository",
        ));
    }

    Ok(ApiTokenAuthResult {
        token_id: record.token_id.clone(),
        owner: record.owner.clone(),
        role: record.role,
    })
}

/// Mark an [`ApiTokenRecord`] as revoked at `now_ms`.
///
/// # Errors
/// Refuses already-revoked token records.
pub fn revoke_api_token(record: &ApiTokenRecord, now_ms: u64) -> CoreResult<ApiTokenRecord> {
    if record.revoked_at_ms.is_some() {
        return Err(refusal(
            "fleet_token_already_revoked",
            "revoked_at_ms",
            "api token is already revoked",
        ));
    }
    let mut updated = record.clone();
    updated.revoked_at_ms = Some(now_ms);
    Ok(updated)
}

/// Evaluate whether a pull-request author association is auto-trusted.
#[must_use]
pub fn evaluate_pr_trust(association: AuthorAssociation, trusted: &[AuthorAssociation]) -> bool {
    association != AuthorAssociation::None && trusted.contains(&association)
}

/// Create a pending [`PrApprovalRecord`] bound to an exact `candidate_id` and `revision`.
///
/// # Errors
/// Refuses malformed repository names, zero PR numbers, or invalid/oversized
/// candidate, revision, or author strings.
pub fn create_pr_approval(
    repository: &str,
    pull_request_number: u64,
    candidate_id: &str,
    revision: &str,
    author: &str,
    association: AuthorAssociation,
    now_ms: u64,
) -> CoreResult<PrApprovalRecord> {
    if !is_valid_repository(repository) {
        return Err(refusal(
            "fleet_pr_approval_repository",
            "repository",
            "repository must be a valid `owner/repo` slug",
        ));
    }
    if pull_request_number == 0 {
        return Err(refusal(
            "fleet_pr_approval_number",
            "pull_request_number",
            "pull request number must be positive",
        ));
    }
    if !bounded_token(candidate_id, MAX_PR_FIELD_BYTES) {
        return Err(refusal(
            "fleet_pr_approval_candidate",
            "candidate_id",
            "candidate_id must be bounded ASCII graphic text",
        ));
    }
    if !bounded_token(revision, MAX_PR_FIELD_BYTES) {
        return Err(refusal(
            "fleet_pr_approval_revision",
            "revision",
            "revision must be bounded ASCII graphic text",
        ));
    }
    if !bounded_line(author, MAX_TOKEN_OWNER_BYTES) {
        return Err(refusal(
            "fleet_pr_approval_author",
            "author",
            "author must be non-empty single-line text within byte bound",
        ));
    }

    let mut id_bytes = Vec::new();
    push_field(&mut id_bytes, PR_APPROVAL_ID_DOMAIN, "domain")?;
    push_field(
        &mut id_bytes,
        &repository.to_ascii_lowercase(),
        "repository",
    )?;
    push_field(
        &mut id_bytes,
        &pull_request_number.to_string(),
        "pull_request_number",
    )?;
    push_field(&mut id_bytes, candidate_id, "candidate_id")?;
    push_field(&mut id_bytes, revision, "revision")?;
    push_field(&mut id_bytes, author, "author")?;
    push_field(&mut id_bytes, association.as_tag(), "association")?;
    push_field(&mut id_bytes, &now_ms.to_string(), "created_ms")?;
    let approval_id = content_identity(&id_bytes)?.as_str().to_string();

    Ok(PrApprovalRecord {
        approval_id,
        repository: repository.to_string(),
        pull_request_number,
        candidate_id: candidate_id.to_string(),
        revision: revision.to_string(),
        author: author.to_string(),
        association,
        status: PrApprovalStatus::Pending,
        decided_by: None,
        decided_ms: None,
        reason: None,
        created_ms: now_ms,
    })
}

/// Decide a pending [`PrApprovalRecord`], requiring `Admin | RepoWriter` role and
/// an exact `expected_candidate_id` match to prevent TOCTOU approval across pushed commits.
///
/// # Errors
/// Refuses unauthorized approver roles, invalid approver or reason text, already-decided
/// records, and stale `expected_candidate_id` values.
pub fn decide_pr_approval(
    record: &PrApprovalRecord,
    approver: &str,
    approver_role: TokenRole,
    expected_candidate_id: &str,
    approve: bool,
    reason: Option<&str>,
    now_ms: u64,
) -> CoreResult<PrApprovalRecord> {
    if !matches!(approver_role, TokenRole::Admin | TokenRole::RepoWriter) {
        return Err(refusal(
            "fleet_pr_approval_forbidden",
            "approver_role",
            "approver role must be admin or repo_writer",
        ));
    }
    if !bounded_line(approver, MAX_TOKEN_OWNER_BYTES) {
        return Err(refusal(
            "fleet_pr_approval_approver",
            "approver",
            "approver must be non-empty single-line text within byte bound",
        ));
    }
    if record.status != PrApprovalStatus::Pending {
        return Err(refusal(
            "fleet_pr_approval_already_decided",
            "status",
            "pr approval record has already been decided",
        ));
    }
    if !bounded_token(expected_candidate_id, MAX_PR_FIELD_BYTES)
        || record.candidate_id != expected_candidate_id
    {
        return Err(refusal(
            "fleet_pr_approval_candidate_mismatch",
            "expected_candidate_id",
            "expected candidate_id does not match approval record candidate_id",
        ));
    }
    if let Some(reason_text) = reason
        && !bounded_line(reason_text, MAX_APPROVAL_REASON_BYTES)
    {
        return Err(refusal(
            "fleet_pr_approval_reason",
            "reason",
            "approval reason must be non-empty single-line text within byte bound",
        ));
    }

    let mut updated = record.clone();
    updated.status = if approve {
        PrApprovalStatus::Approved
    } else {
        PrApprovalStatus::Rejected
    };
    updated.decided_by = Some(approver.to_string());
    updated.decided_ms = Some(now_ms);
    updated.reason = reason.map(ToString::to_string);
    Ok(updated)
}

#[cfg(test)]
#[path = "tokens_tests.rs"]
mod tests;
