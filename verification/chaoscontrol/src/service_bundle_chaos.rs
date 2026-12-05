//! ChaosControl-guided adversarial harness (Phase 3A) for Atomic Mantle Service
//! Bundles, Tailscale HTTP CAS (`:7780`) Integrity, Kiln Claim Fence Promotion
//! Guards, and Tailscale-Only CAS Bind Enforcement.
//!
//! All domain logic is pure and self-contained so this suite runs identically
//! under single-vCPU KVM VMM exploration and offline multi-seed campaigns.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use chaoscontrol_sdk::prelude::*;
use serde_json::json;

use crate::{AssertionOracle, ChaosEntropy, PropertyKind};

/// Default Tailscale HTTP CAS peer listener port for Phase 3A fleet sharing.
pub const DEFAULT_TAILSCALE_CAS_PORT: u16 = 7780;

/// Maximum payload size accepted by the in-memory ChaosControl CAS verifier (256 KiB).
pub const MAX_CAS_PAYLOAD_BYTES: usize = 256 * 1024;

/// Maximum committed generations retained in the simulated bundle store.
pub const MAX_RETAINED_GENERATIONS: usize = 64;

/// Canonical BLAKE3 digest prefix required across Mantle CAS and Kiln receipts.
pub const BLAKE3_PREFIX: &str = "b3:";

/// Explicit fault-injection cutpoints modeling abrupt `SIGKILL` or power cut
/// during an atomic service bundle swap.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum CrashCutpoint {
    /// Complete promotion without crash.
    NoFault,
    /// Process killed after fence & CAS verification, before creating staging dir.
    SigkillBeforeStageWrite,
    /// Process killed mid-write into `staging/<gen>`, leaving truncated bytes.
    SigkillMidStageWrite,
    /// Process killed after writing staging bytes, before fsync/commit.
    SigkillAfterStageBeforeFsync,
    /// Process killed after committing immutable `generations/<gen>`, before creating `current.next`.
    SigkillAfterCommitBeforeTempSymlink,
    /// Process killed after writing `current.next` symlink, before atomic `rename(current.next, current)`.
    SigkillAfterTempSymlinkBeforeAtomicRename,
    /// Process killed immediately after atomic `rename(current.next, current)`.
    SigkillImmediatelyAfterAtomicRename,
}

impl CrashCutpoint {
    /// All cutpoints in deterministic order for exhaustive testing and entropy selection.
    pub const ALL: [Self; 7] = [
        Self::NoFault,
        Self::SigkillBeforeStageWrite,
        Self::SigkillMidStageWrite,
        Self::SigkillAfterStageBeforeFsync,
        Self::SigkillAfterCommitBeforeTempSymlink,
        Self::SigkillAfterTempSymlinkBeforeAtomicRename,
        Self::SigkillImmediatelyAfterAtomicRename,
    ];
}

/// Typed rejection reasons when validating a Kiln claim fence for bundle promotion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FenceRejection {
    /// Current timestamp is at or past the claim lease expiry.
    Expired,
    /// Claim fence epoch is older than the authority's current monotonic epoch.
    SupersededEpoch,
    /// Claim holder does not match the active lease holder recorded by Kiln.
    HolderMismatch,
    /// Claim scope unit does not authorize the target service bundle unit.
    ScopeMismatch,
}

/// Typed rejection reasons when validating a Tailscale CAS listener bind address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CasBindError {
    /// Input is not a valid `<ip>:<port>` socket address.
    InvalidSocketAddr,
    /// Port `0` is forbidden for deterministic fleet CAS listeners.
    ZeroPort,
    /// Wildcard bind (`0.0.0.0` or `::`) is forbidden; must bind explicitly to Tailscale IP.
    UnspecifiedAddress,
    /// Loopback bind (`127.0.0.0/8` or `::1`) is not a Tailscale peer address.
    LoopbackAddress,
    /// IPv4 address outside Tailscale CGNAT `100.64.0.0/10` (e.g., `8.8.8.8`, RFC1918 LAN).
    NonTailscaleIpv4,
    /// IPv6 address outside Tailscale ULA `fd7a:115c:a1e0::/48`.
    NonTailscaleIpv6,
}

/// Typed failure reasons for service bundle promotion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BundlePromotionError {
    /// Kiln claim fence rejected promotion before any filesystem mutation.
    FenceRejected(FenceRejection),
    /// Expected BLAKE3 digest string was malformed (missing `b3:` prefix or non-64-hex).
    InvalidDigestFormat,
    /// Payload exceeded bounded CAS artifact size limit.
    PayloadTooLarge,
    /// Recomputed BLAKE3 digest did not match expected digest (e.g., 1-bit flip).
    CasDigestMismatch,
    /// Target generation ID was empty or contained path traversal characters.
    InvalidGenerationId,
    /// Simulated abrupt `SIGKILL` / power-cut occurred at the given cutpoint.
    CrashedAt(CrashCutpoint),
}

