//! Pure cryptographic fence-bound action attestation verification (`no_std + alloc`).
//!
//! Every high-impact side-effecting action (`JjLand`, `MantlePromote`,
//! `HostDeploy`, `BranchfsExport`) must present a [`FenceAttestation`] that is
//! verified synchronously against an [`ActiveFenceSnapshot`] and an explicit
//! deterministic clock `now_ms: u64` before any shell effect is permitted.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Exact ASCII hexadecimal length of a BLAKE3 claim identity or payload digest.
pub const FENCE_HEX_DIGEST_LEN: usize = 64;

/// Maximum UTF-8 byte length accepted for an attested action target or scope.
pub const MAX_FENCE_TARGET_BYTES: usize = 512;

/// Domain separation tag for deterministic BLAKE3 fence attestation digests.
const ATTESTATION_DIGEST_DOMAIN: &[u8] = b"kiln.fence.attestation.v1";

/// Domain separation tag for keyed BLAKE3 fence attestation authentication tags.
const ATTESTATION_AUTH_TAG_DOMAIN: &[u8] = b"kiln.fence.attestation.auth.v1";

/// Maximum UTF-8 byte length accepted for a claim holder identity in a signed attestation.
pub const MAX_FENCE_HOLDER_BYTES: usize = 256;

/// High-impact side-effecting action requiring cryptographic fence attestation.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum FencedActionKind {
    JjLand,
    MantlePromote,
    HostDeploy,
    BranchfsExport,
}

impl FencedActionKind {
    /// Stable canonical tag included in attestation digests and audit logs.
    #[must_use]
    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::JjLand => "jj_land",
            Self::MantlePromote => "mantle_promote",
            Self::HostDeploy => "host_deploy",
            Self::BranchfsExport => "branchfs_export",
        }
    }
}

/// Claim-fence attestation presented by a worker or shell before executing a
/// high-impact action.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FenceAttestation {
    /// Validated 64-hex Kiln claim identity.
    pub claim_id: String,
    /// Monotonic fence epoch attested by the actor.
    pub fence_epoch: u64,
    /// Category of fenced action being performed.
    pub action: FencedActionKind,
    /// Target path, unit, or host being acted upon.
    pub target: String,
    /// Optional 64-hex BLAKE3 digest binding the action payload (delta manifest,
    /// revision, or system closure) to this fence attestation.
    #[serde(default = "crate::support::none")]
    pub payload_digest_hex: Option<String>,
}

/// Authoritative snapshot of the active Kiln claim fence against which an
/// attestation is verified.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActiveFenceSnapshot {
    /// Active 64-hex Kiln claim identity.
    pub claim_id: String,
    /// Current monotonic fence epoch floor for this claim.
    pub active_fence_epoch: u64,
    /// Exclusive expiration timestamp in milliseconds since epoch (`now_ms < expires_ms`).
    pub expires_ms: u64,
    /// Scopes granted by the active claim fence (empty fails closed).
    pub allowed_scopes: Vec<String>,
    /// Whether this claim has been explicitly revoked or released.
    #[serde(default = "crate::support::false_flag")]
    pub revoked: bool,
}

/// Typed denial reason returned when [`verify_fence_for_action`] fails closed.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum FenceDenialReason {
    InvalidClaimIdentity,
    InvalidTarget,
    InvalidPayloadDigest,
    ClaimRevoked,
    ClaimIdentityMismatch,
    FenceExpired,
    FenceEpochStale,
    FenceEpochMismatch,
    HolderMismatch,
    InvalidAuthTag,
    ScopeNotCovered,
}

impl FenceDenialReason {
    /// Stable machine-readable denial code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::InvalidClaimIdentity => "fence_invalid_claim_identity",
            Self::InvalidTarget => "fence_invalid_target",
            Self::InvalidPayloadDigest => "fence_invalid_payload_digest",
            Self::ClaimRevoked => "fence_claim_revoked",
            Self::ClaimIdentityMismatch => "fence_claim_identity_mismatch",
            Self::FenceExpired => "fence_expired",
            Self::FenceEpochStale => "fence_epoch_stale",
            Self::FenceEpochMismatch => "fence_epoch_mismatch",
            Self::HolderMismatch => "fence_holder_mismatch",
            Self::InvalidAuthTag => "fence_invalid_auth_tag",
            Self::ScopeNotCovered => "fence_scope_not_covered",
        }
    }
}

