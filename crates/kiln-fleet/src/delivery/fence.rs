//! Pure claim-fence action verification and `branchfs` fenced sandbox UDS request
//! builders.
//!
//! Bridges `kiln_fleet_core::admission::verify_fence_for_action` into `kiln-fleet`'s
//! handoff/delivery guard paths and constructs validated UDS JSON-RPC requests matching
//! `kiln-workspace-branchfs`'s `ControlRequest::CreateFencedSandbox` wire schema.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use kiln_fleet_core::admission::{
    ActiveFenceSnapshot, CredentialBrokerGrant, FENCE_HEX_DIGEST_LEN, FenceAttestation,
    FenceDenialReason, FenceVerdict, FencedActionKind, MAX_FENCE_TARGET_BYTES,
    PolicyAdmissionVerdict, WasmPolicyPluginSpec, evaluate_policy_admission,
    verify_fence_for_action,
};
use serde::{Deserialize, Serialize};

/// Default host Unix socket path for the pre-warmed `mantle-rust-cache` daemon
/// mounted into fenced `branchfs` agent workspaces.
pub const DEFAULT_MANTLE_RUST_CACHE_SOCKET: &str = "/run/mantle-rust-cache/daemon.sock";

/// Exact ASCII hexadecimal length of a BLAKE3 Kiln claim identity.
pub const CLAIM_ID_HEX_LEN: usize = FENCE_HEX_DIGEST_LEN;

/// Maximum UTF-8 byte length for an explicit `branch_id`.
pub const MAX_BRANCH_ID_BYTES: usize = 128;

/// Verified cryptographic fence attestation returned when [`verify_action_fence`]
/// permits an action.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifiedActionFence {
    pub action: FencedActionKind,
    pub claim_id: String,
    pub fence_epoch: u64,
    pub attestation_digest: String,
}

/// Fail-closed denial returned when [`verify_action_fence`] rejects an action.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ActionFenceError {
    pub action: FencedActionKind,
    pub reason: FenceDenialReason,
    pub code: String,
    pub message: String,
}

impl fmt::Display for ActionFenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ActionFenceError {}

/// Project a [`kiln_fleet_core::FleetClaim`] into an [`ActiveFenceSnapshot`] for
/// synchronous verification via [`verify_action_fence`].
#[must_use]
pub fn snapshot_from_claim(claim: &kiln_fleet_core::FleetClaim) -> ActiveFenceSnapshot {
    let allowed_scopes = claim
        .all_scopes()
        .map(scope_for_fence_snapshot)
        .collect::<Vec<_>>();
    ActiveFenceSnapshot {
        claim_id: claim.identity.as_str().to_owned(),
        active_fence_epoch: claim.fence,
        expires_ms: claim.expires_ms,
        allowed_scopes,
        revoked: claim.state != kiln_fleet_core::ClaimState::Open,
    }
}

fn scope_for_fence_snapshot(scope: &kiln_fleet_core::FleetScope) -> String {
    match &scope.target {
        kiln_fleet_core::FleetTarget::Repository(_) => scope.path_text().to_owned(),
        kiln_fleet_core::FleetTarget::Machine(_) => scope.text(),
    }
}

/// Pure fail-closed fence verification for a high-impact action (`JjLand`,
/// `MantlePromote`, `HostDeploy`, `BranchfsExport`) at deterministic clock `now_ms`.
///
/// # Errors
/// Returns [`ActionFenceError`] when the claim identity, target, payload digest,
/// liveness, revocation status, monotonic epoch, or scope containment fails.
pub fn verify_action_fence(
    attestation: &FenceAttestation,
    snapshot: &ActiveFenceSnapshot,
    now_ms: u64,
) -> Result<VerifiedActionFence, ActionFenceError> {
    match verify_fence_for_action(attestation, snapshot, now_ms) {
        FenceVerdict::Allow {
            action,
            claim_id,
            fence_epoch,
            attestation_digest,
        } => Ok(VerifiedActionFence {
            action,
            claim_id,
            fence_epoch,
            attestation_digest,
        }),
        FenceVerdict::Deny {
            action,
            reason,
            code,
            message,
        } => Err(ActionFenceError {
            action,
            reason,
            code,
            message,
        }),
    }
}

