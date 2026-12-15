//! Pure `no_std + alloc` sealed authorization witness for impure workflow effects.
//!
//! Imperative effect shells accept [`AuthorizedEffect`] — never a `trusted: bool`
//! flag — and [`AuthorizedEffect`] intentionally does NOT implement `Deserialize`,
//! so witnesses can only be minted by [`authorize_effect`] after proving:
//! 1. Trusted canonical ref (rejects forks and untrusted refs),
//! 2. Reviewed policy matching the ref + explicit approval where configured,
//! 3. Green exact-candidate dependencies,
//! 4. Active scoped workload identity bound to `(repository, canonical_ref, effect_name, audience)`,
//! 5. Active fenced resource lease(s) matching the current authority fence generation,
//! 6. Zero secrets present in Nix eval inputs, step properties, or persisted log metadata.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::num::NonZeroU32;

use serde::{Deserialize, Serialize};

use crate::types::{ContentId, Diagnostic, encode_framed_parts};

use super::{
    MAX_ATTR_PATH_BYTES, branch_matches_patterns, non_empty_trimmed_text, valid_repository,
};

/// Maximum UTF-8 byte length for an effect target identifier.
pub const MAX_EFFECT_TARGET_BYTES: usize = 128;
/// Maximum UTF-8 byte length for a workload identity subject or audience.
pub const MAX_WORKLOAD_FIELD_BYTES: usize = 256;
/// Maximum required dependencies checked by one [`authorize_effect`] call.
pub const MAX_REQUIRED_DEPENDENCIES: usize = 64;
/// Maximum required resource leases bound to one [`AuthorizedEffect`].
pub const MAX_REQUIRED_RESOURCE_LEASES: usize = 32;
/// Maximum entries permitted per metadata map checked for secret leakage.
pub const MAX_SURFACE_METADATA_ENTRIES: usize = 128;

const AUTHORIZED_EFFECT_DOMAIN: &[u8] = b"kiln.ci.authorized-effect.v1";

const FORBIDDEN_KEY_SUBSTRINGS: &[&str] = &[
    "secret",
    "token",
    "password",
    "passwd",
    "private_key",
    "private-key",
    "api_key",
    "api-key",
    "credential",
    "auth_header",
    "authorization",
    "signing_key",
    "signing-key",
    "bearer",
];

const FORBIDDEN_VALUE_SUBSTRINGS: &[&str] = &[
    "ghp_",
    "gho_",
    "ghs_",
    "github_pat_",
    "sk-",
    "AKIA",
    "-----BEGIN ",
    "Bearer ",
];

/// Explicit source trust provenance for an effect request (never a boolean flag).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SourceTrustFact {
    /// Commit on a trusted canonical reference in the owning repository.
    TrustedCanonicalRef {
        repository: String,
        canonical_ref: String,
    },
    /// Pull request originating from a fork repository (always denied for effects).
    ForkPullRequest {
        source_repository: String,
        target_repository: String,
        pull_request_number: u64,
    },
    /// Any other untrusted reference (unreviewed PR, detached untrusted ref, etc.).
    UntrustedRef {
        repository: String,
        ref_name: String,
        reason: String,
    },
}

/// Terminal or non-terminal outcome of an exact-candidate dependency check.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyOutcome {
    Green,
    Failed,
    Pending,
    Skipped,
    Unknown,
}

/// Recorded outcome of one required build/check dependency for a candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CandidateDependencyEvidence {
    pub dependency_name: String,
    pub candidate_id: ContentId,
    pub outcome: DependencyOutcome,
}

/// Reviewed repository policy snapshot authorizing an effect class.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReviewedPolicyEvidence {
    pub policy_digest: ContentId,
    pub reviewed: bool,
    pub allowed_ref_patterns: Vec<String>,
    pub allowed_audiences: Vec<String>,
    pub approval_required: bool,
}

/// Explicit operator/reviewer approval bound to an exact candidate and effect.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectApprovalEvidence {
    pub approval_digest: ContentId,
    pub candidate_id: ContentId,
    pub effect_name: String,
    pub approved_by: String,
}

/// Scoped short-lived workload identity minted for a single authorized effect.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScopedWorkloadIdentity {
    pub subject: String,
    pub audience: String,
    pub repository: String,
    pub canonical_ref: String,
    pub effect_name: String,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
}

/// Resource lock discipline required by an impure effect.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum EffectLockMode {
    Exclusive,
    Counting { limit: NonZeroU32 },
}