/// Validated Tailscale CAS listener socket address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TailscaleCasBind {
    pub addr: SocketAddr,
}

/// Check whether an IPv4 address lies strictly within Tailscale's CGNAT `100.64.0.0/10` range.
#[must_use]
pub const fn is_tailscale_ipv4(ip: Ipv4Addr) -> bool {
    let octets = ip.octets();
    octets[0] == 100 && (octets[1] & 0b1100_0000) == 64
}

/// Check whether an IPv6 address lies strictly within Tailscale's ULA `fd7a:115c:a1e0::/48` range.
#[must_use]
pub const fn is_tailscale_ipv6(ip: Ipv6Addr) -> bool {
    let segs = ip.segments();
    segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
}

/// Parse and validate a CAS peer listener bind address, failing closed on any
/// non-Tailscale address (`0.0.0.0`, `8.8.8.8`, LAN, loopback, wildcard IPv6, port 0).
pub fn validate_tailscale_cas_bind(raw: &str) -> Result<TailscaleCasBind, CasBindError> {
    let addr: SocketAddr = raw
        .trim()
        .parse()
        .map_err(|_| CasBindError::InvalidSocketAddr)?;
    if addr.port() == 0 {
        return Err(CasBindError::ZeroPort);
    }
    match addr.ip() {
        IpAddr::V4(v4) => {
            if v4.is_unspecified() {
                return Err(CasBindError::UnspecifiedAddress);
            }
            if v4.is_loopback() {
                return Err(CasBindError::LoopbackAddress);
            }
            if !is_tailscale_ipv4(v4) {
                return Err(CasBindError::NonTailscaleIpv4);
            }
            Ok(TailscaleCasBind { addr })
        }
        IpAddr::V6(v6) => {
            if v6.is_unspecified() {
                return Err(CasBindError::UnspecifiedAddress);
            }
            if v6.is_loopback() {
                return Err(CasBindError::LoopbackAddress);
            }
            if !is_tailscale_ipv6(v6) {
                return Err(CasBindError::NonTailscaleIpv6);
            }
            Ok(TailscaleCasBind { addr })
        }
    }
}

/// Compute a canonical `b3:<64-lowercase-hex>` digest for `payload`.
#[must_use]
pub fn compute_b3_digest(payload: &[u8]) -> String {
    format!("{BLAKE3_PREFIX}{}", blake3::hash(payload).to_hex())
}

/// Verified CAS artifact whose payload matches its expected BLAKE3 digest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedCasArtifact {
    pub digest: String,
    pub payload: Vec<u8>,
}

/// Verify a fetched Tailscale CAS payload against its expected `b3:<hex>` digest
/// before any staging directory is created.
pub fn verify_cas_artifact(
    expected_digest: &str,
    payload: &[u8],
) -> Result<VerifiedCasArtifact, BundlePromotionError> {
    if payload.len() > MAX_CAS_PAYLOAD_BYTES {
        return Err(BundlePromotionError::PayloadTooLarge);
    }
    let hex_part = expected_digest
        .strip_prefix(BLAKE3_PREFIX)
        .ok_or(BundlePromotionError::InvalidDigestFormat)?;
    if hex_part.len() != 64 || !hex_part.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(BundlePromotionError::InvalidDigestFormat);
    }
    let expected_hash = blake3::Hash::from_hex(hex_part)
        .map_err(|_| BundlePromotionError::InvalidDigestFormat)?;
    let actual_hash = blake3::hash(payload);
    if actual_hash != expected_hash {
        return Err(BundlePromotionError::CasDigestMismatch);
    }
    Ok(VerifiedCasArtifact {
        digest: expected_digest.to_owned(),
        payload: payload.to_vec(),
    })
}

/// Kiln claim fence presented by a deployer attempting to promote a service bundle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClaimFence {
    pub holder: String,
    pub scope_unit: String,
    pub fence_epoch: u64,
    pub expires_at_ms: u64,
}

/// Authoritative Kiln control-plane view at the instant of promotion.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AuthorityFenceView {
    pub current_epoch: u64,
    pub active_holder: String,
    pub target_unit: String,
    pub now_ms: u64,
}

/// Fail-closed Kiln claim fence check required prior to mutating any service bundle.
pub fn verify_promotion_fence(
    fence: &ClaimFence,
    authority: &AuthorityFenceView,
) -> Result<(), FenceRejection> {
    if authority.now_ms >= fence.expires_at_ms {
        return Err(FenceRejection::Expired);
    }
    if fence.fence_epoch < authority.current_epoch {
        return Err(FenceRejection::SupersededEpoch);
    }
    if fence.holder != authority.active_holder {
        return Err(FenceRejection::HolderMismatch);
    }
    if fence.scope_unit != authority.target_unit {
        return Err(FenceRejection::ScopeMismatch);
    }
    Ok(())
}