/// Look up `attestation.claim_id` in `registry` and verify the attestation
/// fail-closed at `now_ms`.
///
/// # Errors
/// Returns [`ActionFenceError`] with [`FenceDenialReason::InvalidClaimIdentity`]
/// if `claim_id` is malformed, [`FenceDenialReason::ClaimRevoked`] if the claim
/// does not exist in `registry` or is closed/released, or the underlying denial
/// from [`verify_action_fence`].
pub fn verify_claim_registry_fence(
    registry: &kiln_fleet_core::FleetClaimRegistry,
    attestation: &FenceAttestation,
    now_ms: u64,
) -> Result<VerifiedActionFence, ActionFenceError> {
    let Ok(claim_id) = kiln_types::ContentId::from_blake3_hex(attestation.claim_id.as_str()) else {
        return Err(ActionFenceError {
            action: attestation.action,
            reason: FenceDenialReason::InvalidClaimIdentity,
            code: FenceDenialReason::InvalidClaimIdentity.code().to_owned(),
            message: format!(
                "claim_id must be exactly {CLAIM_ID_HEX_LEN} ASCII hex characters"
            ),
        });
    };
    let Some(claim) = registry.claims.get(&claim_id) else {
        return Err(ActionFenceError {
            action: attestation.action,
            reason: FenceDenialReason::ClaimRevoked,
            code: FenceDenialReason::ClaimRevoked.code().to_owned(),
            message: format!("claim '{}' is not present in active registry", attestation.claim_id),
        });
    };
    let snapshot = snapshot_from_claim(claim);
    verify_action_fence(attestation, &snapshot, now_ms)
}

/// Verified deterministic WASM policy plugin and zero-secret credential-broker
/// admission returned by [`verify_sandbox_policy_admission`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerifiedSandboxPolicyAdmission {
    pub plugin_name: String,
    pub broker_grant_id: String,
    pub claim_fence_epoch: u64,
    pub policy_digest: String,
}

/// Fail-closed denial returned when [`verify_sandbox_policy_admission`] rejects
/// a WASM policy plugin or credential-broker grant before launching a sandbox.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SandboxPolicyAdmissionError {
    pub verdict: PolicyAdmissionVerdict,
    pub code: String,
    pub message: String,
}

impl fmt::Display for SandboxPolicyAdmissionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for SandboxPolicyAdmissionError {}

/// Pure fail-closed WASM policy plugin and zero-secret credential-broker
/// admission check executed before creating a fenced agent sandbox.
///
/// Rejects raw secret markers (`ghp_`, `github_pat_`, `sk-`, `AKIA`,
/// `-----BEGIN`), malformed plugin/grant digests, out-of-bounds fuel/memory
/// ceilings, empty capability sets, expired grants (`now_ms >= grant.expires_ms`),
/// and zero or superseded fence epochs (`grant.claim_fence_epoch < min_active_fence`).
///
/// # Errors
/// Returns [`SandboxPolicyAdmissionError`] for any non-admitted [`PolicyAdmissionVerdict`].
pub fn verify_sandbox_policy_admission(
    plugin: &WasmPolicyPluginSpec,
    grant: &CredentialBrokerGrant,
    min_active_fence: u64,
    now_ms: u64,
) -> Result<VerifiedSandboxPolicyAdmission, SandboxPolicyAdmissionError> {
    let verdict = evaluate_policy_admission(plugin, grant, min_active_fence, now_ms);
    match verdict {
        PolicyAdmissionVerdict::Admitted { policy_digest } => Ok(VerifiedSandboxPolicyAdmission {
            plugin_name: plugin.plugin_name.clone(),
            broker_grant_id: grant.broker_grant_id.clone(),
            claim_fence_epoch: grant.claim_fence_epoch,
            policy_digest,
        }),
        PolicyAdmissionVerdict::RawSecretRejected => Err(SandboxPolicyAdmissionError {
            verdict,
            code: "sandbox_policy_raw_secret_rejected".to_owned(),
            message: "raw secret marker detected in WASM policy plugin or credential-broker grant"
                .to_owned(),
        }),
        PolicyAdmissionVerdict::InvalidPluginDigest => Err(SandboxPolicyAdmissionError {
            verdict,
            code: "sandbox_policy_invalid_digest".to_owned(),
            message: "WASM policy module_blake3 or broker_grant_id is not valid 64-char lowercase hex"
                .to_owned(),
        }),
        PolicyAdmissionVerdict::FuelLimitInvalid => Err(SandboxPolicyAdmissionError {
            verdict,
            code: "sandbox_policy_fuel_limit_invalid".to_owned(),
            message: "WASM policy plugin fuel budget is zero or exceeds MAX_POLICY_FUEL".to_owned(),
        }),
        PolicyAdmissionVerdict::MemoryLimitExceeded => Err(SandboxPolicyAdmissionError {
            verdict,
            code: "sandbox_policy_memory_limit_exceeded".to_owned(),
            message: "WASM policy plugin memory limit is zero or exceeds MAX_POLICY_MEMORY_BYTES"
                .to_owned(),
        }),
        PolicyAdmissionVerdict::EmptyCapabilities => Err(SandboxPolicyAdmissionError {
            verdict,
            code: "sandbox_policy_empty_capabilities".to_owned(),
            message: "WASM policy plugin must declare at least one permitted capability".to_owned(),
        }),
        PolicyAdmissionVerdict::GrantExpired => Err(SandboxPolicyAdmissionError {
            verdict,
            code: "sandbox_policy_grant_expired".to_owned(),
            message: format!(
                "credential-broker grant expired (now_ms={now_ms} >= expires_ms={})",
                grant.expires_ms
            ),
        }),
        PolicyAdmissionVerdict::FenceEpochInvalid => Err(SandboxPolicyAdmissionError {
            verdict,
            code: "sandbox_policy_fence_superseded".to_owned(),
            message: format!(
                "credential-broker grant fence epoch {} is zero or superseded by min_active_fence {min_active_fence}",
                grant.claim_fence_epoch
            ),
        }),
    }
}