/// Holder-bound, keyed-MAC-authenticated fence attestation.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedFenceAttestation {
    pub attestation: FenceAttestation,
    /// Authenticated holder identity (for example `tool@host/session` or machine label).
    pub holder: String,
    /// Optional 64-hex BLAKE3 keyed authentication tag computed under the cluster/leader secret.
    #[serde(default = "crate::support::none")]
    pub auth_tag_hex: Option<String>,
}

/// Active fence snapshot bound to its authoritative claim holder.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoundFenceSnapshot {
    pub snapshot: ActiveFenceSnapshot,
    /// Authoritative holder of the active claim fence.
    pub holder: String,
}

/// Pure deterministic verdict returned by [`verify_fence_for_action`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum FenceVerdict {
    Allow {
        action: FencedActionKind,
        claim_id: String,
        fence_epoch: u64,
        attestation_digest: String,
    },
    Deny {
        action: FencedActionKind,
        reason: FenceDenialReason,
        code: String,
        message: String,
    },
}

impl FenceVerdict {
    /// Return `true` iff the verdict permits the action.
    #[must_use]
    pub const fn is_allowed(&self) -> bool {
        match self {
            Self::Allow { .. } => true,
            Self::Deny { .. } => false,
        }
    }

    /// Return the typed denial reason when denied, or `None` when allowed.
    #[must_use]
    pub const fn denial_reason(&self) -> Option<FenceDenialReason> {
        match self {
            Self::Allow { .. } => None,
            Self::Deny { reason, .. } => Some(*reason),
        }
    }
}

/// Derive a deterministic domain-separated BLAKE3 hex digest for a
/// [`FenceAttestation`].
#[must_use]
pub fn derive_attestation_digest(attestation: &FenceAttestation) -> String {
    let mut hasher = blake3::Hasher::new();
    update_framed(&mut hasher, ATTESTATION_DIGEST_DOMAIN);
    update_framed(&mut hasher, attestation.action.as_tag().as_bytes());
    update_framed(&mut hasher, attestation.claim_id.as_bytes());
    hasher.update(&attestation.fence_epoch.to_le_bytes());
    update_framed(&mut hasher, attestation.target.as_bytes());
    match attestation.payload_digest_hex.as_deref() {
        Some(payload) => {
            hasher.update(&[1u8]);
            update_framed(&mut hasher, payload.as_bytes());
        }
        None => {
            hasher.update(&[0u8]);
        }
    }
    hasher.finalize().to_hex().to_string()
}

/// Derive a deterministic domain-separated BLAKE3 keyed MAC hex tag for a
/// holder-bound [`FenceAttestation`] under a 32-byte cluster/leader secret key.
#[must_use]
pub fn compute_fence_auth_tag(
    attestation: &FenceAttestation,
    holder: &str,
    key: &[u8; 32],
) -> String {
    let mut hasher = blake3::Hasher::new_keyed(key);
    update_framed(&mut hasher, ATTESTATION_AUTH_TAG_DOMAIN);
    update_framed(&mut hasher, holder.as_bytes());
    update_framed(&mut hasher, attestation.action.as_tag().as_bytes());
    update_framed(&mut hasher, attestation.claim_id.as_bytes());
    hasher.update(&attestation.fence_epoch.to_le_bytes());
    update_framed(&mut hasher, attestation.target.as_bytes());
    match attestation.payload_digest_hex.as_deref() {
        Some(payload) => {
            hasher.update(&[1u8]);
            update_framed(&mut hasher, payload.as_bytes());
        }
        None => {
            hasher.update(&[0u8]);
        }
    }
    hasher.finalize().to_hex().to_string()
}

/// Bind `attestation` to `holder` and sign it with a BLAKE3 keyed MAC under `key`.
#[must_use]
pub fn sign_fence_attestation(
    attestation: FenceAttestation,
    holder: impl Into<String>,
    key: &[u8; 32],
) -> SignedFenceAttestation {
    let holder = holder.into();
    let tag = compute_fence_auth_tag(&attestation, &holder, key);
    SignedFenceAttestation {
        attestation,
        holder,
        auth_tag_hex: Some(tag),
    }
}