/// In-flight staged bundle directory (`staging/<gen>`), never directly pointed to by `current`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StagedBundle {
    pub partial_payload: Vec<u8>,
    pub expected_digest: String,
    pub fsynced: bool,
}

/// Immutable committed bundle generation (`generations/<gen>`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommittedGeneration {
    pub generation_id: String,
    pub digest: String,
    pub payload: Vec<u8>,
    pub complete: bool,
    pub fsynced: bool,
}

/// Pure model of an atomic OnixOS service bundle store (`generations/`, `staging/`,
/// `current.next` temp symlink, and `current` active symlink).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServiceBundleStore {
    pub generations: BTreeMap<String, CommittedGeneration>,
    pub staging: BTreeMap<String, StagedBundle>,
    pub current_symlink: String,
    pub temp_symlink: Option<String>,
}

impl ServiceBundleStore {
    /// Initialize a bundle store with one valid, fsynced genesis generation.
    #[must_use]
    pub fn with_genesis(generation_id: &str, payload: Vec<u8>) -> Self {
        let digest = compute_b3_digest(&payload);
        let mut generations = BTreeMap::new();
        generations.insert(
            generation_id.to_owned(),
            CommittedGeneration {
                generation_id: generation_id.to_owned(),
                digest,
                payload,
                complete: true,
                fsynced: true,
            },
        );
        Self {
            generations,
            staging: BTreeMap::new(),
            current_symlink: format!("generations/{generation_id}"),
            temp_symlink: None,
        }
    }

    /// Resolve the active generation ID from `current_symlink` if it strictly targets
    /// an immutable committed `generations/<id>` entry.
    #[must_use]
    pub fn active_generation(&self) -> Option<&CommittedGeneration> {
        let id = self.current_symlink.strip_prefix("generations/")?;
        self.generations.get(id)
    }

    /// Check that `current_symlink` points strictly to an existing, complete, fsynced,
    /// BLAKE3-verified committed generation (never dangling, never staging, never half-written).
    #[must_use]
    pub fn active_symlink_is_valid(&self) -> bool {
        let Some(gen_entry) = self.active_generation() else {
            return false;
        };
        gen_entry.complete
            && gen_entry.fsynced
            && compute_b3_digest(&gen_entry.payload) == gen_entry.digest
    }

    /// Perform crash recovery: prune incomplete `staging/` directories and orphan
    /// `current.next` temporary symlinks without ever mutating `current_symlink`.
    pub fn recover_after_crash(&mut self) {
        self.staging.clear();
        self.temp_symlink = None;
    }

    /// Prune oldest non-active generations when the store exceeds `MAX_RETAINED_GENERATIONS`.
    fn enforce_generation_bound(&mut self) {
        let active_id = self
            .current_symlink
            .strip_prefix("generations/")
            .map(str::to_owned);
        while self.generations.len() > MAX_RETAINED_GENERATIONS {
            let victim = self
                .generations
                .keys()
                .find(|k| active_id.as_deref() != Some(k.as_str()))
                .cloned();
            if let Some(id) = victim {
                self.generations.remove(&id);
            } else {
                break;
            }
        }
    }
}