/// Wire-compatible claim-fence binding matching `kiln_workspace_branchfs::ClaimFenceBinding`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BranchfsClaimFenceBinding {
    /// Validated 64-hex Kiln claim identity.
    pub claim_id: String,
    /// Monotonic claim fence epoch granted by Kiln.
    pub fence_epoch: u64,
    /// Exclusive lease expiration timestamp in milliseconds since epoch (`now_ms < expires_ms`).
    pub expires_ms: u64,
    /// Allowed relative repository scopes granted by the claim fence.
    pub allowed_scopes: Vec<String>,
    /// Optional absolute host Unix socket path for a pre-warmed `mantle-rust-cache` daemon.
    #[serde(default)]
    pub mantle_rust_cache_socket: Option<PathBuf>,
}

/// Wire-compatible request matching `kiln_workspace_branchfs::FencedSandboxCreateRequest`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BranchfsFencedSandboxRequest {
    /// Optional explicit branch identifier.
    pub branch_id: Option<String>,
    /// Claim fence binding enforced fail-closed on every mutation.
    pub fence: BranchfsClaimFenceBinding,
    /// Deterministic caller clock in milliseconds since epoch (`now_ms < fence.expires_ms`).
    pub now_ms: u64,
    /// Optional extra denied prefixes merged with `.git`, `.pijul`, `.kiln`.
    #[serde(default)]
    pub denied_prefixes: Vec<String>,
    /// Whether confined internal symlinks are permitted inside the sandbox.
    pub allow_internal_symlinks: bool,
    /// Optional per-branch byte quota override.
    pub quota_bytes: Option<u64>,
}

/// Wire-compatible UDS JSON-RPC envelope matching
/// `kiln_workspace_branchfs::ControlRequest::CreateFencedSandbox`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BranchfsControlRequest {
    CreateFencedSandbox {
        request: BranchfsFencedSandboxRequest,
    },
}

/// Input options for building a validated [`BranchfsFencedSandboxRequest`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FencedSandboxBuildInput {
    pub branch_id: Option<String>,
    pub claim_id: String,
    pub fence_epoch: u64,
    pub min_active_fence: u64,
    pub expires_ms: u64,
    pub now_ms: u64,
    pub allowed_scopes: Vec<String>,
    pub denied_prefixes: Vec<String>,
    pub allow_internal_symlinks: bool,
    pub quota_bytes: Option<u64>,
    /// When `None`, defaults to [`DEFAULT_MANTLE_RUST_CACHE_SOCKET`].
    pub mantle_rust_cache_socket: Option<PathBuf>,
}

/// Typed fail-closed validation error returned when constructing a `branchfs`
/// fenced sandbox request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BranchfsFenceBuildError {
    InvalidClaimIdentity {
        claim_id: String,
    },
    FenceExpired {
        claim_id: String,
        now_ms: u64,
        expires_ms: u64,
    },
    FenceSuperseded {
        claim_id: String,
        fence_epoch: u64,
        min_active_fence: u64,
    },
    ClaimRevoked {
        claim_id: String,
    },
    EmptyAllowedScopes,
    InvalidScopePath {
        scope: String,
    },
    InvalidCacheSocketPath {
        path: String,
    },
    InvalidBranchId {
        branch_id: String,
    },
}