/// Purely verify a holder-bound, optionally keyed-MAC-signed [`SignedFenceAttestation`]
/// against a [`BoundFenceSnapshot`] at deterministic time `now_ms`.
///
/// Fails closed if:
/// - `signed.holder` or `bound.holder` is empty/malformed or does not match exactly
/// - `key` is `Some` and `signed.auth_tag_hex` is missing, malformed, or does not
///   match `compute_fence_auth_tag(&signed.attestation, &signed.holder, key)` in constant time
/// - any check in [`verify_fence_for_action`] fails (including exact `fence_epoch == active_fence_epoch`)
#[must_use]
pub fn verify_signed_fence_for_action(
    signed: &SignedFenceAttestation,
    bound: &BoundFenceSnapshot,
    key: Option<&[u8; 32]>,
    now_ms: u64,
) -> FenceVerdict {
    if !crate::support::bounded_line(&signed.holder, MAX_FENCE_HOLDER_BYTES)
        || !crate::support::bounded_line(&bound.holder, MAX_FENCE_HOLDER_BYTES)
        || signed.holder != bound.holder
    {
        return deny(
            signed.attestation.action,
            FenceDenialReason::HolderMismatch,
            format!(
                "attested holder '{}' does not match active claim holder '{}'",
                signed.holder, bound.holder
            ),
        );
    }

    if let Some(secret_key) = key {
        let Some(presented) = signed.auth_tag_hex.as_deref() else {
            return deny(
                signed.attestation.action,
                FenceDenialReason::InvalidAuthTag,
                "missing keyed BLAKE3 authentication tag on fence attestation".to_string(),
            );
        };
        if !is_valid_hex_digest(presented) {
            return deny(
                signed.attestation.action,
                FenceDenialReason::InvalidAuthTag,
                "malformed keyed BLAKE3 authentication tag on fence attestation".to_string(),
            );
        }
        let expected = compute_fence_auth_tag(&signed.attestation, &signed.holder, secret_key);
        if !constant_time_eq(presented.as_bytes(), expected.as_bytes()) {
            return deny(
                signed.attestation.action,
                FenceDenialReason::InvalidAuthTag,
                "invalid keyed BLAKE3 authentication tag on fence attestation".to_string(),
            );
        }
    }

    verify_fence_for_action(&signed.attestation, &bound.snapshot, now_ms)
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

/// Purely verify a [`FenceAttestation`] against an [`ActiveFenceSnapshot`] at
/// explicit deterministic time `now_ms`.
///
/// Enforces fail-closed in order:
/// 1. 64-hex claim identity validity (both attestation and snapshot)
/// 2. Bounded, traversal-free action target
/// 3. Optional 64-hex payload digest validity
/// 4. Non-revoked active claim
/// 5. Exact claim-identity match
/// 6. Non-expiry (`now_ms < snapshot.expires_ms`)
/// 7. Exact fence epoch match (`attestation.fence_epoch == snapshot.active_fence_epoch`)
/// 8. Action-specific target/scope coverage
#[must_use]
pub fn verify_fence_for_action(
    attestation: &FenceAttestation,
    snapshot: &ActiveFenceSnapshot,
    now_ms: u64,
) -> FenceVerdict {
    if !is_valid_hex_digest(&attestation.claim_id) || !is_valid_hex_digest(&snapshot.claim_id) {
        return deny(
            attestation.action,
            FenceDenialReason::InvalidClaimIdentity,
            format!(
                "claim_id must be exactly {FENCE_HEX_DIGEST_LEN} lowercase ASCII hex characters"
            ),
        );
    }

    if !is_valid_target(&attestation.target) {
        return deny(
            attestation.action,
            FenceDenialReason::InvalidTarget,
            "action target must be bounded non-empty text without control chars or '..' traversal"
                .to_string(),
        );
    }

    if let Some(payload) = attestation.payload_digest_hex.as_deref()
        && !is_valid_hex_digest(payload)
    {
        return deny(
            attestation.action,
            FenceDenialReason::InvalidPayloadDigest,
            format!(
                "payload_digest_hex must be exactly {FENCE_HEX_DIGEST_LEN} lowercase ASCII hex characters"
            ),
        );
    }

    if snapshot.revoked {
        return deny(
            attestation.action,
            FenceDenialReason::ClaimRevoked,
            format!("claim '{}' has been revoked", snapshot.claim_id),
        );
    }

    if attestation.claim_id != snapshot.claim_id {
        return deny(
            attestation.action,
            FenceDenialReason::ClaimIdentityMismatch,
            format!(
                "attested claim '{}' does not match active claim '{}'",
                attestation.claim_id, snapshot.claim_id
            ),
        );
    }

    if now_ms >= snapshot.expires_ms {
        return deny(
            attestation.action,
            FenceDenialReason::FenceExpired,
            format!(
                "claim '{}' expired (now_ms={now_ms} >= expires_ms={})",
                snapshot.claim_id, snapshot.expires_ms
            ),
        );
    }

    if attestation.fence_epoch < snapshot.active_fence_epoch {
        return deny(
            attestation.action,
            FenceDenialReason::FenceEpochStale,
            format!(
                "attested fence_epoch {} is older than active fence_epoch {}",
                attestation.fence_epoch, snapshot.active_fence_epoch
            ),
        );
    }

    if attestation.fence_epoch != snapshot.active_fence_epoch {
        return deny(
            attestation.action,
            FenceDenialReason::FenceEpochMismatch,
            format!(
                "attested fence_epoch {} does not equal active fence_epoch {}",
                attestation.fence_epoch, snapshot.active_fence_epoch
            ),
        );
    }

    if !scope_covers_action(
        attestation.action,
        &attestation.target,
        &snapshot.allowed_scopes,
    ) {
        return deny(
            attestation.action,
            FenceDenialReason::ScopeNotCovered,
            format!(
                "action {} target '{}' is not covered by active claim scopes",
                attestation.action.as_tag(),
                attestation.target
            ),
        );
    }

    FenceVerdict::Allow {
        action: attestation.action,
        claim_id: attestation.claim_id.clone(),
        fence_epoch: attestation.fence_epoch,
        attestation_digest: derive_attestation_digest(attestation),
    }
}

fn deny(action: FencedActionKind, reason: FenceDenialReason, message: String) -> FenceVerdict {
    FenceVerdict::Deny {
        action,
        reason,
        code: reason.code().to_string(),
        message,
    }
}

use kiln_ci_core::preview::update_len_prefixed_le as update_framed;

fn is_valid_hex_digest(value: &str) -> bool {
    kiln_types::is_lowercase_hex_len(value, FENCE_HEX_DIGEST_LEN)
}

fn is_valid_target(value: &str) -> bool {
    if !crate::support::bounded_line(value, MAX_FENCE_TARGET_BYTES) {
        return false;
    }
    if value.starts_with('/') {
        return false;
    }
    for segment in value.split(['/', ' ']) {
        if segment == ".." {
            return false;
        }
    }
    true
}

fn scope_covers_action(action: FencedActionKind, target: &str, allowed_scopes: &[String]) -> bool {
    if allowed_scopes.is_empty() {
        return false;
    }
    match action {
        FencedActionKind::JjLand
        | FencedActionKind::MantlePromote
        | FencedActionKind::BranchfsExport => allowed_scopes
            .iter()
            .any(|scope| path_scope_covers(scope, target)),
        // HostDeploy is never covered by a generic repository "." wildcard;
        // it requires an explicit host or `<host> system` scope match.
        FencedActionKind::HostDeploy => allowed_scopes
            .iter()
            .any(|scope| host_scope_covers(scope, target)),
    }
}

fn scope_covers_target(
    raw_scope: &str,
    target: &str,
    allow_wildcard_dot: bool,
    trim_trailing_slash: bool,
    allow_space_separator: bool,
) -> bool {
    let scope = raw_scope.trim();
    if scope.is_empty() || !is_valid_target(scope) {
        return false;
    }
    if scope == "." {
        return allow_wildcard_dot;
    }
    if scope == target {
        return true;
    }
    let (norm_scope, norm_target) = if trim_trailing_slash {
        (scope.trim_end_matches('/'), target.trim_end_matches('/'))
    } else {
        (scope, target)
    };
    if norm_scope == norm_target {
        return true;
    }
    norm_target.strip_prefix(norm_scope).is_some_and(|rest| {
        rest.starts_with('/') || (allow_space_separator && rest.starts_with(' '))
    })
}

fn path_scope_covers(raw_scope: &str, target: &str) -> bool {
    scope_covers_target(raw_scope, target, true, true, false)
}

fn host_scope_covers(raw_scope: &str, target: &str) -> bool {
    scope_covers_target(raw_scope, target, false, false, true)
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const CLAIM_A: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
    const CLAIM_B: &str = "f0e1d2c3b4a5968778695a4b3c2d1e0ff0e1d2c3b4a5968778695a4b3c2d1e0f";
    const PAYLOAD_HEX: &str = "111122223333444455556666777788889999aaaabbbbccccddddeeeeffff0000";

    fn active_snapshot(scopes: Vec<&str>) -> ActiveFenceSnapshot {
        ActiveFenceSnapshot {
            claim_id: CLAIM_A.to_string(),
            active_fence_epoch: 10,
            expires_ms: 50_000,
            allowed_scopes: scopes.into_iter().map(ToString::to_string).collect(),
            revoked: false,
        }
    }

    #[test]
    fn allows_every_action_kind_when_claim_epoch_expiry_and_scope_match() {
        let cases = [
            (
                FencedActionKind::JjLand,
                "crates/kiln-workspace-branchfs/src/fence.rs",
                vec!["crates/kiln-workspace-branchfs"],
            ),
            (
                FencedActionKind::MantlePromote,
                "crates/crunch-rust-cache/src/lib.rs",
                vec!["crates/crunch-rust-cache"],
            ),
            (
                FencedActionKind::HostDeploy,
                "aspen3 system",
                vec!["aspen3 system"],
            ),
            (
                FencedActionKind::BranchfsExport,
                "crates/kiln-fleet-core/src/guard/fence_attestation.rs",
                vec!["crates/kiln-fleet-core/src/guard"],
            ),
        ];

        for (action, target, scopes) in cases {
            let attestation = FenceAttestation {
                claim_id: CLAIM_A.to_string(),
                fence_epoch: 10,
                action,
                target: target.to_string(),
                payload_digest_hex: Some(PAYLOAD_HEX.to_string()),
            };
            let snapshot = active_snapshot(scopes);
            let verdict = verify_fence_for_action(&attestation, &snapshot, 49_999);
            assert!(
                verdict.is_allowed(),
                "expected allow for {:?}, got {:?}",
                action,
                verdict
            );
            assert_eq!(verdict.denial_reason(), None);
        }
    }

    #[test]
    fn denies_every_invalid_and_adversarial_reason_fail_closed() {
        let base_snapshot = active_snapshot(vec!["crates/kiln-workspace-branchfs"]);
        let base_attestation = FenceAttestation {
            claim_id: CLAIM_A.to_string(),
            fence_epoch: 10,
            action: FencedActionKind::BranchfsExport,
            target: "crates/kiln-workspace-branchfs/src/lib.rs".to_string(),
            payload_digest_hex: Some(PAYLOAD_HEX.to_string()),
        };

        // 1. InvalidClaimIdentity
        let mut bad_claim = base_attestation.clone();
        bad_claim.claim_id = "not-a-valid-hex".to_string();
        assert_eq!(
            verify_fence_for_action(&bad_claim, &base_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::InvalidClaimIdentity)
        );

        // 2. InvalidTarget (traversal and absolute path)
        for bad in ["../outside", "/etc/passwd", "crates/a/../../b", ""] {
            let mut bad_target = base_attestation.clone();
            bad_target.target = bad.to_string();
            assert_eq!(
                verify_fence_for_action(&bad_target, &base_snapshot, 1_000).denial_reason(),
                Some(FenceDenialReason::InvalidTarget)
            );
        }

        // 3. InvalidPayloadDigest
        let mut bad_payload = base_attestation.clone();
        bad_payload.payload_digest_hex = Some("bad-digest".to_string());
        assert_eq!(
            verify_fence_for_action(&bad_payload, &base_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::InvalidPayloadDigest)
        );

        // 4. ClaimRevoked
        let mut revoked_snapshot = base_snapshot.clone();
        revoked_snapshot.revoked = true;
        assert_eq!(
            verify_fence_for_action(&base_attestation, &revoked_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::ClaimRevoked)
        );

        // 5. ClaimIdentityMismatch
        let mut mismatch = base_attestation.clone();
        mismatch.claim_id = CLAIM_B.to_string();
        assert_eq!(
            verify_fence_for_action(&mismatch, &base_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::ClaimIdentityMismatch)
        );

        // 6. FenceExpired (now_ms == expires_ms and now_ms > expires_ms)
        assert_eq!(
            verify_fence_for_action(&base_attestation, &base_snapshot, 50_000).denial_reason(),
            Some(FenceDenialReason::FenceExpired)
        );
        assert_eq!(
            verify_fence_for_action(&base_attestation, &base_snapshot, 50_001).denial_reason(),
            Some(FenceDenialReason::FenceExpired)
        );

        // 7. FenceEpochStale (monotonic fence epoch enforcement)
        let mut stale = base_attestation.clone();
        stale.fence_epoch = 9;
        assert_eq!(
            verify_fence_for_action(&stale, &base_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::FenceEpochStale)
        );

        // 8. ScopeNotCovered (sibling prefix confusion, empty scopes, and HostDeploy with ".")
        let mut sibling = base_attestation.clone();
        sibling.target = "crates/kiln-workspace-branchfs-extra/src/lib.rs".to_string();
        assert_eq!(
            verify_fence_for_action(&sibling, &base_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::ScopeNotCovered)
        );

        let empty_scopes = active_snapshot(vec![]);
        assert_eq!(
            verify_fence_for_action(&base_attestation, &empty_scopes, 1_000).denial_reason(),
            Some(FenceDenialReason::ScopeNotCovered)
        );

        let repo_wildcard = active_snapshot(vec!["."]);
        let deploy_attestation = FenceAttestation {
            claim_id: CLAIM_A.to_string(),
            fence_epoch: 10,
            action: FencedActionKind::HostDeploy,
            target: "britton-desktop system".to_string(),
            payload_digest_hex: None,
        };
        assert_eq!(
            verify_fence_for_action(&deploy_attestation, &repo_wildcard, 1_000).denial_reason(),
            Some(FenceDenialReason::ScopeNotCovered)
        );
    }

    #[test]
    fn attestation_digest_is_deterministic_and_binds_action_and_epoch() {
        let a1 = FenceAttestation {
            claim_id: CLAIM_A.to_string(),
            fence_epoch: 10,
            action: FencedActionKind::JjLand,
            target: "crates/kiln-workspace-branchfs".to_string(),
            payload_digest_hex: None,
        };
        let mut a2 = a1.clone();
        a2.fence_epoch = 11;
        let mut a3 = a1.clone();
        a3.action = FencedActionKind::MantlePromote;

        assert_eq!(
            derive_attestation_digest(&a1),
            derive_attestation_digest(&a1)
        );
        assert_ne!(
            derive_attestation_digest(&a1),
            derive_attestation_digest(&a2)
        );
        assert_ne!(
            derive_attestation_digest(&a1),
            derive_attestation_digest(&a3)
        );
        assert_eq!(derive_attestation_digest(&a1).len(), FENCE_HEX_DIGEST_LEN);
    }

    #[test]
    fn rejects_uppercase_hex_claim_id_and_payload_digest() {
        let upper = "A".repeat(FENCE_HEX_DIGEST_LEN);
        let base_snapshot = active_snapshot(vec!["crates/kiln-workspace-branchfs"]);
        let base_attestation = FenceAttestation {
            claim_id: CLAIM_A.to_string(),
            fence_epoch: 10,
            action: FencedActionKind::BranchfsExport,
            target: "crates/kiln-workspace-branchfs/src/lib.rs".to_string(),
            payload_digest_hex: Some(PAYLOAD_HEX.to_string()),
        };

        let mut upper_claim = base_attestation.clone();
        upper_claim.claim_id = upper.clone();
        assert_eq!(
            verify_fence_for_action(&upper_claim, &base_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::InvalidClaimIdentity)
        );

        let mut upper_snapshot = base_snapshot.clone();
        upper_snapshot.claim_id = upper.clone();
        assert_eq!(
            verify_fence_for_action(&base_attestation, &upper_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::InvalidClaimIdentity)
        );
        assert_eq!(
            verify_fence_for_action(&upper_claim, &upper_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::InvalidClaimIdentity)
        );

        let mut upper_payload = base_attestation;
        upper_payload.payload_digest_hex = Some(upper);
        assert_eq!(
            verify_fence_for_action(&upper_payload, &base_snapshot, 1_000).denial_reason(),
            Some(FenceDenialReason::InvalidPayloadDigest)
        );
    }

    #[test]
    fn rejects_future_or_max_fence_epoch_and_enforces_holder_and_keyed_mac() {
        let base_snapshot = active_snapshot(vec!["crates/kiln-workspace-branchfs"]);
        let base_attestation = FenceAttestation {
            claim_id: CLAIM_A.to_string(),
            fence_epoch: 10,
            action: FencedActionKind::BranchfsExport,
            target: "crates/kiln-workspace-branchfs/src/lib.rs".to_string(),
            payload_digest_hex: Some(PAYLOAD_HEX.to_string()),
        };

        // Forged future / u64::MAX fence_epoch MUST fail closed (exact match required).
        for forged_epoch in [11u64, u64::MAX] {
            let mut forged = base_attestation.clone();
            forged.fence_epoch = forged_epoch;
            assert_eq!(
                verify_fence_for_action(&forged, &base_snapshot, 1_000).denial_reason(),
                Some(FenceDenialReason::FenceEpochMismatch)
            );
        }

        let key = [0x42u8; 32];
        let wrong_key = [0x99u8; 32];
        let bound = BoundFenceSnapshot {
            snapshot: base_snapshot,
            holder: "omp@aspen3/s1".to_string(),
        };
        let signed = sign_fence_attestation(base_attestation.clone(), "omp@aspen3/s1", &key);
        assert!(verify_signed_fence_for_action(&signed, &bound, Some(&key), 1_000).is_allowed());

        // Wrong holder fails closed.
        let wrong_holder =
            sign_fence_attestation(base_attestation.clone(), "codex@aspen2/s2", &key);
        assert_eq!(
            verify_signed_fence_for_action(&wrong_holder, &bound, Some(&key), 1_000)
                .denial_reason(),
            Some(FenceDenialReason::HolderMismatch)
        );

        // Empty holder fails closed even if both sides empty.
        let empty_bound = BoundFenceSnapshot {
            snapshot: bound.snapshot.clone(),
            holder: String::new(),
        };
        let empty_signed = sign_fence_attestation(base_attestation.clone(), "", &key);
        assert_eq!(
            verify_signed_fence_for_action(&empty_signed, &empty_bound, Some(&key), 1_000)
                .denial_reason(),
            Some(FenceDenialReason::HolderMismatch)
        );

        // Missing auth tag fails closed when key is supplied.
        let mut unsigned = signed.clone();
        unsigned.auth_tag_hex = None;
        assert_eq!(
            verify_signed_fence_for_action(&unsigned, &bound, Some(&key), 1_000).denial_reason(),
            Some(FenceDenialReason::InvalidAuthTag)
        );

        // Wrong key or tampered tag or tampered target fails closed.
        assert_eq!(
            verify_signed_fence_for_action(&signed, &bound, Some(&wrong_key), 1_000)
                .denial_reason(),
            Some(FenceDenialReason::InvalidAuthTag)
        );
        let mut tampered_target = signed.clone();
        tampered_target.attestation.target =
            "crates/kiln-workspace-branchfs/src/other.rs".to_string();
        assert_eq!(
            verify_signed_fence_for_action(&tampered_target, &bound, Some(&key), 1_000)
                .denial_reason(),
            Some(FenceDenialReason::InvalidAuthTag)
        );
    }
}