/// Validate a generation identifier (non-empty, ASCII alphanumeric/hyphen/underscore, no traversal).
#[must_use]
fn is_valid_generation_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Execute an atomic service bundle promotion under an optional `SIGKILL` / power-cut
/// fault injection cutpoint.
///
/// Order of operations:
/// 1. Validate generation ID.
/// 2. Verify Kiln claim fence (fail closed before any store mutation).
/// 3. Verify fetched CAS artifact BLAKE3 digest (fail closed before staging).
/// 4. Stage payload into `staging/<gen>`, fsync, commit into `generations/<gen>`.
/// 5. Write `current.next -> generations/<gen>`.
/// 6. Atomically `rename(current.next, current)`.
pub fn promote_service_bundle(
    store: &mut ServiceBundleStore,
    generation_id: &str,
    expected_digest: &str,
    fetched_payload: &[u8],
    fence: &ClaimFence,
    authority: &AuthorityFenceView,
    cutpoint: CrashCutpoint,
) -> Result<String, BundlePromotionError> {
    if !is_valid_generation_id(generation_id) {
        return Err(BundlePromotionError::InvalidGenerationId);
    }

    // Gate 1: Kiln claim fence check — zero mutation on failure.
    verify_promotion_fence(fence, authority).map_err(BundlePromotionError::FenceRejected)?;

    // Gate 2: Tailscale CAS BLAKE3 verification — zero staging on failure.
    let verified = verify_cas_artifact(expected_digest, fetched_payload)?;

    if cutpoint == CrashCutpoint::SigkillBeforeStageWrite {
        return Err(BundlePromotionError::CrashedAt(cutpoint));
    }

    // Step 3: Stage into `staging/<gen>`.
    if cutpoint == CrashCutpoint::SigkillMidStageWrite {
        let half_len = verified.payload.len() / 2;
        let partial = verified
            .payload
            .get(..half_len)
            .map(<[u8]>::to_vec)
            .unwrap_or_default();
        store.staging.insert(
            generation_id.to_owned(),
            StagedBundle {
                partial_payload: partial,
                expected_digest: verified.digest,
                fsynced: false,
            },
        );
        return Err(BundlePromotionError::CrashedAt(cutpoint));
    }

    store.staging.insert(
        generation_id.to_owned(),
        StagedBundle {
            partial_payload: verified.payload.clone(),
            expected_digest: verified.digest.clone(),
            fsynced: false,
        },
    );

    if cutpoint == CrashCutpoint::SigkillAfterStageBeforeFsync {
        return Err(BundlePromotionError::CrashedAt(cutpoint));
    }

    // Step 4: Fsync and promote staged dir into immutable `generations/<gen>`.
    if let Some(staged) = store.staging.get_mut(generation_id) {
        staged.fsynced = true;
    }
    store.staging.remove(generation_id);
    store.generations.insert(
        generation_id.to_owned(),
        CommittedGeneration {
            generation_id: generation_id.to_owned(),
            digest: verified.digest,
            payload: verified.payload,
            complete: true,
            fsynced: true,
        },
    );

    if cutpoint == CrashCutpoint::SigkillAfterCommitBeforeTempSymlink {
        return Err(BundlePromotionError::CrashedAt(cutpoint));
    }

    // Step 5: Create `current.next` temp symlink pointing to committed generation.
    let next_target = format!("generations/{generation_id}");
    store.temp_symlink = Some(next_target.clone());

    if cutpoint == CrashCutpoint::SigkillAfterTempSymlinkBeforeAtomicRename {
        return Err(BundlePromotionError::CrashedAt(cutpoint));
    }

    // Step 6: Atomic rename(current.next, current).
    store.current_symlink = next_target;
    store.temp_symlink = None;
    store.enforce_generation_bound();

    if cutpoint == CrashCutpoint::SigkillImmediatelyAfterAtomicRename {
        return Err(BundlePromotionError::CrashedAt(cutpoint));
    }

    Ok(generation_id.to_owned())
}

/// Flip exactly one bit in `payload` at `(byte_idx % len, bit_idx % 8)`.
/// Returns `None` only if `payload` is empty.
#[must_use]
pub fn flip_single_bit(payload: &[u8], byte_idx: usize, bit_idx: u8) -> Option<Vec<u8>> {
    if payload.is_empty() {
        return None;
    }
    let mut mutated = payload.to_vec();
    let idx = byte_idx % mutated.len();
    let mask = 1u8 << (bit_idx % 8);
    if let Some(slot) = mutated.get_mut(idx) {
        *slot ^= mask;
    }
    Some(mutated)
}