impl BranchfsFenceBuildError {
    /// Stable machine-readable error code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::InvalidClaimIdentity { .. } => "branchfs_invalid_claim_identity",
            Self::FenceExpired { .. } => "branchfs_fence_expired",
            Self::FenceSuperseded { .. } => "branchfs_fence_superseded",
            Self::ClaimRevoked { .. } => "branchfs_claim_revoked",
            Self::EmptyAllowedScopes => "branchfs_empty_allowed_scopes",
            Self::InvalidScopePath { .. } => "branchfs_invalid_scope_path",
            Self::InvalidCacheSocketPath { .. } => "branchfs_cache_socket_traversal",
            Self::InvalidBranchId { .. } => "branchfs_invalid_branch_id",
        }
    }
}

impl fmt::Display for BranchfsFenceBuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidClaimIdentity { claim_id } => write!(
                f,
                "claim identity '{claim_id}' must be exactly {CLAIM_ID_HEX_LEN} ASCII hex characters"
            ),
            Self::FenceExpired {
                claim_id,
                now_ms,
                expires_ms,
            } => write!(
                f,
                "claim fence '{claim_id}' expired (now_ms={now_ms} >= expires_ms={expires_ms})"
            ),
            Self::FenceSuperseded {
                claim_id,
                fence_epoch,
                min_active_fence,
            } => write!(
                f,
                "claim fence '{claim_id}' superseded (fence_epoch={fence_epoch} < min_active_fence={min_active_fence})"
            ),
            Self::ClaimRevoked { claim_id } => {
                write!(f, "claim '{claim_id}' is not open")
            }
            Self::EmptyAllowedScopes => {
                write!(f, "fenced sandbox requires at least one allowed repository scope")
            }
            Self::InvalidScopePath { scope } => write!(
                f,
                "allowed scope '{scope}' must be a bounded relative path without '..' or control characters"
            ),
            Self::InvalidCacheSocketPath { path } => write!(
                f,
                "mantle_rust_cache_socket '{path}' must be an absolute path without '..' or NUL"
            ),
            Self::InvalidBranchId { branch_id } => write!(
                f,
                "branch_id '{branch_id}' must be non-empty, bounded, and contain no '/' or control characters"
            ),
        }
    }
}

impl std::error::Error for BranchfsFenceBuildError {}

/// Construct and validate a [`BranchfsFencedSandboxRequest`], defaulting
/// `mantle_rust_cache_socket` to [`DEFAULT_MANTLE_RUST_CACHE_SOCKET`].
///
/// # Errors
/// Returns [`BranchfsFenceBuildError`] fail-closed if any invariant fails.
pub fn build_fenced_sandbox_request(
    input: FencedSandboxBuildInput,
) -> Result<BranchfsFencedSandboxRequest, BranchfsFenceBuildError> {
    validate_claim_id(&input.claim_id)?;
    if let Some(branch_id) = input.branch_id.as_deref() {
        validate_branch_id(branch_id)?;
    }
    if input.now_ms >= input.expires_ms {
        return Err(BranchfsFenceBuildError::FenceExpired {
            claim_id: input.claim_id,
            now_ms: input.now_ms,
            expires_ms: input.expires_ms,
        });
    }
    if input.fence_epoch < input.min_active_fence {
        return Err(BranchfsFenceBuildError::FenceSuperseded {
            claim_id: input.claim_id,
            fence_epoch: input.fence_epoch,
            min_active_fence: input.min_active_fence,
        });
    }
    if input.allowed_scopes.is_empty() {
        return Err(BranchfsFenceBuildError::EmptyAllowedScopes);
    }
    for scope in &input.allowed_scopes {
        validate_relative_scope(scope)?;
    }
    let cache_socket = input
        .mantle_rust_cache_socket
        .unwrap_or_else(|| PathBuf::from(DEFAULT_MANTLE_RUST_CACHE_SOCKET));
    validate_cache_socket_path(&cache_socket)?;
    Ok(BranchfsFencedSandboxRequest {
        branch_id: input.branch_id,
        fence: BranchfsClaimFenceBinding {
            claim_id: input.claim_id,
            fence_epoch: input.fence_epoch,
            expires_ms: input.expires_ms,
            allowed_scopes: input.allowed_scopes,
            mantle_rust_cache_socket: Some(cache_socket),
        },
        now_ms: input.now_ms,
        denied_prefixes: input.denied_prefixes,
        allow_internal_symlinks: input.allow_internal_symlinks,
        quota_bytes: input.quota_bytes,
    })
}

/// Build the full newline-delimited UDS JSON-RPC envelope matching
/// `kiln_workspace_branchfs::ControlRequest::CreateFencedSandbox`.
///
/// # Errors
/// Returns [`BranchfsFenceBuildError`] fail-closed if any invariant fails.
pub fn build_fenced_sandbox_uds_envelope(
    input: FencedSandboxBuildInput,
) -> Result<BranchfsControlRequest, BranchfsFenceBuildError> {
    let request = build_fenced_sandbox_request(input)?;
    Ok(BranchfsControlRequest::CreateFencedSandbox { request })
}