/// Named resource lease required before an effect may run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequiredResourceLease {
    pub resource: String,
    pub mode: EffectLockMode,
}

/// Authority-observed proof of one fenced resource lease at authorization time.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FencedResourceLeaseProof {
    pub lease_identity: ContentId,
    pub resource: String,
    pub mode: EffectLockMode,
    pub lease_fence: u64,
    pub current_authority_fence: u64,
    pub expires_at_ms: u64,
    pub active: bool,
}

/// Surface inspected to guarantee secrets never leak into eval/properties/logs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectMetadataSurface {
    EvalInputs,
    StepProperties,
    LogMetadata,
}

/// Non-secret metadata surfaces inspected by [`authorize_effect`] before dispatch.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectSurfaceMetadata {
    pub eval_inputs: BTreeMap<String, String>,
    pub step_properties: BTreeMap<String, String>,
    pub log_metadata: BTreeMap<String, String>,
    /// Secret values/handles known to the caller that MUST NEVER appear in any
    /// inspected surface (never echoed in diagnostics or witnesses).
    pub forbidden_secret_values: Vec<String>,
}

/// Complete set of pure facts submitted to [`authorize_effect`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EffectAuthorizationRequest {
    pub repository: String,
    pub candidate_id: ContentId,
    pub effect_name: String,
    pub attr_path: String,
    pub drv_hash: String,
    pub target_id: String,
    pub now_ms: u64,
    pub source_trust: SourceTrustFact,
    pub policy: ReviewedPolicyEvidence,
    pub approval: Option<EffectApprovalEvidence>,
    pub required_dependencies: Vec<String>,
    pub dependency_evidence: Vec<CandidateDependencyEvidence>,
    pub workload_identity: ScopedWorkloadIdentity,
    pub required_leases: Vec<RequiredResourceLease>,
    pub lease_proofs: Vec<FencedResourceLeaseProof>,
    pub surface_metadata: EffectSurfaceMetadata,
}

/// Typed denial reason returned by [`authorize_effect`] before any side effect.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EffectDenial {
    ForkPullRequestDenied {
        source_repository: String,
        target_repository: String,
        pull_request_number: u64,
    },
    UntrustedSource {
        repository: String,
        ref_name: String,
        reason: String,
    },
    RepositoryMismatch {
        expected: String,
        actual: String,
    },
    PolicyNotReviewed,
    RefNotAllowedByPolicy {
        canonical_ref: String,
    },
    MissingDependencyEvidence {
        dependency_name: String,
    },
    DependencyNotGreen {
        dependency_name: String,
        outcome: DependencyOutcome,
    },
    DependencyCandidateMismatch {
        dependency_name: String,
        expected: ContentId,
        actual: ContentId,
    },
    ApprovalRequired,
    ApprovalMismatch {
        reason: String,
    },
    InvalidWorkloadIdentity {
        reason: String,
    },
    WorkloadIdentityExpired {
        expires_at_ms: u64,
        now_ms: u64,
    },
    MissingRequiredLease {
        resource: String,
    },
    InactiveOrExpiredLease {
        resource: String,
        expires_at_ms: u64,
        now_ms: u64,
    },
    StaleFence {
        resource: String,
        lease_fence: u64,
        current_authority_fence: u64,
    },
    LeaseModeMismatch {
        resource: String,
        expected: EffectLockMode,
        actual: EffectLockMode,
    },
    SecretLeakDetected {
        surface: EffectMetadataSurface,
        key: String,
    },
    InvalidRequest(Diagnostic),
}

/// Sealed compile-time authorization witness for one impure workflow effect.
///
/// All fields are private and this type intentionally does NOT implement
/// `Deserialize`. Imperative effect shells MUST require `&AuthorizedEffect`
/// rather than a `trusted: bool` flag.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AuthorizedEffect {
    operation_id: ContentId,
    repository: String,
    canonical_ref: String,
    candidate_id: ContentId,
    effect_name: String,
    attr_path: String,
    drv_hash: String,
    target_id: String,
    workload_identity: ScopedWorkloadIdentity,
    active_leases: Vec<FencedResourceLeaseProof>,
    policy_digest: ContentId,
    approval_digest: Option<ContentId>,
    highest_fence: u64,
}

impl AuthorizedEffect {
    /// Deterministic BLAKE3 operation identity for reserve-before-send and read-back.
    #[must_use]
    pub fn operation_id(&self) -> &ContentId {
        &self.operation_id
    }