/// Run the ChaosControl-guided Phase 3A atomic service bundle, CAS integrity,
/// Kiln claim fence, and Tailscale bind invariant suite.
pub fn run_service_bundle_chaos(
    entropy: &mut dyn ChaosEntropy,
    steps: usize,
    oracle: &mut AssertionOracle,
) -> (String, usize) {
    let bounded_steps = steps.clamp(16, 256);
    let mut store = ServiceBundleStore::with_genesis("gen-0000", b"kiln-genesis-bundle-v0".to_vec());
    let mut hasher = blake3::Hasher::new();

    let mut authority_epoch: u64 = 10;
    let mut now_ms: u64 = 1_765_000_000_000;

    let mut promotion_committed_seen = false;
    let mut sigkill_rollback_seen = false;
    let mut cas_tamper_rejected_seen = false;
    let mut fence_rejection_seen = false;
    let mut non_tailscale_bind_rejected_seen = false;

    let candidate_binds = [
        ("100.100.103.95:7780", true),
        ("100.108.13.4:7780", true),
        ("100.64.0.1:7780", true),
        ("100.127.255.254:7780", true),
        ("[fd7a:115c:a1e0::1]:7780", true),
        ("0.0.0.0:7780", false),
        ("8.8.8.8:7780", false),
        ("127.0.0.1:7780", false),
        ("192.168.1.50:7780", false),
        ("10.0.0.5:7780", false),
        ("100.63.255.255:7780", false),
        ("100.128.0.1:7780", false),
        ("[::]:7780", false),
        ("[::1]:7780", false),
        ("100.100.103.95:0", false),
    ];

    for step in 0..bounded_steps {
        now_ms = now_ms.saturating_add(1_000);
        let mode = entropy.choose(4);
        let gen_id = format!("gen-{:04}", step + 1);
        let payload = format!(
            "onix-service-bundle-step-{step}-nonce-{:016x}",
            entropy.next_u64()
        )
        .into_bytes();
        let expected_digest = compute_b3_digest(&payload);

        let valid_fence = ClaimFence {
            holder: "kiln-ship-worker".to_owned(),
            scope_unit: "onixresearch/kiln crates/kiln-onixos-pilot".to_owned(),
            fence_epoch: authority_epoch,
            expires_at_ms: now_ms.saturating_add(60_000),
        };
        let authority = AuthorityFenceView {
            current_epoch: authority_epoch,
            active_holder: "kiln-ship-worker".to_owned(),
            target_unit: "onixresearch/kiln crates/kiln-onixos-pilot".to_owned(),
            now_ms,
        };

        match mode {
            0 => {
                // Mid-swap SIGKILL / power-cut atomicity invariant.
                let old_symlink = store.current_symlink.clone();
                let new_symlink = format!("generations/{gen_id}");
                let cut_idx = entropy.choose(CrashCutpoint::ALL.len());
                let cutpoint = CrashCutpoint::ALL
                    .get(cut_idx)
                    .copied()
                    .unwrap_or(CrashCutpoint::NoFault);

                let outcome = promote_service_bundle(
                    &mut store,
                    &gen_id,
                    &expected_digest,
                    &payload,
                    &valid_fence,
                    &authority,
                    cutpoint,
                );

                let symlink_either_old_or_new =
                    store.current_symlink == old_symlink || store.current_symlink == new_symlink;
                let atomicity_ok = symlink_either_old_or_new && store.active_symlink_is_valid();

                cc_assert_always!(
                    atomicity_ok,
                    "kiln.service_bundle.sigkill_symlink_atomicity",
                    &json!({
                        "step": step,
                        "old": old_symlink,
                        "current": store.current_symlink,
                        "expected_new": new_symlink,
                    })
                );
                oracle.record(
                    "kiln.service_bundle.sigkill_symlink_atomicity",
                    PropertyKind::Always,
                    atomicity_ok,
                );

                match outcome {
                    Ok(_) => {
                        promotion_committed_seen = true;
                        authority_epoch = authority_epoch.saturating_add(1);
                    }
                    Err(BundlePromotionError::CrashedAt(
                        CrashCutpoint::SigkillImmediatelyAfterAtomicRename,
                    )) => {
                        promotion_committed_seen = true;
                        authority_epoch = authority_epoch.saturating_add(1);
                    }
                    Err(BundlePromotionError::CrashedAt(_)) => {
                        sigkill_rollback_seen |= store.current_symlink == old_symlink;
                    }
                    Err(_) => {}
                }

                // Recover from any injected crash and verify clean store + valid active symlink.
                store.recover_after_crash();
                let recovery_ok = store.staging.is_empty()
                    && store.temp_symlink.is_none()
                    && store.active_symlink_is_valid();
                cc_assert_always!(
                    recovery_ok,
                    "kiln.service_bundle.sigkill_recovery_clean",
                    &json!({ "step": step, "current": store.current_symlink })
                );
                oracle.record(
                    "kiln.service_bundle.sigkill_recovery_clean",
                    PropertyKind::Always,
                    recovery_ok,
                );
                hasher.update(store.current_symlink.as_bytes());
            }
            1 => {
                // BLAKE3 1-bit flip tampering on Tailscale CAS fetch: must fail closed before staging.
                let before_snapshot = store.clone();
                let byte_idx = entropy.choose(payload.len());
                let bit_idx = u8::try_from(entropy.choose(8)).unwrap_or(0);
                let tampered = flip_single_bit(&payload, byte_idx, bit_idx).unwrap_or_default();

                let res = promote_service_bundle(
                    &mut store,
                    &gen_id,
                    &expected_digest,
                    &tampered,
                    &valid_fence,
                    &authority,
                    CrashCutpoint::NoFault,
                );

                let rejected_fail_closed =
                    res == Err(BundlePromotionError::CasDigestMismatch) && store == before_snapshot;
                cas_tamper_rejected_seen |= rejected_fail_closed;

                cc_assert_always!(
                    rejected_fail_closed,
                    "kiln.service_bundle.cas_bitflip_fail_closed",
                    &json!({ "step": step, "byte_idx": byte_idx, "bit_idx": bit_idx })
                );
                oracle.record(
                    "kiln.service_bundle.cas_bitflip_fail_closed",
                    PropertyKind::Always,
                    rejected_fail_closed,
                );
                hasher.update(&(byte_idx as u64).to_le_bytes());
            }
            2 => {
                // Expired or superseded Kiln claim fence during promotion: must fail closed with zero mutation.
                let before_snapshot = store.clone();
                let bad_kind = entropy.choose(4);
                let mut bad_fence = valid_fence.clone();
                let expected_err = match bad_kind {
                    0 => {
                        bad_fence.expires_at_ms = now_ms;
                        FenceRejection::Expired
                    }
                    1 => {
                        bad_fence.fence_epoch = authority_epoch.saturating_sub(1);
                        FenceRejection::SupersededEpoch
                    }
                    2 => {
                        bad_fence.holder = "rogue-worker".to_owned();
                        FenceRejection::HolderMismatch
                    }
                    _ => {
                        bad_fence.scope_unit = "onixresearch/other-repo crates/other".to_owned();
                        FenceRejection::ScopeMismatch
                    }
                };

                let res = promote_service_bundle(
                    &mut store,
                    &gen_id,
                    &expected_digest,
                    &payload,
                    &bad_fence,
                    &authority,
                    CrashCutpoint::NoFault,
                );

                let fail_closed_no_mutation =
                    res == Err(BundlePromotionError::FenceRejected(expected_err))
                        && store == before_snapshot;
                fence_rejection_seen |= fail_closed_no_mutation;

                cc_assert_always!(
                    fail_closed_no_mutation,
                    "kiln.service_bundle.fence_expired_or_superseded_no_mutation",
                    &json!({ "step": step, "bad_kind": bad_kind })
                );
                oracle.record(
                    "kiln.service_bundle.fence_expired_or_superseded_no_mutation",
                    PropertyKind::Always,
                    fail_closed_no_mutation,
                );
                hasher.update(&(bad_kind as u64).to_le_bytes());
            }
            _ => {
                // Non-Tailscale bind address rejection (`0.0.0.0`, `8.8.8.8`, loopback, LAN, port 0).
                let idx = entropy.choose(candidate_binds.len());
                let (addr_str, should_accept) = candidate_binds
                    .get(idx)
                    .copied()
                    .unwrap_or(("0.0.0.0:7780", false));
                let parsed = validate_tailscale_cas_bind(addr_str);
                let matches_policy = parsed.is_ok() == should_accept;
                if !should_accept && parsed.is_err() {
                    non_tailscale_bind_rejected_seen = true;
                }

                cc_assert_always!(
                    matches_policy,
                    "kiln.service_bundle.tailscale_cas_bind_strict",
                    &json!({ "addr": addr_str, "expected_accept": should_accept, "actual_accept": parsed.is_ok() })
                );
                oracle.record(
                    "kiln.service_bundle.tailscale_cas_bind_strict",
                    PropertyKind::Always,
                    matches_policy,
                );
                hasher.update(addr_str.as_bytes());
            }
        }
    }

    cc_assert_sometimes!(
        promotion_committed_seen,
        "kiln.service_bundle.atomic_promotion_committed",
        &json!({ "committed": promotion_committed_seen })
    );
    oracle.record(
        "kiln.service_bundle.atomic_promotion_committed",
        PropertyKind::Sometimes,
        promotion_committed_seen,
    );

    cc_assert_sometimes!(
        sigkill_rollback_seen,
        "kiln.service_bundle.sigkill_rollback_observed",
        &json!({ "rollback_seen": sigkill_rollback_seen })
    );
    oracle.record(
        "kiln.service_bundle.sigkill_rollback_observed",
        PropertyKind::Sometimes,
        sigkill_rollback_seen,
    );

    cc_assert_sometimes!(
        cas_tamper_rejected_seen,
        "kiln.service_bundle.cas_tamper_rejected",
        &json!({ "tamper_rejected": cas_tamper_rejected_seen })
    );
    oracle.record(
        "kiln.service_bundle.cas_tamper_rejected",
        PropertyKind::Sometimes,
        cas_tamper_rejected_seen,
    );

    cc_assert_sometimes!(
        fence_rejection_seen,
        "kiln.service_bundle.fence_rejection_observed",
        &json!({ "fence_rejected": fence_rejection_seen })
    );
    oracle.record(
        "kiln.service_bundle.fence_rejection_observed",
        PropertyKind::Sometimes,
        fence_rejection_seen,
    );

    cc_assert_sometimes!(
        non_tailscale_bind_rejected_seen,
        "kiln.service_bundle.non_tailscale_bind_rejected",
        &json!({ "non_tailscale_rejected": non_tailscale_bind_rejected_seen })
    );
    oracle.record(
        "kiln.service_bundle.non_tailscale_bind_rejected",
        PropertyKind::Sometimes,
        non_tailscale_bind_rejected_seen,
    );

    cc_assert_reachable!(
        "kiln.service_bundle.chaos_completed",
        &json!({ "steps": bounded_steps })
    );
    oracle.record(
        "kiln.service_bundle.chaos_completed",
        PropertyKind::Reachable,
        true,
    );

    (hasher.finalize().to_hex().to_string(), bounded_steps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SeededEntropy;

    fn sample_fence_and_authority() -> (ClaimFence, AuthorityFenceView) {
        let fence = ClaimFence {
            holder: "agent-a".to_owned(),
            scope_unit: "onixresearch/kiln crates/kiln-onixos-pilot".to_owned(),
            fence_epoch: 5,
            expires_at_ms: 2_000_000,
        };
        let authority = AuthorityFenceView {
            current_epoch: 5,
            active_holder: "agent-a".to_owned(),
            target_unit: "onixresearch/kiln crates/kiln-onixos-pilot".to_owned(),
            now_ms: 1_900_000,
        };
        (fence, authority)
    }

    #[test]
    fn sigkill_at_every_cutpoint_preserves_atomic_valid_symlink() {
        let (fence, authority) = sample_fence_and_authority();
        let payload = b"service-bundle-v2-payload".to_vec();
        let digest = compute_b3_digest(&payload);

        for cutpoint in CrashCutpoint::ALL {
            let mut store = ServiceBundleStore::with_genesis("gen-0", b"service-bundle-v1".to_vec());
            let res = promote_service_bundle(
                &mut store,
                "gen-1",
                &digest,
                &payload,
                &fence,
                &authority,
                cutpoint,
            );

            match cutpoint {
                CrashCutpoint::NoFault => {
                    assert_eq!(res, Ok("gen-1".to_owned()));
                    assert_eq!(store.current_symlink, "generations/gen-1");
                }
                CrashCutpoint::SigkillImmediatelyAfterAtomicRename => {
                    assert_eq!(res, Err(BundlePromotionError::CrashedAt(cutpoint)));
                    assert_eq!(store.current_symlink, "generations/gen-1");
                }
                CrashCutpoint::SigkillBeforeStageWrite
                | CrashCutpoint::SigkillMidStageWrite
                | CrashCutpoint::SigkillAfterStageBeforeFsync
                | CrashCutpoint::SigkillAfterCommitBeforeTempSymlink
                | CrashCutpoint::SigkillAfterTempSymlinkBeforeAtomicRename => {
                    assert_eq!(res, Err(BundlePromotionError::CrashedAt(cutpoint)));
                    assert_eq!(store.current_symlink, "generations/gen-0");
                }
            }

            assert!(
                store.active_symlink_is_valid(),
                "active symlink must always point to a complete, fsynced, digest-verified generation at {cutpoint:?}"
            );
            store.recover_after_crash();
            assert!(store.staging.is_empty());
            assert!(store.temp_symlink.is_none());
            assert!(store.active_symlink_is_valid());
        }
    }

    #[test]
    fn cas_single_bit_flip_rejects_fail_closed_before_staging() {
        let (fence, authority) = sample_fence_and_authority();
        let payload = b"hermetic-mantle-service-closure-bytes".to_vec();
        let expected_digest = compute_b3_digest(&payload);
        let mut store = ServiceBundleStore::with_genesis("gen-0", b"genesis".to_vec());
        let snapshot = store.clone();

        for byte_idx in [0, payload.len() / 2, payload.len() - 1] {
            for bit_idx in 0..8u8 {
                let tampered = flip_single_bit(&payload, byte_idx, bit_idx);
                assert!(tampered.is_some());
                if let Some(bytes) = tampered {
                    let res = promote_service_bundle(
                        &mut store,
                        "gen-1",
                        &expected_digest,
                        &bytes,
                        &fence,
                        &authority,
                        CrashCutpoint::NoFault,
                    );
                    assert_eq!(res, Err(BundlePromotionError::CasDigestMismatch));
                    assert_eq!(store, snapshot, "store must remain untouched on CAS tamper");
                }
            }
        }
    }

    #[test]
    fn expired_and_superseded_fences_reject_without_mutating_active_bundle() {
        let (base_fence, authority) = sample_fence_and_authority();
        let payload = b"valid-payload".to_vec();
        let digest = compute_b3_digest(&payload);
        let mut store = ServiceBundleStore::with_genesis("gen-0", b"genesis".to_vec());
        let snapshot = store.clone();

        let mut expired = base_fence.clone();
        expired.expires_at_ms = authority.now_ms;
        assert_eq!(
            promote_service_bundle(
                &mut store,
                "gen-1",
                &digest,
                &payload,
                &expired,
                &authority,
                CrashCutpoint::NoFault,
            ),
            Err(BundlePromotionError::FenceRejected(FenceRejection::Expired))
        );
        assert_eq!(store, snapshot);

        let mut superseded = base_fence.clone();
        superseded.fence_epoch = authority.current_epoch - 1;
        assert_eq!(
            promote_service_bundle(
                &mut store,
                "gen-1",
                &digest,
                &payload,
                &superseded,
                &authority,
                CrashCutpoint::NoFault,
            ),
            Err(BundlePromotionError::FenceRejected(
                FenceRejection::SupersededEpoch
            ))
        );
        assert_eq!(store, snapshot);

        let mut wrong_holder = base_fence.clone();
        wrong_holder.holder = "agent-b".to_owned();
        assert_eq!(
            promote_service_bundle(
                &mut store,
                "gen-1",
                &digest,
                &payload,
                &wrong_holder,
                &authority,
                CrashCutpoint::NoFault,
            ),
            Err(BundlePromotionError::FenceRejected(
                FenceRejection::HolderMismatch
            ))
        );
        assert_eq!(store, snapshot);

        let mut wrong_scope = base_fence;
        wrong_scope.scope_unit = "onixresearch/other crates/foo".to_owned();
        assert_eq!(
            promote_service_bundle(
                &mut store,
                "gen-1",
                &digest,
                &payload,
                &wrong_scope,
                &authority,
                CrashCutpoint::NoFault,
            ),
            Err(BundlePromotionError::FenceRejected(
                FenceRejection::ScopeMismatch
            ))
        );
        assert_eq!(store, snapshot);
    }

    #[test]
    fn tailscale_cas_bind_accepts_only_tailscale_ips_and_rejects_public_or_wildcard() {
        assert!(validate_tailscale_cas_bind("100.100.103.95:7780").is_ok());
        assert!(validate_tailscale_cas_bind("100.108.13.4:7780").is_ok());
        assert!(validate_tailscale_cas_bind("100.64.0.1:7780").is_ok());
        assert!(validate_tailscale_cas_bind("100.127.255.254:7780").is_ok());
        assert!(validate_tailscale_cas_bind("[fd7a:115c:a1e0::42]:7780").is_ok());

        assert_eq!(
            validate_tailscale_cas_bind("0.0.0.0:7780"),
            Err(CasBindError::UnspecifiedAddress)
        );
        assert_eq!(
            validate_tailscale_cas_bind("[::]:7780"),
            Err(CasBindError::UnspecifiedAddress)
        );
        assert_eq!(
            validate_tailscale_cas_bind("8.8.8.8:7780"),
            Err(CasBindError::NonTailscaleIpv4)
        );
        assert_eq!(
            validate_tailscale_cas_bind("192.168.1.10:7780"),
            Err(CasBindError::NonTailscaleIpv4)
        );
        assert_eq!(
            validate_tailscale_cas_bind("100.63.255.255:7780"),
            Err(CasBindError::NonTailscaleIpv4)
        );
        assert_eq!(
            validate_tailscale_cas_bind("100.128.0.0:7780"),
            Err(CasBindError::NonTailscaleIpv4)
        );
        assert_eq!(
            validate_tailscale_cas_bind("127.0.0.1:7780"),
            Err(CasBindError::LoopbackAddress)
        );
        assert_eq!(
            validate_tailscale_cas_bind("[::1]:7780"),
            Err(CasBindError::LoopbackAddress)
        );
        assert_eq!(
            validate_tailscale_cas_bind("[2001:4860:4860::8888]:7780"),
            Err(CasBindError::NonTailscaleIpv6)
        );
        assert_eq!(
            validate_tailscale_cas_bind("100.100.103.95:0"),
            Err(CasBindError::ZeroPort)
        );
        assert_eq!(
            validate_tailscale_cas_bind("not-an-addr"),
            Err(CasBindError::InvalidSocketAddr)
        );
    }

    #[test]
    fn service_bundle_chaos_is_deterministic_and_satisfies_all_properties() {
        let mut e1 = SeededEntropy::new(0x5E2B_0001);
        let mut o1 = AssertionOracle::new();
        let (d1, s1) = run_service_bundle_chaos(&mut e1, 96, &mut o1);

        let mut e2 = SeededEntropy::new(0x5E2B_0001);
        let mut o2 = AssertionOracle::new();
        let (d2, s2) = run_service_bundle_chaos(&mut e2, 96, &mut o2);

        assert_eq!(d1, d2);
        assert_eq!(s1, s2);
        assert!(
            o1.unsatisfied().is_empty(),
            "unsatisfied properties: {:?}",
            o1.unsatisfied()
        );
    }
}