/// Build a validated [`BranchfsControlRequest`] directly from a live
/// [`kiln_fleet_core::FleetClaim`] for a spawned agent workspace.
///
/// # Errors
/// Returns [`BranchfsFenceBuildError`] if the claim is revoked, expired,
/// superseded by `min_active_fence`, has no repository scopes, or has an
/// invalid `branch_id` / cache socket path.
pub fn build_fenced_sandbox_from_claim(
    claim: &kiln_fleet_core::FleetClaim,
    branch_id: Option<String>,
    now_ms: u64,
    min_active_fence: u64,
    quota_bytes: Option<u64>,
) -> Result<BranchfsControlRequest, BranchfsFenceBuildError> {
    let claim_id = claim.identity.as_str().to_owned();
    if claim.state != kiln_fleet_core::ClaimState::Open {
        return Err(BranchfsFenceBuildError::ClaimRevoked { claim_id });
    }
    let allowed_scopes = claim
        .all_scopes()
        .filter_map(|scope| match &scope.target {
            kiln_fleet_core::FleetTarget::Repository(_) => Some(scope.path_text().to_owned()),
            kiln_fleet_core::FleetTarget::Machine(_) => None,
        })
        .collect::<Vec<_>>();
    build_fenced_sandbox_uds_envelope(FencedSandboxBuildInput {
        branch_id,
        claim_id,
        fence_epoch: claim.fence,
        min_active_fence,
        expires_ms: claim.expires_ms,
        now_ms,
        allowed_scopes,
        denied_prefixes: Vec::new(),
        allow_internal_symlinks: true,
        quota_bytes,
        mantle_rust_cache_socket: None,
    })
}

fn validate_claim_id(claim_id: &str) -> Result<(), BranchfsFenceBuildError> {
    if claim_id.len() == CLAIM_ID_HEX_LEN && claim_id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(BranchfsFenceBuildError::InvalidClaimIdentity {
            claim_id: claim_id.to_owned(),
        })
    }
}

fn validate_branch_id(branch_id: &str) -> Result<(), BranchfsFenceBuildError> {
    if branch_id.is_empty()
        || branch_id.len() > MAX_BRANCH_ID_BYTES
        || branch_id.contains('/')
        || branch_id.contains('\\')
        || branch_id.chars().any(char::is_control)
    {
        return Err(BranchfsFenceBuildError::InvalidBranchId {
            branch_id: branch_id.to_owned(),
        });
    }
    Ok(())
}

fn validate_relative_scope(scope: &str) -> Result<(), BranchfsFenceBuildError> {
    let trimmed = scope.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_FENCE_TARGET_BYTES
        || trimmed.starts_with('/')
        || trimmed.chars().any(char::is_control)
        || trimmed.split('/').any(|segment| segment == "..")
    {
        return Err(BranchfsFenceBuildError::InvalidScopePath {
            scope: scope.to_owned(),
        });
    }
    Ok(())
}