    /// Repository owning this authorized effect.
    #[must_use]
    pub fn repository(&self) -> &str {
        &self.repository
    }

    /// Trusted canonical reference bound to this witness.
    #[must_use]
    pub fn canonical_ref(&self) -> &str {
        &self.canonical_ref
    }

    /// Exact immutable candidate identity verified green before authorization.
    #[must_use]
    pub fn candidate_id(&self) -> &ContentId {
        &self.candidate_id
    }

    /// Declarative effect name.
    #[must_use]
    pub fn effect_name(&self) -> &str {
        &self.effect_name
    }

    /// Evaluated Nix attribute path for this effect.
    #[must_use]
    pub fn attr_path(&self) -> &str {
        &self.attr_path
    }

    /// Derivation hash bound to this effect invocation.
    #[must_use]
    pub fn drv_hash(&self) -> &str {
        &self.drv_hash
    }

    /// Destination / gateway target identifier enforcing fencing.
    #[must_use]
    pub fn target_id(&self) -> &str {
        &self.target_id
    }

    /// Verified scoped workload identity bound to this effect.
    #[must_use]
    pub fn workload_identity(&self) -> &ScopedWorkloadIdentity {
        &self.workload_identity
    }

    /// Verified active fenced resource leases bound to this effect.
    #[must_use]
    pub fn active_leases(&self) -> &[FencedResourceLeaseProof] {
        &self.active_leases
    }

    /// Reviewed policy digest under which this effect was authorized.
    #[must_use]
    pub fn policy_digest(&self) -> &ContentId {
        &self.policy_digest
    }

    /// Explicit approval digest if approval was supplied.
    #[must_use]
    pub fn approval_digest(&self) -> Option<&ContentId> {
        self.approval_digest.as_ref()
    }

    /// Highest active monotonic fence across all verified resource leases.
    #[must_use]
    pub const fn highest_fence(&self) -> u64 {
        self.highest_fence
    }
}

fn invalid(code: &str, field: &str, message: &str) -> EffectDenial {
    EffectDenial::InvalidRequest(Diagnostic::new(code, field, message))
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let haystack_bytes = haystack.as_bytes();
    let needle_bytes = needle.as_bytes();
    haystack_bytes.windows(needle_bytes.len()).any(|window| {
        window
            .iter()
            .zip(needle_bytes.iter())
            .all(|(left, right)| left.eq_ignore_ascii_case(right))
    })
}

fn validate_surface_map(
    surface: EffectMetadataSurface,
    entries: &BTreeMap<String, String>,
    forbidden_values: &[String],
) -> Result<(), EffectDenial> {
    if entries.len() > MAX_SURFACE_METADATA_ENTRIES {
        return Err(invalid(
            "effect_metadata_bound",
            "surface_metadata",
            "surface metadata exceeds MAX_SURFACE_METADATA_ENTRIES",
        ));
    }
    for (key, value) in entries {
        if FORBIDDEN_KEY_SUBSTRINGS
            .iter()
            .any(|needle| contains_ascii_case_insensitive(key, needle))
        {
            return Err(EffectDenial::SecretLeakDetected {
                surface,
                key: key.clone(),
            });
        }
        if FORBIDDEN_VALUE_SUBSTRINGS
            .iter()
            .any(|needle| value.contains(needle))
        {
            return Err(EffectDenial::SecretLeakDetected {
                surface,
                key: key.clone(),
            });
        }
        for secret in forbidden_values {
            if !secret.is_empty()
                && (value.contains(secret.as_str()) || key.contains(secret.as_str()))
            {
                return Err(EffectDenial::SecretLeakDetected {
                    surface,
                    key: key.clone(),
                });
            }
        }
    }
    Ok(())
}

