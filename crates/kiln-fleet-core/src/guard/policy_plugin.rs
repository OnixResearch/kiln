//! Deterministic WASM policy plugin and zero-secret credential-broker boundary
//! contract (`no_std + alloc`).
//!
//! Policy plugins run inside a strictly capability-bounded WASM sandbox with
//! explicit fuel and memory ceilings and zero ambient authority (no wall clock,
//! no raw network, no raw filesystem, and no raw credentials). All external
//! interactions that require credentials go through an out-of-band credential
//! broker presenting an opaque, fence-bound, expiring [`CredentialBrokerGrant`].
//!
//! Every check in [`evaluate_policy_admission`] is pure, deterministic over
//! explicit `now_ms: u64`, and fails closed.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Exact ASCII lowercase hexadecimal length of a BLAKE3 digest or broker grant ID.
pub const POLICY_HEX_DIGEST_LEN: usize = 64;

/// Maximum deterministic WASM execution fuel budget permitted for a policy plugin.
pub const MAX_POLICY_FUEL: u64 = 10_000_000;

/// Maximum linear memory ceiling permitted for a policy plugin (16 MiB).
pub const MAX_POLICY_MEMORY_BYTES: u64 = 16 * 1024 * 1024;

/// Common raw credential markers rejected fail-closed at the policy and broker boundary.
pub const RAW_SECRET_PATTERNS: &[&str] = &["ghp_", "github_pat_", "sk-", "AKIA", "-----BEGIN"];

/// Domain separation tag for deterministic BLAKE3 policy admission digests.
const POLICY_ADMISSION_DIGEST_DOMAIN: &[u8] = b"kiln.wasm.policy.admission.v1";

/// Exhaustive set of capabilities a deterministic WASM policy plugin may request.
///
/// Strictly excludes ambient clock, raw network, raw filesystem, and raw secret
/// access by construction.
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum PolicyCapability {
    ReadCandidateMetadata,
    ReadClaimScope,
    ReadMantleReceipt,
    EmitAdmissionDecision,
}

impl PolicyCapability {
    /// Stable canonical tag included in deterministic admission digests.
    #[must_use]
    pub const fn as_tag(self) -> &'static str {
        match self {
            Self::ReadCandidateMetadata => "read_candidate_metadata",
            Self::ReadClaimScope => "read_claim_scope",
            Self::ReadMantleReceipt => "read_mantle_receipt",
            Self::EmitAdmissionDecision => "emit_admission_decision",
        }
    }
}

/// Specification of a deterministic WASM policy plugin module and its resource
/// and capability bounds.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WasmPolicyPluginSpec {
    /// Human-readable plugin identifier.
    pub plugin_name: String,
    /// Exact 64-character lowercase hexadecimal BLAKE3 digest of the WASM module.
    pub module_blake3: String,
    /// Deterministic fuel limit (`1..=MAX_POLICY_FUEL`).
    pub max_fuel: u64,
    /// Linear memory ceiling in bytes (`1..=MAX_POLICY_MEMORY_BYTES`).
    pub max_memory_bytes: u64,
    /// Non-empty set of permitted sandbox capabilities.
    pub allowed_capabilities: Vec<PolicyCapability>,
}

/// Fence-bound, expiring, opaque credential-broker grant issued by the host
/// broker shell. Must never carry raw secrets.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialBrokerGrant {
    /// Exact 64-character lowercase hexadecimal broker grant identifier.
    pub broker_grant_id: String,
    /// Scoped target resource or unit this broker grant authorizes.
    pub scoped_target: String,
    /// Monotonic Kiln claim fence epoch to which this grant is bound.
    pub claim_fence_epoch: u64,
    /// Exclusive expiration timestamp in milliseconds since epoch (`now_ms < expires_ms`).
    pub expires_ms: u64,
    /// Opaque broker-issued handle (never a raw credential or private key).
    pub opaque_handle: String,
}

/// Pure deterministic admission verdict returned by [`evaluate_policy_admission`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum PolicyAdmissionVerdict {
    Admitted { policy_digest: String },
    InvalidPluginDigest,
    FuelLimitInvalid,
    MemoryLimitExceeded,
    EmptyCapabilities,
    RawSecretRejected,
    GrantExpired,
    FenceEpochInvalid,
}

