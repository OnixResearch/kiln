//! Pure `no_std + alloc` scoped, revocable API tokens and PR contributor approval gates.
//!
//! All functions here are pure state transitions and verifications over
//! recorded snapshots and caller-supplied timestamps; shells own token stores,
//! CSPRNG token generation, revocation snapshot delivery, and HTTP/CLI surfaces.

mod check;
mod gate;
mod issue;
#[cfg(test)]
mod suite;

pub use self::check::{repo_matches_scope, revoke_api_token, role_permits, verify_api_token};
pub use self::gate::{create_pr_approval, decide_pr_approval, evaluate_pr_trust};
pub use self::issue::{hash_api_token, mint_api_token_record};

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

pub(super) const MAX_TOKEN_OWNER_BYTES: usize = crate::admission::MAX_ADMISSION_ACTOR_BYTES;
pub(super) const MAX_TOKEN_REPO_BYTES: usize = 256;
pub(super) const MAX_PR_FIELD_BYTES: usize = 256;
pub(super) const MILLIS_PER_SECOND: u64 = 1_000;

pub(super) const API_TOKEN_HASH_DOMAIN: &str = "kiln.fleet.api_token.hash.v1";
pub(super) const API_TOKEN_ID_DOMAIN: &str = "kiln.fleet.api_token.id.v1";
pub(super) const PR_APPROVAL_ID_DOMAIN: &str = "kiln.fleet.pr_approval.id.v1";

/// Authorization role bound to an API token.
#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TokenRole {
    Admin,
    RepoWriter,
    PrAuthor,
    ReadOnly,
}

impl TokenRole {
    pub(super) const fn as_tag(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::RepoWriter => "repo_writer",
            Self::PrAuthor => "pr_author",
            Self::ReadOnly => "read_only",
        }
    }
}

/// Fleet/CI action checked against a token's role.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApiTokenRecord {
    pub token_id: alloc::string::String,
    pub label: alloc::string::String,
    pub owner: alloc::string::String,
    pub role: TokenRole,
    pub allowed_repos: alloc::vec::Vec<alloc::string::String>,
    pub digest_blake3: alloc::string::String,
    pub created_ms: u64,
    pub expires_ms: u64,
    pub revoked_at_ms: Option<u64>,
}

/// Caller-supplied specification for minting an [`ApiTokenRecord`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApiTokenMintSpec {
    pub label: alloc::string::String,
    pub owner: alloc::string::String,
    pub role: TokenRole,
    pub allowed_repos: alloc::vec::Vec<alloc::string::String>,
    pub ttl_secs: Option<u64>,
}

/// Verified token identity returned by [`verify_api_token`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ApiTokenAuthResult {
    pub token_id: alloc::string::String,
    pub owner: alloc::string::String,
    pub role: TokenRole,
}

/// Typed input for [`verify_api_token`].
#[derive(Clone, Copy, Debug)]
pub struct VerifyApiTokenInput<'a> {
    pub plaintext: &'a str,
    pub records: &'a [ApiTokenRecord],
    pub action: ApiTokenAction,
    pub repository: Option<&'a str>,
    pub now_ms: u64,
    pub revocation_snapshot: Option<&'a revocation_view_core::RevocationSnapshot>,
}

/// Forge contributor relationship for pull-request trust evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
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
    pub(super) const fn as_tag(self) -> &'static str {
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrApprovalStatus {
    Pending,
    Approved,
    Rejected,
}

/// Candidate-bound approval record for a pull request from an untrusted contributor.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PrApprovalRecord {
    pub approval_id: alloc::string::String,
    pub repository: alloc::string::String,
    pub pull_request_number: u64,
    pub candidate_id: alloc::string::String,
    pub revision: alloc::string::String,
    pub author: alloc::string::String,
    pub association: AuthorAssociation,
    pub status: PrApprovalStatus,
    pub decided_by: Option<alloc::string::String>,
    pub decided_ms: Option<u64>,
    pub reason: Option<alloc::string::String>,
    pub created_ms: u64,
}

/// Typed input for [`create_pr_approval`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CreatePrApprovalInput<'a> {
    pub repository: &'a str,
    pub pull_request_number: u64,
    pub candidate_id: &'a str,
    pub revision: &'a str,
    pub author: &'a str,
    pub association: AuthorAssociation,
    pub now_ms: u64,
}

/// Typed input for [`decide_pr_approval`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DecidePrApprovalInput<'a> {
    pub approver: &'a str,
    pub approver_role: TokenRole,
    pub expected_candidate_id: &'a str,
    pub approve: bool,
    pub reason: Option<&'a str>,
    pub now_ms: u64,
}