fn validate_basic_request(request: &EffectAuthorizationRequest) -> Result<(), EffectDenial> {
    if !valid_repository(&request.repository) {
        return Err(invalid(
            "effect_auth_repository",
            "repository",
            "repository must be a valid owner/repo identifier",
        ));
    }
    request
        .candidate_id
        .validate()
        .map_err(EffectDenial::InvalidRequest)?;
    request
        .policy
        .policy_digest
        .validate()
        .map_err(EffectDenial::InvalidRequest)?;
    if !non_empty_trimmed_text(&request.effect_name) {
        return Err(invalid(
            "effect_auth_name",
            "effect_name",
            "effect_name must be non-empty, trimmed, and control-free",
        ));
    }
    if !non_empty_trimmed_text(&request.attr_path) || request.attr_path.len() > MAX_ATTR_PATH_BYTES
    {
        return Err(invalid(
            "effect_auth_attr_path",
            "attr_path",
            "attr_path must be non-empty and within MAX_ATTR_PATH_BYTES",
        ));
    }
    if !non_empty_trimmed_text(&request.drv_hash) {
        return Err(invalid(
            "effect_auth_drv_hash",
            "drv_hash",
            "drv_hash must be non-empty, trimmed, and control-free",
        ));
    }
    if !non_empty_trimmed_text(&request.target_id)
        || request.target_id.len() > MAX_EFFECT_TARGET_BYTES
    {
        return Err(invalid(
            "effect_auth_target_id",
            "target_id",
            "target_id must be non-empty and within MAX_EFFECT_TARGET_BYTES",
        ));
    }
    if request.required_dependencies.len() > MAX_REQUIRED_DEPENDENCIES {
        return Err(invalid(
            "effect_auth_deps_bound",
            "required_dependencies",
            "required_dependencies exceeds MAX_REQUIRED_DEPENDENCIES",
        ));
    }
    if request.required_leases.is_empty()
        || request.required_leases.len() > MAX_REQUIRED_RESOURCE_LEASES
    {
        return Err(invalid(
            "effect_auth_leases_bound",
            "required_leases",
            "impure effect must require between 1 and MAX_REQUIRED_RESOURCE_LEASES fenced leases",
        ));
    }
    Ok(())
}

fn verify_source_and_policy(request: &EffectAuthorizationRequest) -> Result<String, EffectDenial> {
    let canonical_ref = match &request.source_trust {
        SourceTrustFact::TrustedCanonicalRef {
            repository,
            canonical_ref,
        } => {
            if repository != &request.repository {
                return Err(EffectDenial::RepositoryMismatch {
                    expected: request.repository.clone(),
                    actual: repository.clone(),
                });
            }
            if !non_empty_trimmed_text(canonical_ref) {
                return Err(invalid(
                    "effect_auth_canonical_ref",
                    "source_trust.canonical_ref",
                    "canonical_ref must be non-empty, trimmed, and control-free",
                ));
            }
            canonical_ref.clone()
        }
        SourceTrustFact::ForkPullRequest {
            source_repository,
            target_repository,
            pull_request_number,
        } => {
            return Err(EffectDenial::ForkPullRequestDenied {
                source_repository: source_repository.clone(),
                target_repository: target_repository.clone(),
                pull_request_number: *pull_request_number,
            });
        }
        SourceTrustFact::UntrustedRef {
            repository,
            ref_name,
            reason,
        } => {
            return Err(EffectDenial::UntrustedSource {
                repository: repository.clone(),
                ref_name: ref_name.clone(),
                reason: reason.clone(),
            });
        }
    };

    if !request.policy.reviewed {
        return Err(EffectDenial::PolicyNotReviewed);
    }
    if !branch_matches_patterns(&canonical_ref, &request.policy.allowed_ref_patterns) {
        return Err(EffectDenial::RefNotAllowedByPolicy { canonical_ref });
    }
    Ok(canonical_ref)
}

fn verify_approval(
    request: &EffectAuthorizationRequest,
) -> Result<Option<ContentId>, EffectDenial> {
    if request.policy.approval_required && request.approval.is_none() {
        return Err(EffectDenial::ApprovalRequired);
    }
    let Some(approval) = &request.approval else {
        return Ok(None);
    };
    approval
        .approval_digest
        .validate()
        .map_err(EffectDenial::InvalidRequest)?;
    if approval.candidate_id != request.candidate_id {
        return Err(EffectDenial::ApprovalMismatch {
            reason: "approval candidate_id does not match exact candidate".to_string(),
        });
    }
    if approval.effect_name != request.effect_name {
        return Err(EffectDenial::ApprovalMismatch {
            reason: "approval effect_name does not match requested effect".to_string(),
        });
    }
    if !non_empty_trimmed_text(&approval.approved_by) {
        return Err(EffectDenial::ApprovalMismatch {
            reason: "approval approved_by must be non-empty".to_string(),
        });
    }
    Ok(Some(approval.approval_digest.clone()))
}