impl PolicyAdmissionVerdict {
    /// Return `true` iff the policy plugin and broker grant were admitted.
    #[must_use]
    pub const fn is_admitted(&self) -> bool {
        match self {
            Self::Admitted { .. } => true,
            Self::InvalidPluginDigest
            | Self::FuelLimitInvalid
            | Self::MemoryLimitExceeded
            | Self::EmptyCapabilities
            | Self::RawSecretRejected
            | Self::GrantExpired
            | Self::FenceEpochInvalid => false,
        }
    }

    /// Return the deterministic `policy_digest` when admitted, or `None` when rejected.
    #[must_use]
    pub fn policy_digest(&self) -> Option<&str> {
        match self {
            Self::Admitted { policy_digest } => Some(policy_digest.as_str()),
            Self::InvalidPluginDigest
            | Self::FuelLimitInvalid
            | Self::MemoryLimitExceeded
            | Self::EmptyCapabilities
            | Self::RawSecretRejected
            | Self::GrantExpired
            | Self::FenceEpochInvalid => None,
        }
    }
}

/// Return `true` iff `value` is exactly 64 lowercase ASCII hexadecimal characters.
#[must_use]
pub fn is_valid_lowercase_hex_digest(value: &str) -> bool {
    value.len() == POLICY_HEX_DIGEST_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Detect the first raw secret marker present in `value`, if any.
#[must_use]
pub fn detect_raw_secret_pattern(value: &str) -> Option<&'static str> {
    RAW_SECRET_PATTERNS
        .iter()
        .copied()
        .find(|pattern| value.contains(pattern))
}

/// Fail-closed raw-secret detector rejecting common raw secret tokens so raw
/// credentials can never cross into a sandbox or policy plugin.
#[must_use]
pub fn contains_raw_secret(value: &str) -> bool {
    detect_raw_secret_pattern(value).is_some()
}

/// Derive a deterministic domain-separated BLAKE3 hex digest binding a
/// [`WasmPolicyPluginSpec`] and [`CredentialBrokerGrant`].
///
/// Capabilities are canonicalized (deduplicated and sorted) before hashing so
/// identical capability sets always produce the same digest.
#[must_use]
pub fn derive_policy_digest(
    plugin: &WasmPolicyPluginSpec,
    grant: &CredentialBrokerGrant,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_framed(&mut hasher, POLICY_ADMISSION_DIGEST_DOMAIN);
    update_framed(&mut hasher, plugin.plugin_name.as_bytes());
    update_framed(&mut hasher, plugin.module_blake3.as_bytes());
    hasher.update(&plugin.max_fuel.to_le_bytes());
    hasher.update(&plugin.max_memory_bytes.to_le_bytes());

    let canonical_caps: BTreeSet<PolicyCapability> =
        plugin.allowed_capabilities.iter().copied().collect();
    let cap_count = u64::try_from(canonical_caps.len()).unwrap_or(u64::MAX);
    hasher.update(&cap_count.to_le_bytes());
    for capability in canonical_caps {
        update_framed(&mut hasher, capability.as_tag().as_bytes());
    }

    update_framed(&mut hasher, grant.broker_grant_id.as_bytes());
    update_framed(&mut hasher, grant.scoped_target.as_bytes());
    hasher.update(&grant.claim_fence_epoch.to_le_bytes());
    hasher.update(&grant.expires_ms.to_le_bytes());
    update_framed(&mut hasher, grant.opaque_handle.as_bytes());

    hasher.finalize().to_hex().to_string()
}