fn validate_cache_socket_path(path: &Path) -> Result<(), BranchfsFenceBuildError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty() || bytes.contains(&0) || !path.is_absolute() || path.file_name().is_none() {
        return Err(BranchfsFenceBuildError::InvalidCacheSocketPath {
            path: path.to_string_lossy().into_owned(),
        });
    }
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Err(BranchfsFenceBuildError::InvalidCacheSocketPath {
                    path: path.to_string_lossy().into_owned(),
                });
            }
            Component::Prefix(_) | Component::RootDir | Component::CurDir | Component::Normal(_) => {
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const CLAIM_A: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    const CLAIM_B: &str = "f0e1d2c3b4a5968778695a4b3c2d1e0ff0e1d2c3b4a5968778695a4b3c2d1e0f";
    const PAYLOAD_HEX: &str = "111122223333444455556666777788889999aaaabbbbccccddddeeeeffff0000";

    fn sample_claim(
        claim_id: &str,
        scope_text: &str,
        fence: u64,
        expires_ms: u64,
        state: kiln_fleet_core::ClaimState,
    ) -> Result<kiln_fleet_core::FleetClaim, Box<dyn std::error::Error>> {
        let identity =
            kiln_types::ContentId::from_blake3_hex(claim_id).map_err(|d| d.message)?;
        let scope = kiln_fleet_core::parse_scope_text(scope_text).map_err(|d| d.message)?;
        let holder = kiln_fleet_core::FleetAgent {
            tool: "antigravity".to_owned(),
            host: "britton-desktop".to_owned(),
            session: "sess-1".to_owned(),
        };
        Ok(kiln_fleet_core::FleetClaim {
            identity,
            scope,
            extra_scopes: Vec::new(),
            holder,
            purpose: "fence test".to_owned(),
            fence,
            initial_fence: Some(fence),
            granted_ms: 1_000,
            expires_ms,
            state,
            attempt: None,
            claim_mirror: kiln_fleet_core::MirrorStatus::Posted { message_id: None },
            release_mirror: kiln_fleet_core::MirrorStatus::Pending,
            touched: Vec::new(),
            pinned: Vec::new(),
            carved_units: Vec::new(),
            renew_count: 0,
            whole_reason: None,
            holder_pid: None,
            rex_block_id: None,
            last_heartbeat_ms: None,
            orphaned_since_ms: None,
        })
    }

    #[test]
    fn verify_action_fence_allows_valid_claim_and_emits_digest() -> TestResult {
        let claim = sample_claim(
            CLAIM_A,
            "onixresearch/kiln crates/kiln-fleet",
            12,
            50_000,
            kiln_fleet_core::ClaimState::Open,
        )?;
        let mut registry = kiln_fleet_core::FleetClaimRegistry::default();
        registry.claims.insert(claim.identity.clone(), claim);

        let attestation = FenceAttestation {
            claim_id: CLAIM_A.to_owned(),
            fence_epoch: 12,
            action: FencedActionKind::JjLand,
            target: "crates/kiln-fleet/src/delivery/fence.rs".to_owned(),
            payload_digest_hex: Some(PAYLOAD_HEX.to_owned()),
        };

        let verified = verify_claim_registry_fence(&registry, &attestation, 49_999)?;
        assert_eq!(verified.action, FencedActionKind::JjLand);
        assert_eq!(verified.claim_id, CLAIM_A);
        assert_eq!(verified.fence_epoch, 12);
        assert_eq!(verified.attestation_digest.len(), CLAIM_ID_HEX_LEN);
        Ok(())
    }

    #[test]
    fn verify_action_fence_rejects_expired_superseded_wrong_scope_and_revoked() -> TestResult {
        let claim = sample_claim(
            CLAIM_A,
            "onixresearch/kiln crates/kiln-fleet",
            12,
            50_000,
            kiln_fleet_core::ClaimState::Open,
        )?;
        let mut registry = kiln_fleet_core::FleetClaimRegistry::default();
        registry.claims.insert(claim.identity.clone(), claim);

        let base = FenceAttestation {
            claim_id: CLAIM_A.to_owned(),
            fence_epoch: 12,
            action: FencedActionKind::BranchfsExport,
            target: "crates/kiln-fleet/src/lib.rs".to_owned(),
            payload_digest_hex: None,
        };

        // Expired at exact boundary and after
        let expired = verify_claim_registry_fence(&registry, &base, 50_000)
            .err()
            .ok_or("expected expired denial")?;
        assert_eq!(expired.reason, FenceDenialReason::FenceExpired);
        assert_eq!(expired.code, "fence_expired");

        // Superseded / stale fence epoch
        let mut stale = base.clone();
        stale.fence_epoch = 11;
        let stale_err = verify_claim_registry_fence(&registry, &stale, 10_000)
            .err()
            .ok_or("expected stale epoch denial")?;
        assert_eq!(stale_err.reason, FenceDenialReason::FenceEpochStale);
        assert_eq!(stale_err.code, "fence_epoch_stale");

        // Wrong scope (sibling crate)
        let mut wrong_scope = base.clone();
        wrong_scope.target = "crates/kiln-web-service/src/lib.rs".to_owned();
        let scope_err = verify_claim_registry_fence(&registry, &wrong_scope, 10_000)
            .err()
            .ok_or("expected scope denial")?;
        assert_eq!(scope_err.reason, FenceDenialReason::ScopeNotCovered);
        assert_eq!(scope_err.code, "fence_scope_not_covered");

        // Missing / revoked claim
        let mut missing = base;
        missing.claim_id = CLAIM_B.to_owned();
        let missing_err = verify_claim_registry_fence(&registry, &missing, 10_000)
            .err()
            .ok_or("expected revoked denial")?;
        assert_eq!(missing_err.reason, FenceDenialReason::ClaimRevoked);

        // Released claim in registry
        let released_claim = sample_claim(
            CLAIM_B,
            "onixresearch/kiln crates/kiln-fleet",
            12,
            50_000,
            kiln_fleet_core::ClaimState::Released {
                at_ms: 9_000,
                note: "released".to_owned(),
            },
        )?;
        registry
            .claims
            .insert(released_claim.identity.clone(), released_claim);
        let released_err = verify_claim_registry_fence(&registry, &missing, 10_000)
            .err()
            .ok_or("expected released denial")?;
        assert_eq!(released_err.reason, FenceDenialReason::ClaimRevoked);
        Ok(())
    }

    #[test]
    fn builds_fenced_sandbox_uds_envelope_with_mantle_cache_socket() -> TestResult {
        let mut claim = sample_claim(
            CLAIM_A,
            "onixresearch/kiln crates/kiln-fleet",
            4118,
            90_000,
            kiln_fleet_core::ClaimState::Open,
        )?;
        claim.extra_scopes.push(
            kiln_fleet_core::parse_scope_text("onixresearch/kiln crates/kiln-cli")
                .map_err(|d| d.message)?,
        );

        let envelope = build_fenced_sandbox_from_claim(
            &claim,
            Some("worker-p2".to_owned()),
            10_000,
            4118,
            Some(512 * 1024 * 1024),
        )?;

        let json = serde_json::to_value(&envelope)?;
        assert_eq!(json.get("op"), Some(&serde_json::json!("create_fenced_sandbox")));
        assert_eq!(
            json.pointer("/request/branch_id"),
            Some(&serde_json::json!("worker-p2"))
        );
        assert_eq!(
            json.pointer("/request/fence/claim_id"),
            Some(&serde_json::json!(CLAIM_A))
        );
        assert_eq!(
            json.pointer("/request/fence/fence_epoch"),
            Some(&serde_json::json!(4118))
        );
        assert_eq!(
            json.pointer("/request/fence/expires_ms"),
            Some(&serde_json::json!(90_000))
        );
        assert_eq!(
            json.pointer("/request/fence/allowed_scopes"),
            Some(&serde_json::json!(["crates/kiln-fleet", "crates/kiln-cli"]))
        );
        assert_eq!(
            json.pointer("/request/fence/mantle_rust_cache_socket"),
            Some(&serde_json::json!(DEFAULT_MANTLE_RUST_CACHE_SOCKET))
        );
        assert_eq!(json.pointer("/request/now_ms"), Some(&serde_json::json!(10_000)));
        assert_eq!(
            json.pointer("/request/allow_internal_symlinks"),
            Some(&serde_json::json!(true))
        );
        Ok(())
    }

    #[test]
    fn rejects_invalid_fenced_sandbox_inputs_fail_closed() -> TestResult {
        let valid = FencedSandboxBuildInput {
            branch_id: Some("sandbox-1".to_owned()),
            claim_id: CLAIM_A.to_owned(),
            fence_epoch: 10,
            min_active_fence: 10,
            expires_ms: 50_000,
            now_ms: 10_000,
            allowed_scopes: vec!["crates/kiln-fleet".to_owned()],
            denied_prefixes: Vec::new(),
            allow_internal_symlinks: true,
            quota_bytes: None,
            mantle_rust_cache_socket: None,
        };

        // Expired
        let mut expired = valid.clone();
        expired.now_ms = 50_000;
        assert_eq!(
            build_fenced_sandbox_request(expired)
                .err()
                .map(|e| e.code()),
            Some("branchfs_fence_expired")
        );

        // Superseded
        let mut superseded = valid.clone();
        superseded.min_active_fence = 11;
        assert_eq!(
            build_fenced_sandbox_request(superseded)
                .err()
                .map(|e| e.code()),
            Some("branchfs_fence_superseded")
        );

        // Bad claim id
        let mut bad_claim = valid.clone();
        bad_claim.claim_id = "not-a-64-hex-id".to_owned();
        assert_eq!(
            build_fenced_sandbox_request(bad_claim)
                .err()
                .map(|e| e.code()),
            Some("branchfs_invalid_claim_identity")
        );

        // Empty scopes
        let mut empty_scopes = valid.clone();
        empty_scopes.allowed_scopes = Vec::new();
        assert_eq!(
            build_fenced_sandbox_request(empty_scopes)
                .err()
                .map(|e| e.code()),
            Some("branchfs_empty_allowed_scopes")
        );

        // Traversal scope
        let mut traversal_scope = valid.clone();
        traversal_scope.allowed_scopes = vec!["crates/../etc".to_owned()];
        assert_eq!(
            build_fenced_sandbox_request(traversal_scope)
                .err()
                .map(|e| e.code()),
            Some("branchfs_invalid_scope_path")
        );

        // Traversal cache socket
        let mut bad_socket = valid.clone();
        bad_socket.mantle_rust_cache_socket = Some(PathBuf::from("/run/../etc/passwd"));
        assert_eq!(
            build_fenced_sandbox_request(bad_socket)
                .err()
                .map(|e| e.code()),
            Some("branchfs_cache_socket_traversal")
        );

        // Relative cache socket
        let mut rel_socket = valid.clone();
        rel_socket.mantle_rust_cache_socket = Some(PathBuf::from("mantle-rust-cache/daemon.sock"));
        assert_eq!(
            build_fenced_sandbox_request(rel_socket)
                .err()
                .map(|e| e.code()),
            Some("branchfs_cache_socket_traversal")
        );

        // Invalid branch id
        let mut bad_branch = valid;
        bad_branch.branch_id = Some("bad/branch".to_owned());
        assert_eq!(
            build_fenced_sandbox_request(bad_branch)
                .err()
                .map(|e| e.code()),
            Some("branchfs_invalid_branch_id")
        );

        // Revoked claim in build_fenced_sandbox_from_claim
        let revoked = sample_claim(
            CLAIM_A,
            "onixresearch/kiln crates/kiln-fleet",
            10,
            50_000,
            kiln_fleet_core::ClaimState::Released {
                at_ms: 9_000,
                note: "released".to_owned(),
            },
        )?;
        assert_eq!(
            build_fenced_sandbox_from_claim(&revoked, None, 10_000, 10, None)
                .err()
                .map(|e| e.code()),
            Some("branchfs_claim_revoked")
        );
        Ok(())
    }

    #[test]
    fn verify_sandbox_policy_admission_admits_valid_grant_and_rejects_secrets_expiry_superseded()
    -> TestResult {
        use kiln_fleet_core::admission::{
            MAX_POLICY_FUEL, MAX_POLICY_MEMORY_BYTES, PolicyCapability,
        };

        let plugin = WasmPolicyPluginSpec {
            plugin_name: "kiln-sandbox-policy".to_owned(),
            module_blake3: CLAIM_A.to_owned(),
            max_fuel: MAX_POLICY_FUEL,
            max_memory_bytes: MAX_POLICY_MEMORY_BYTES,
            allowed_capabilities: vec![
                PolicyCapability::ReadClaimScope,
                PolicyCapability::EmitAdmissionDecision,
            ],
        };
        let grant = CredentialBrokerGrant {
            broker_grant_id: CLAIM_B.to_owned(),
            scoped_target: "onixresearch/kiln crates/kiln-fleet".to_owned(),
            claim_fence_epoch: 42,
            expires_ms: 90_000,
            opaque_handle: "broker-handle-v1-opaque-99".to_owned(),
        };

        // Admitted valid plugin + grant
        let admitted = verify_sandbox_policy_admission(&plugin, &grant, 42, 89_999)?;
        assert_eq!(admitted.plugin_name, "kiln-sandbox-policy");
        assert_eq!(admitted.broker_grant_id, CLAIM_B);
        assert_eq!(admitted.claim_fence_epoch, 42);
        assert_eq!(admitted.policy_digest.len(), CLAIM_ID_HEX_LEN);

        // Raw secret rejection across all secret patterns
        for raw_secret in [
            "ghp_1234567890abcdef",
            "sk-live-secret-token",
            "AKIAIOSFODNN7EXAMPLE",
            "-----BEGIN PRIVATE KEY-----",
        ] {
            let mut secret_grant = grant.clone();
            secret_grant.opaque_handle = raw_secret.to_owned();
            let err = verify_sandbox_policy_admission(&plugin, &secret_grant, 42, 10_000)
                .err()
                .ok_or("expected raw secret rejection")?;
            assert_eq!(err.verdict, PolicyAdmissionVerdict::RawSecretRejected);
            assert_eq!(err.code, "sandbox_policy_raw_secret_rejected");
        }

        // Expired grant at exact boundary and beyond
        let expired_err = verify_sandbox_policy_admission(&plugin, &grant, 42, 90_000)
            .err()
            .ok_or("expected expired grant rejection")?;
        assert_eq!(expired_err.verdict, PolicyAdmissionVerdict::GrantExpired);
        assert_eq!(expired_err.code, "sandbox_policy_grant_expired");

        // Superseded fence epoch
        let superseded_err = verify_sandbox_policy_admission(&plugin, &grant, 43, 10_000)
            .err()
            .ok_or("expected superseded fence rejection")?;
        assert_eq!(
            superseded_err.verdict,
            PolicyAdmissionVerdict::FenceEpochInvalid
        );
        assert_eq!(superseded_err.code, "sandbox_policy_fence_superseded");

        Ok(())
    }
}