fn verify_dependencies(request: &EffectAuthorizationRequest) -> Result<(), EffectDenial> {
    let mut evidence_by_name: BTreeMap<&str, &CandidateDependencyEvidence> = BTreeMap::new();
    for ev in &request.dependency_evidence {
        if evidence_by_name
            .insert(ev.dependency_name.as_str(), ev)
            .is_some()
        {
            return Err(invalid(
                "effect_auth_duplicate_dependency",
                "dependency_evidence",
                "duplicate dependency evidence entry for the same dependency name",
            ));
        }
    }

    for dep in &request.required_dependencies {
        let Some(ev) = evidence_by_name.get(dep.as_str()) else {
            return Err(EffectDenial::MissingDependencyEvidence {
                dependency_name: dep.clone(),
            });
        };
        if ev.candidate_id != request.candidate_id {
            return Err(EffectDenial::DependencyCandidateMismatch {
                dependency_name: dep.clone(),
                expected: request.candidate_id.clone(),
                actual: ev.candidate_id.clone(),
            });
        }
        if ev.outcome != DependencyOutcome::Green {
            return Err(EffectDenial::DependencyNotGreen {
                dependency_name: dep.clone(),
                outcome: ev.outcome,
            });
        }
    }
    Ok(())
}

fn verify_workload_identity(
    request: &EffectAuthorizationRequest,
    canonical_ref: &str,
) -> Result<(), EffectDenial> {
    let id = &request.workload_identity;
    if !non_empty_trimmed_text(&id.subject) || id.subject.len() > MAX_WORKLOAD_FIELD_BYTES {
        return Err(EffectDenial::InvalidWorkloadIdentity {
            reason: "workload identity subject is empty or oversized".to_string(),
        });
    }
    if !non_empty_trimmed_text(&id.audience) || id.audience.len() > MAX_WORKLOAD_FIELD_BYTES {
        return Err(EffectDenial::InvalidWorkloadIdentity {
            reason: "workload identity audience is empty or oversized".to_string(),
        });
    }
    if !request.policy.allowed_audiences.contains(&id.audience) {
        return Err(EffectDenial::InvalidWorkloadIdentity {
            reason: "workload identity audience is not permitted by reviewed policy".to_string(),
        });
    }
    if id.repository != request.repository {
        return Err(EffectDenial::InvalidWorkloadIdentity {
            reason: "workload identity repository does not match effect repository".to_string(),
        });
    }
    if id.canonical_ref != canonical_ref {
        return Err(EffectDenial::InvalidWorkloadIdentity {
            reason: "workload identity canonical_ref does not match trusted ref".to_string(),
        });
    }
    if id.effect_name != request.effect_name {
        return Err(EffectDenial::InvalidWorkloadIdentity {
            reason: "workload identity effect_name does not match requested effect".to_string(),
        });
    }
    if id.issued_at_ms > request.now_ms {
        return Err(EffectDenial::InvalidWorkloadIdentity {
            reason: "workload identity issued_at_ms is in the future".to_string(),
        });
    }
    if id.expires_at_ms <= request.now_ms {
        return Err(EffectDenial::WorkloadIdentityExpired {
            expires_at_ms: id.expires_at_ms,
            now_ms: request.now_ms,
        });
    }
    Ok(())
}

fn verify_resource_leases(
    request: &EffectAuthorizationRequest,
) -> Result<(Vec<FencedResourceLeaseProof>, u64), EffectDenial> {
    let mut proofs_by_resource: BTreeMap<&str, &FencedResourceLeaseProof> = BTreeMap::new();
    for proof in &request.lease_proofs {
        proof
            .lease_identity
            .validate()
            .map_err(EffectDenial::InvalidRequest)?;
        if proofs_by_resource
            .insert(proof.resource.as_str(), proof)
            .is_some()
        {
            return Err(invalid(
                "effect_auth_duplicate_lease_proof",
                "lease_proofs",
                "duplicate lease proof for the same resource",
            ));
        }
    }

    let mut seen_required: BTreeSet<&str> = BTreeSet::new();
    let mut verified_leases = Vec::with_capacity(request.required_leases.len());
    let mut highest_fence = 0u64;

    for required in &request.required_leases {
        if !seen_required.insert(required.resource.as_str()) {
            return Err(invalid(
                "effect_auth_duplicate_required_lease",
                "required_leases",
                "duplicate required resource lease in authorization request",
            ));
        }
        let Some(proof) = proofs_by_resource.get(required.resource.as_str()) else {
            return Err(EffectDenial::MissingRequiredLease {
                resource: required.resource.clone(),
            });
        };
        if proof.mode != required.mode {
            return Err(EffectDenial::LeaseModeMismatch {
                resource: required.resource.clone(),
                expected: required.mode,
                actual: proof.mode,
            });
        }
        if !proof.active || proof.expires_at_ms <= request.now_ms {
            return Err(EffectDenial::InactiveOrExpiredLease {
                resource: required.resource.clone(),
                expires_at_ms: proof.expires_at_ms,
                now_ms: request.now_ms,
            });
        }
        if proof.lease_fence == 0 || proof.lease_fence != proof.current_authority_fence {
            return Err(EffectDenial::StaleFence {
                resource: required.resource.clone(),
                lease_fence: proof.lease_fence,
                current_authority_fence: proof.current_authority_fence,
            });
        }
        if proof.lease_fence > highest_fence {
            highest_fence = proof.lease_fence;
        }
        verified_leases.push((*proof).clone());
    }

    verified_leases.sort_by(|left, right| left.resource.cmp(&right.resource));
    Ok((verified_leases, highest_fence))
}