/// Purely evaluate whether a [`WasmPolicyPluginSpec`] and
/// [`CredentialBrokerGrant`] may be admitted at explicit deterministic time
/// `now_ms` under minimum active claim fence `min_active_fence`.
///
/// Enforces fail-closed in order:
/// 1. Raw secret leak check across all plugin and grant string fields
/// 2. 64-char lowercase hex validation for `plugin.module_blake3` and `grant.broker_grant_id`
/// 3. Non-zero fuel budget within `MAX_POLICY_FUEL`
/// 4. Non-zero memory ceiling within `MAX_POLICY_MEMORY_BYTES`
/// 5. Non-empty `allowed_capabilities`
/// 6. Non-expired grant (`now_ms < grant.expires_ms`)
/// 7. Active monotonic fence epoch (`grant.claim_fence_epoch > 0 && grant.claim_fence_epoch >= min_active_fence`)
#[must_use]
pub fn evaluate_policy_admission(
    plugin: &WasmPolicyPluginSpec,
    grant: &CredentialBrokerGrant,
    min_active_fence: u64,
    now_ms: u64,
) -> PolicyAdmissionVerdict {
    if contains_raw_secret(&plugin.plugin_name)
        || contains_raw_secret(&plugin.module_blake3)
        || contains_raw_secret(&grant.broker_grant_id)
        || contains_raw_secret(&grant.scoped_target)
        || contains_raw_secret(&grant.opaque_handle)
    {
        return PolicyAdmissionVerdict::RawSecretRejected;
    }

    if !is_valid_lowercase_hex_digest(&plugin.module_blake3)
        || !is_valid_lowercase_hex_digest(&grant.broker_grant_id)
    {
        return PolicyAdmissionVerdict::InvalidPluginDigest;
    }

    if plugin.max_fuel == 0 || plugin.max_fuel > MAX_POLICY_FUEL {
        return PolicyAdmissionVerdict::FuelLimitInvalid;
    }

    if plugin.max_memory_bytes == 0 || plugin.max_memory_bytes > MAX_POLICY_MEMORY_BYTES {
        return PolicyAdmissionVerdict::MemoryLimitExceeded;
    }

    if plugin.allowed_capabilities.is_empty() {
        return PolicyAdmissionVerdict::EmptyCapabilities;
    }

    if now_ms >= grant.expires_ms {
        return PolicyAdmissionVerdict::GrantExpired;
    }

    if grant.claim_fence_epoch == 0 || grant.claim_fence_epoch < min_active_fence {
        return PolicyAdmissionVerdict::FenceEpochInvalid;
    }

    PolicyAdmissionVerdict::Admitted {
        policy_digest: derive_policy_digest(plugin, grant),
    }
}