fn verify_no_secret_leakage(metadata: &EffectSurfaceMetadata) -> Result<(), EffectDenial> {
    validate_surface_map(
        EffectMetadataSurface::EvalInputs,
        &metadata.eval_inputs,
        &metadata.forbidden_secret_values,
    )?;
    validate_surface_map(
        EffectMetadataSurface::StepProperties,
        &metadata.step_properties,
        &metadata.forbidden_secret_values,
    )?;
    validate_surface_map(
        EffectMetadataSurface::LogMetadata,
        &metadata.log_metadata,
        &metadata.forbidden_secret_values,
    )?;
    Ok(())
}

fn derive_operation_id(
    request: &EffectAuthorizationRequest,
    canonical_ref: &str,
    highest_fence: u64,
    active_leases: &[FencedResourceLeaseProof],
) -> Result<ContentId, EffectDenial> {
    let fence_bytes = highest_fence.to_be_bytes();
    let mut parts: Vec<&[u8]> =
        Vec::with_capacity(8usize.saturating_add(active_leases.len().saturating_mul(2)));
    parts.push(request.repository.as_bytes());
    parts.push(canonical_ref.as_bytes());
    parts.push(request.candidate_id.as_str().as_bytes());
    parts.push(request.effect_name.as_bytes());
    parts.push(request.attr_path.as_bytes());
    parts.push(request.drv_hash.as_bytes());
    parts.push(request.target_id.as_bytes());
    parts.push(&fence_bytes);
    for lease in active_leases {
        parts.push(lease.resource.as_bytes());
        parts.push(lease.lease_identity.as_str().as_bytes());
    }
    let encoded = encode_framed_parts(AUTHORIZED_EFFECT_DOMAIN, &parts)
        .map_err(EffectDenial::InvalidRequest)?;
    ContentId::from_blake3_hex(blake3::hash(&encoded).to_hex().to_string())
        .map_err(EffectDenial::InvalidRequest)
}

/// Authorize one impure workflow effect and mint a sealed [`AuthorizedEffect`] witness.
///
/// Fails closed with a typed [`EffectDenial`] before any external credentials or
/// target mutations are issued if any invariant is violated.
///
/// # Errors
/// Returns an [`EffectDenial`] describing the exact policy, trust, dependency,
/// approval, workload-identity, fencing, or secret-hygiene violation.
pub fn authorize_effect(
    request: &EffectAuthorizationRequest,
) -> Result<AuthorizedEffect, EffectDenial> {
    validate_basic_request(request)?;
    let canonical_ref = verify_source_and_policy(request)?;
    let approval_digest = verify_approval(request)?;
    verify_dependencies(request)?;
    verify_workload_identity(request, &canonical_ref)?;
    let (active_leases, highest_fence) = verify_resource_leases(request)?;
    verify_no_secret_leakage(&request.surface_metadata)?;
    let operation_id = derive_operation_id(request, &canonical_ref, highest_fence, &active_leases)?;

    Ok(AuthorizedEffect {
        operation_id,
        repository: request.repository.clone(),
        canonical_ref,
        candidate_id: request.candidate_id.clone(),
        effect_name: request.effect_name.clone(),
        attr_path: request.attr_path.clone(),
        drv_hash: request.drv_hash.clone(),
        target_id: request.target_id.clone(),
        workload_identity: request.workload_identity.clone(),
        active_leases,
        policy_digest: request.policy.policy_digest.clone(),
        approval_digest,
        highest_fence,
    })
}