fn update_framed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    let len = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const VALID_MODULE_HEX: &str =
        "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    const VALID_GRANT_HEX: &str =
        "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210";

    fn valid_plugin() -> WasmPolicyPluginSpec {
        WasmPolicyPluginSpec {
            plugin_name: "candidate-gate-v1".to_string(),
            module_blake3: VALID_MODULE_HEX.to_string(),
            max_fuel: 250_000,
            max_memory_bytes: 4 * 1024 * 1024,
            allowed_capabilities: vec![
                PolicyCapability::ReadCandidateMetadata,
                PolicyCapability::ReadClaimScope,
                PolicyCapability::ReadMantleReceipt,
                PolicyCapability::EmitAdmissionDecision,
            ],
        }
    }

    fn valid_grant() -> CredentialBrokerGrant {
        CredentialBrokerGrant {
            broker_grant_id: VALID_GRANT_HEX.to_string(),
            scoped_target: "onixresearch/kiln crates/kiln-fleet-core/src/guard".to_string(),
            claim_fence_epoch: 42,
            expires_ms: 100_000,
            opaque_handle: "broker-handle:lease-9f2a".to_string(),
        }
    }

    #[test]
    fn admits_valid_plugin_and_broker_grant_with_deterministic_digest() {
        let plugin = valid_plugin();
        let grant = valid_grant();

        let verdict = evaluate_policy_admission(&plugin, &grant, 42, 99_999);
        assert!(verdict.is_admitted());

        let expected_digest = derive_policy_digest(&plugin, &grant);
        assert!(is_valid_lowercase_hex_digest(&expected_digest));
        assert_eq!(verdict.policy_digest(), Some(expected_digest.as_str()));

        // Same inputs at an earlier timestamp or lower fence floor produce the exact same digest.
        let verdict_b = evaluate_policy_admission(&plugin, &grant, 1, 10_000);
        assert_eq!(verdict_b.policy_digest(), Some(expected_digest.as_str()));
    }

    #[test]
    fn policy_digest_is_order_and_duplicate_invariant_for_capabilities_and_sensitive_to_fields() {
        let mut plugin_a = valid_plugin();
        plugin_a.allowed_capabilities = vec![
            PolicyCapability::EmitAdmissionDecision,
            PolicyCapability::ReadCandidateMetadata,
            PolicyCapability::EmitAdmissionDecision,
        ];

        let mut plugin_b = valid_plugin();
        plugin_b.allowed_capabilities = vec![
            PolicyCapability::ReadCandidateMetadata,
            PolicyCapability::EmitAdmissionDecision,
        ];

        let grant = valid_grant();
        assert_eq!(
            derive_policy_digest(&plugin_a, &grant),
            derive_policy_digest(&plugin_b, &grant)
        );

        let mut grant_changed = valid_grant();
        grant_changed.opaque_handle = "broker-handle:lease-other".to_string();
        assert_ne!(
            derive_policy_digest(&plugin_a, &grant),
            derive_policy_digest(&plugin_a, &grant_changed)
        );

        let mut plugin_changed = plugin_a.clone();
        plugin_changed.max_fuel += 1;
        assert_ne!(
            derive_policy_digest(&plugin_a, &grant),
            derive_policy_digest(&plugin_changed, &grant)
        );
    }

    #[test]
    fn rejects_invalid_plugin_and_grant_hex_digests() {
        let grant = valid_grant();

        // Too short.
        let mut short_plugin = valid_plugin();
        short_plugin.module_blake3 = "deadbeef".to_string();
        assert_eq!(
            evaluate_policy_admission(&short_plugin, &grant, 42, 50_000),
            PolicyAdmissionVerdict::InvalidPluginDigest
        );

        // Uppercase hex must be rejected (strictly lowercase 64-hex).
        let mut upper_plugin = valid_plugin();
        upper_plugin.module_blake3 = VALID_MODULE_HEX.to_ascii_uppercase();
        assert_eq!(
            evaluate_policy_admission(&upper_plugin, &grant, 42, 50_000),
            PolicyAdmissionVerdict::InvalidPluginDigest
        );

        // Non-hex character.
        let mut non_hex_plugin = valid_plugin();
        non_hex_plugin.module_blake3 =
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz".to_string();
        assert_eq!(
            evaluate_policy_admission(&non_hex_plugin, &grant, 42, 50_000),
            PolicyAdmissionVerdict::InvalidPluginDigest
        );

        // Invalid broker_grant_id hex also fails closed.
        let plugin = valid_plugin();
        let mut bad_grant = valid_grant();
        bad_grant.broker_grant_id = "not-a-64-hex-grant-id".to_string();
        assert_eq!(
            evaluate_policy_admission(&plugin, &bad_grant, 42, 50_000),
            PolicyAdmissionVerdict::InvalidPluginDigest
        );
    }

    #[test]
    fn enforces_fuel_bounds_strictly() {
        let grant = valid_grant();

        let mut zero_fuel = valid_plugin();
        zero_fuel.max_fuel = 0;
        assert_eq!(
            evaluate_policy_admission(&zero_fuel, &grant, 42, 50_000),
            PolicyAdmissionVerdict::FuelLimitInvalid
        );

        let mut over_fuel = valid_plugin();
        over_fuel.max_fuel = MAX_POLICY_FUEL + 1;
        assert_eq!(
            evaluate_policy_admission(&over_fuel, &grant, 42, 50_000),
            PolicyAdmissionVerdict::FuelLimitInvalid
        );

        let mut exact_max_fuel = valid_plugin();
        exact_max_fuel.max_fuel = MAX_POLICY_FUEL;
        assert!(evaluate_policy_admission(&exact_max_fuel, &grant, 42, 50_000).is_admitted());
    }

    #[test]
    fn enforces_memory_bounds_strictly() {
        let grant = valid_grant();

        let mut zero_mem = valid_plugin();
        zero_mem.max_memory_bytes = 0;
        assert_eq!(
            evaluate_policy_admission(&zero_mem, &grant, 42, 50_000),
            PolicyAdmissionVerdict::MemoryLimitExceeded
        );

        let mut over_mem = valid_plugin();
        over_mem.max_memory_bytes = MAX_POLICY_MEMORY_BYTES + 1;
        assert_eq!(
            evaluate_policy_admission(&over_mem, &grant, 42, 50_000),
            PolicyAdmissionVerdict::MemoryLimitExceeded
        );

        let mut exact_max_mem = valid_plugin();
        exact_max_mem.max_memory_bytes = MAX_POLICY_MEMORY_BYTES;
        assert!(evaluate_policy_admission(&exact_max_mem, &grant, 42, 50_000).is_admitted());
    }

    #[test]
    fn rejects_empty_capabilities() {
        let mut plugin = valid_plugin();
        plugin.allowed_capabilities.clear();
        let grant = valid_grant();

        assert_eq!(
            evaluate_policy_admission(&plugin, &grant, 42, 50_000),
            PolicyAdmissionVerdict::EmptyCapabilities
        );
    }

    #[test]
    fn rejects_all_raw_secret_leak_patterns_across_fields() {
        let plugin = valid_plugin();
        let leaked_values = [
            "ghp_1234567890abcdefghijklmnopqrstuvwxyz",
            "github_pat_11AAAAAA00000000000000_secret",
            "sk-proj-abcdefghijklmnopqrstuvwxyz",
            "AKIAIOSFODNN7EXAMPLE",
            "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----",
            "Bearer ghp_embedded_token_value",
        ];

        for leaked in leaked_values {
            assert!(contains_raw_secret(leaked));

            let mut secret_handle_grant = valid_grant();
            secret_handle_grant.opaque_handle = leaked.to_string();
            assert_eq!(
                evaluate_policy_admission(&plugin, &secret_handle_grant, 42, 50_000),
                PolicyAdmissionVerdict::RawSecretRejected
            );

            let mut secret_target_grant = valid_grant();
            secret_target_grant.scoped_target = leaked.to_string();
            assert_eq!(
                evaluate_policy_admission(&plugin, &secret_target_grant, 42, 50_000),
                PolicyAdmissionVerdict::RawSecretRejected
            );

            let mut secret_plugin = valid_plugin();
            secret_plugin.plugin_name = leaked.to_string();
            assert_eq!(
                evaluate_policy_admission(&secret_plugin, &valid_grant(), 42, 50_000),
                PolicyAdmissionVerdict::RawSecretRejected
            );
        }

        assert!(!contains_raw_secret("broker-handle:lease-9f2a"));
        assert_eq!(detect_raw_secret_pattern("broker-handle:lease-9f2a"), None);
    }

    #[test]
    fn rejects_expired_grants_at_and_after_expiry() {
        let plugin = valid_plugin();
        let grant = valid_grant();

        // Exclusive expiry boundary: now_ms == expires_ms is expired.
        assert_eq!(
            evaluate_policy_admission(&plugin, &grant, 42, grant.expires_ms),
            PolicyAdmissionVerdict::GrantExpired
        );
        assert_eq!(
            evaluate_policy_admission(&plugin, &grant, 42, grant.expires_ms + 1),
            PolicyAdmissionVerdict::GrantExpired
        );
        assert!(evaluate_policy_admission(&plugin, &grant, 42, grant.expires_ms - 1).is_admitted());
    }

    #[test]
    fn rejects_superseded_or_zero_fence_epochs() {
        let plugin = valid_plugin();
        let grant = valid_grant();

        // Superseded fence: grant.claim_fence_epoch (42) < min_active_fence (43).
        assert_eq!(
            evaluate_policy_admission(&plugin, &grant, 43, 50_000),
            PolicyAdmissionVerdict::FenceEpochInvalid
        );

        // Epoch 0 is always invalid even if min_active_fence == 0.
        let mut zero_epoch_grant = valid_grant();
        zero_epoch_grant.claim_fence_epoch = 0;
        assert_eq!(
            evaluate_policy_admission(&plugin, &zero_epoch_grant, 0, 50_000),
            PolicyAdmissionVerdict::FenceEpochInvalid
        );

        // Exact fence match and newer fence are admitted.
        assert!(evaluate_policy_admission(&plugin, &grant, 42, 50_000).is_admitted());
        assert!(evaluate_policy_admission(&plugin, &grant, 10, 50_000).is_admitted());
    }

    #[test]
    fn capability_tags_and_json_roundtrip_are_stable() {
        assert_eq!(
            PolicyCapability::ReadCandidateMetadata.as_tag(),
            "read_candidate_metadata"
        );
        assert_eq!(PolicyCapability::ReadClaimScope.as_tag(), "read_claim_scope");
        assert_eq!(
            PolicyCapability::ReadMantleReceipt.as_tag(),
            "read_mantle_receipt"
        );
        assert_eq!(
            PolicyCapability::EmitAdmissionDecision.as_tag(),
            "emit_admission_decision"
        );

        let verdict = evaluate_policy_admission(&valid_plugin(), &valid_grant(), 42, 50_000);
        let encoded = serde_json::to_string(&verdict);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded = serde_json::from_str::<PolicyAdmissionVerdict>(&json);
            assert_eq!(decoded.ok(), Some(verdict));
        }
    }
}
