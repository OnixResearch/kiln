//! Pure, zero-I/O T-Minus-1 quantity contract and Valence proof-cache parsers,
//! `design.md` injectors, and contract verification cache matchers.
//!
//! Used during `cairn change create`, `cairn scaffold change`, and
//! `cairn change verify-contracts` to surface:
//! - registered dimensional/refined quantity newtypes from
//!   `kamacite.quantities-codegen.v1` receipts, and
//! - content-addressed verification receipts & provenance badges from
//!   `valence.verification-cache.v1` stores.

use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, VerifyingKey};

use crate::verified::{evidence::Blake3Hex, fleet_reuse::FleetReuseMatch};

/// Canonical schema identifier for Kamacite quantity codegen receipts.
pub const KAMACITE_QUANTITIES_SCHEMA_V1: &str = "kamacite.quantities-codegen.v1";

/// Canonical schema identifier for Valence content-addressed verification caches.
pub const VALENCE_VERIFICATION_CACHE_SCHEMA_V1: &str = "valence.verification-cache.v1";

/// Domain-separation prefix for multi-contract bundle hashes in Valence cache matching.
pub const VALENCE_CONTRACT_BUNDLE_DOMAIN_V1: &str = "cairn.valence-contract-bundle.v1\0";

/// Domain-separation prefix for Valence receipt attestation payload hashes.
pub const VALENCE_RECEIPT_ATTESTATION_DOMAIN_V1: &str = "cairn.valence-receipt-attestation.v1\0";

/// Markdown heading injected into `design.md` when `--quantity-receipt` or
/// `--valence-cache` is supplied.
pub const TMINUS1_QUANTITIES_VALENCE_DESIGN_HEADING: &str =
    "## T-Minus-1 Verified Quantities & Valence Provenance";

/// One generated dimensional/refined quantity newtype from a
/// `kamacite.quantities-codegen.v1` JSON receipt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KamaciteQuantityContract {
    pub type_name: String,
    #[serde(default)]
    pub meaning: String,
    pub dimension: String,
    pub unit: String,
    #[serde(default)]
    pub character: String,
    #[serde(default)]
    pub non_negative: bool,
    #[serde(default)]
    pub field_stems: Vec<String>,
    #[serde(default)]
    pub banned_raw_types: Vec<String>,
}

/// Parsed, deterministically normalized `kamacite.quantities-codegen.v1` receipt.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KamaciteQuantitiesInventory {
    #[serde(alias = "schema_version")]
    pub schema: String,
    #[serde(default)]
    pub spec_blake3: Option<String>,
    #[serde(default)]
    pub rust_blake3: Option<String>,
    #[serde(default)]
    pub lean_blake3: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nssa_blake3: Option<Blake3Hex>,
    pub quantities: Vec<KamaciteQuantityContract>,
}

impl KamaciteQuantitiesInventory {
    /// Parse and validate a `kamacite.quantities-codegen.v1` JSON receipt fail-closed.
    ///
    /// Accepts both the direct receipt form
    /// (`{ "schema": "kamacite.quantities-codegen.v1", "quantities": [...] }`)
    /// and a wrapped report object (`{ "passed": true, "receipt": { ... } }`).
    pub fn from_json_str(json: &str) -> Result<Self, String> {
        let value: serde_json::Value = serde_json::from_str(json)
            .map_err(|err| format!("quantity_receipt: invalid JSON: {err}"))?;
        let Some(object) = value.as_object() else {
            return Err("quantity_receipt: expected JSON object".to_string());
        };

        let receipt_value = if object.contains_key("passed") || object.contains_key("receipt") {
            match object.get("passed").and_then(serde_json::Value::as_bool) {
                Some(true) => {}
                Some(false) => {
                    return Err(
                        "quantity_receipt: codegen report failed (passed=false)".to_string()
                    );
                }
                None => {
                    return Err(
                        "quantity_receipt: wrapped report must contain boolean 'passed: true'"
                            .to_string(),
                    );
                }
            }
            match object.get("receipt") {
                Some(receipt) if receipt.is_object() => receipt.clone(),
                _ => {
                    return Err(
                        "quantity_receipt: wrapped report missing 'receipt' object".to_string()
                    );
                }
            }
        } else {
            value
        };

        let mut inventory: Self = serde_json::from_value(receipt_value)
            .map_err(|err| format!("quantity_receipt: invalid receipt payload: {err}"))?;
        if inventory.schema != KAMACITE_QUANTITIES_SCHEMA_V1 {
            return Err(format!(
                "quantity_receipt.schema: expected '{KAMACITE_QUANTITIES_SCHEMA_V1}', got '{}'",
                inventory.schema
            ));
        }

        validate_optional_blake3(
            "quantity_receipt.spec_blake3",
            inventory.spec_blake3.as_deref(),
        )?;
        validate_optional_blake3(
            "quantity_receipt.rust_blake3",
            inventory.rust_blake3.as_deref(),
        )?;
        validate_optional_blake3(
            "quantity_receipt.lean_blake3",
            inventory.lean_blake3.as_deref(),
        )?;

        for (index, quantity) in inventory.quantities.iter_mut().enumerate() {
            if quantity.type_name.trim().is_empty() {
                return Err(format!(
                    "quantity_receipt.quantities[{index}].type_name: must not be empty"
                ));
            }
            if quantity.dimension.trim().is_empty() {
                return Err(format!(
                    "quantity_receipt.quantities[{index}].dimension: must not be empty"
                ));
            }
            if quantity.unit.trim().is_empty() {
                return Err(format!(
                    "quantity_receipt.quantities[{index}].unit: must not be empty"
                ));
            }
            if !quantity.character.trim().is_empty() {
                let normalized = quantity.character.trim().to_ascii_lowercase();
                if !matches!(normalized.as_str(), "absolute" | "point" | "difference") {
                    return Err(format!(
                        "quantity_receipt.quantities[{index}].character: unsupported character '{}'",
                        quantity.character
                    ));
                }
                quantity.character = normalized;
            }
            normalize_string_vec(&mut quantity.field_stems);
            normalize_string_vec(&mut quantity.banned_raw_types);
        }

        inventory.quantities.sort_by(|left, right| {
            left.type_name
                .cmp(&right.type_name)
                .then(left.dimension.cmp(&right.dimension))
                .then(left.unit.cmp(&right.unit))
                .then(left.character.cmp(&right.character))
                .then(left.meaning.cmp(&right.meaning))
        });
        inventory.quantities.dedup();
        Ok(inventory)
    }
}

/// Detached Ed25519 attestation binding a cached Valence receipt entry.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValenceReceiptAttestation {
    pub algorithm: String,
    pub key_id: String,
    pub payload_blake3: String,
    pub signature_hex: String,
}

/// Trusted Ed25519 verification key used to verify [`ValenceReceiptAttestation`]s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedValencePubkey {
    pub key_id: String,
    pub public_key_bytes: [u8; 32],
}

/// One cached verification receipt entry inside a `valence.verification-cache.v1` store.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValenceCacheEntry {
    #[serde(default)]
    pub schema: Option<String>,
    #[serde(default)]
    pub key_hash: String,
    pub canonical_fn_blake3: String,
    #[serde(default)]
    pub contract_hash: String,
    #[serde(default)]
    pub policy_hash: String,
    #[serde(default)]
    pub verifier_kind: String,
    #[serde(default)]
    pub verifier_version: String,
    pub verdict: String,
    #[serde(default)]
    pub proof_artifact_hash: Option<String>,
    #[serde(default)]
    pub provenance_badge: String,
    #[serde(default)]
    pub observed_repos: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<ValenceReceiptAttestation>,
}

impl ValenceCacheEntry {
    /// Returns `true` when this receipt carries a `Verified` verdict.
    pub fn is_verified(&self) -> bool {
        self.verdict.eq_ignore_ascii_case("verified")
    }

    /// Returns `true` when this receipt carries a `Refuted` verdict.
    pub fn is_refuted(&self) -> bool {
        self.verdict.eq_ignore_ascii_case("refuted")
    }

    /// Returns `true` when this receipt attests Lean 4 proof verification.
    ///
    /// Requires the exact canonical verifier kind `"lean4_proof"` AND a canonical
    /// `proof_artifact_hash`. Free-form `provenance_badge` text is never trusted.
    pub fn is_lean4_proof(&self) -> bool {
        self.verifier_kind == "lean4_proof"
            && self
                .proof_artifact_hash
                .as_deref()
                .is_some_and(content_identity_core::is_blake3_hex)
    }

    /// Returns `true` when `map_key` is a canonical 64-hex BLAKE3 digest and
    /// agrees with `self.key_hash` whenever `self.key_hash` is populated.
    pub fn verify_key_hash(&self, map_key: &str) -> bool {
        if !content_identity_core::is_blake3_hex(map_key) {
            return false;
        }
        if self.key_hash.is_empty() {
            true
        } else {
            content_identity_core::is_blake3_hex(&self.key_hash) && self.key_hash == map_key
        }
    }

    /// Computes the canonical domain-separated BLAKE3 digest signed by
    /// [`ValenceReceiptAttestation`].
    #[must_use]
    pub fn attestation_payload_blake3(&self) -> String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(VALENCE_RECEIPT_ATTESTATION_DOMAIN_V1.as_bytes());
        update_len_prefixed_str(&mut hasher, self.schema.as_deref().unwrap_or(""));
        update_len_prefixed_str(&mut hasher, &self.key_hash);
        update_len_prefixed_str(&mut hasher, &self.canonical_fn_blake3);
        update_len_prefixed_str(&mut hasher, &self.contract_hash);
        update_len_prefixed_str(&mut hasher, &self.policy_hash);
        update_len_prefixed_str(&mut hasher, &self.verifier_kind);
        update_len_prefixed_str(&mut hasher, &self.verifier_version);
        update_len_prefixed_str(&mut hasher, &self.verdict);
        update_len_prefixed_str(
            &mut hasher,
            self.proof_artifact_hash.as_deref().unwrap_or(""),
        );
        update_len_prefixed_str(&mut hasher, &self.provenance_badge);
        let mut sorted_repos = self.observed_repos.clone();
        normalize_string_vec(&mut sorted_repos);
        update_len_u64(&mut hasher, sorted_repos.len());
        for repo in &sorted_repos {
            update_len_prefixed_str(&mut hasher, repo);
        }
        hasher.finalize().to_hex().to_string()
    }

    /// Strictly verifies this entry's Ed25519 [`ValenceReceiptAttestation`] against
    /// `trusted_pubkeys`, rejecting missing attestations, weak/small-order keys,
    /// payload digest mismatches, and malleable signatures.
    pub fn verify_attestation(&self, trusted_pubkeys: &[TrustedValencePubkey]) -> bool {
        let Some(attestation) = &self.attestation else {
            return false;
        };
        if attestation.algorithm != "ed25519" {
            return false;
        }
        if !content_identity_core::is_blake3_hex(&attestation.payload_blake3) {
            return false;
        }
        let expected_payload = self.attestation_payload_blake3();
        if attestation.payload_blake3 != expected_payload {
            return false;
        }
        let Some(signature_bytes) = decode_lowercase_hex::<64>(&attestation.signature_hex) else {
            return false;
        };
        let signature = Signature::from_bytes(&signature_bytes);
        trusted_pubkeys.iter().any(|trusted| {
            if trusted.key_id != attestation.key_id {
                return false;
            }
            let Ok(verifying_key) = VerifyingKey::from_bytes(&trusted.public_key_bytes) else {
                return false;
            };
            if verifying_key.is_weak() {
                return false;
            }
            verifying_key
                .verify_strict(expected_payload.as_bytes(), &signature)
                .is_ok()
        })
    }

    /// Returns the human-readable badge string for this receipt, falling back
    /// to `verifier_kind` when `provenance_badge` is empty.
    pub fn display_badge(&self) -> Option<&str> {
        let badge = self.provenance_badge.trim();
        if !badge.is_empty() {
            return Some(badge);
        }
        let kind = self.verifier_kind.trim();
        if !kind.is_empty() {
            return Some(kind);
        }
        None
    }
}

/// Aggregated deterministic Valence provenance summary for one canonical BLAKE3 hash.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValenceProvenanceSummary {
    pub canonical_fn_blake3: String,
    pub badges: Vec<String>,
    pub observed_repos: Vec<String>,
    pub verified_count: usize,
}

/// Result of matching a change's executable contract digests against a
/// `valence.verification-cache.v1` store.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValenceContractCacheMatch {
    pub cache_hit: bool,
    #[serde(default)]
    pub refuted: bool,
    pub matched_contracts: usize,
    pub total_contracts: usize,
    pub provenance_badges: Vec<String>,
    pub lean_verified: bool,
}

/// Computes the domain-separated, sorted, deduplicated BLAKE3 digest for a
/// multi-contract bundle using injective length-prefixed framing.
#[must_use]
pub fn compute_valence_contract_bundle_hash(contract_hashes: &[String]) -> String {
    let unique: BTreeSet<&str> = contract_hashes.iter().map(String::as_str).collect();
    let mut hasher = blake3::Hasher::new();
    hasher.update(VALENCE_CONTRACT_BUNDLE_DOMAIN_V1.as_bytes());
    update_len_u64(&mut hasher, unique.len());
    for digest in &unique {
        update_len_prefixed_str(&mut hasher, digest);
    }
    hasher.finalize().to_hex().to_string()
}

/// Parsed, deterministically validated `valence.verification-cache.v1` store.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValenceVerificationCache {
    #[serde(alias = "schema_version")]
    pub schema: String,
    pub entries: BTreeMap<String, ValenceCacheEntry>,
}

impl ValenceVerificationCache {
    /// Parse and validate a `valence.verification-cache.v1` JSON document fail-closed.
    pub fn from_json_str(json: &str) -> Result<Self, String> {
        let mut store: Self = serde_json::from_str(json)
            .map_err(|err| format!("valence_cache: invalid JSON: {err}"))?;
        if store.schema != VALENCE_VERIFICATION_CACHE_SCHEMA_V1 {
            return Err(format!(
                "valence_cache.schema: expected '{VALENCE_VERIFICATION_CACHE_SCHEMA_V1}', got '{}'",
                store.schema
            ));
        }

        for (key, entry) in &mut store.entries {
            if key.trim().is_empty() {
                return Err("valence_cache.entries: key must not be empty".to_string());
            }
            if !content_identity_core::is_blake3_hex(&entry.canonical_fn_blake3) {
                return Err(format!(
                    "valence_cache.entries['{key}'].canonical_fn_blake3: expected canonical lowercase 64-hex BLAKE3 digest"
                ));
            }
            if !entry.contract_hash.is_empty()
                && !content_identity_core::is_blake3_hex(&entry.contract_hash)
            {
                return Err(format!(
                    "valence_cache.entries['{key}'].contract_hash: expected canonical lowercase 64-hex BLAKE3 digest"
                ));
            }
            if !entry.policy_hash.is_empty()
                && !content_identity_core::is_blake3_hex(&entry.policy_hash)
            {
                return Err(format!(
                    "valence_cache.entries['{key}'].policy_hash: expected canonical lowercase 64-hex BLAKE3 digest"
                ));
            }
            validate_optional_blake3(
                &format!("valence_cache.entries['{key}'].proof_artifact_hash"),
                entry.proof_artifact_hash.as_deref(),
            )?;

            let normalized_verdict = match entry.verdict.trim().to_ascii_lowercase().as_str() {
                "verified" => "Verified",
                "refuted" => "Refuted",
                "unknown" => "Unknown",
                other => {
                    return Err(format!(
                        "valence_cache.entries['{key}'].verdict: unsupported verdict '{other}'"
                    ));
                }
            };
            entry.verdict = normalized_verdict.to_string();

            if !entry.verify_key_hash(key) {
                return Err(format!(
                    "valence_cache.entries['{key}'].key_hash: expected canonical lowercase 64-hex BLAKE3 key matching entry map key"
                ));
            }

            if let Some(attestation) = &entry.attestation {
                if attestation.algorithm != "ed25519" {
                    return Err(format!(
                        "valence_cache.entries['{key}'].attestation.algorithm: unsupported algorithm '{}'",
                        attestation.algorithm
                    ));
                }
                if attestation.key_id.trim().is_empty() {
                    return Err(format!(
                        "valence_cache.entries['{key}'].attestation.key_id: must not be empty"
                    ));
                }
                if !content_identity_core::is_blake3_hex(&attestation.payload_blake3) {
                    return Err(format!(
                        "valence_cache.entries['{key}'].attestation.payload_blake3: expected canonical lowercase 64-hex BLAKE3 digest"
                    ));
                }
                if decode_lowercase_hex::<64>(&attestation.signature_hex).is_none() {
                    return Err(format!(
                        "valence_cache.entries['{key}'].attestation.signature_hex: expected canonical lowercase 128-hex Ed25519 signature"
                    ));
                }
            }

            normalize_string_vec(&mut entry.observed_repos);
        }

        Ok(store)
    }

    /// Return all `Verified` cache entries whose `canonical_fn_blake3` matches
    /// `fn_digest`, failing closed to empty if any matching entry is `Refuted`.
    pub fn lookup_verified_for_fn_hash(&self, fn_digest: &str) -> Vec<&ValenceCacheEntry> {
        if self
            .entries
            .values()
            .any(|entry| entry.canonical_fn_blake3 == fn_digest && entry.is_refuted())
        {
            return Vec::new();
        }
        let mut matched = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                entry.is_verified()
                    && entry.verify_key_hash(key)
                    && entry.canonical_fn_blake3 == fn_digest
            })
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>();
        sort_valence_entries(&mut matched);
        matched
    }

    /// Return all `Verified` cache entries whose `contract_hash` matches
    /// `contract_digest`, failing closed to empty if any matching entry is `Refuted`.
    pub fn lookup_verified_for_contract_hash(
        &self,
        contract_digest: &str,
    ) -> Vec<&ValenceCacheEntry> {
        if self.has_refutation_for_hash(contract_digest) {
            return Vec::new();
        }
        let mut matched = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                entry.is_verified()
                    && entry.verify_key_hash(key)
                    && !entry.contract_hash.is_empty()
                    && entry.contract_hash == contract_digest
            })
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>();
        sort_valence_entries(&mut matched);
        matched
    }

    /// Return `true` when any entry matching `digest` (by `contract_hash` or
    /// `canonical_fn_blake3`) has verdict `Refuted`.
    pub fn has_refutation_for_hash(&self, digest: &str) -> bool {
        self.entries.values().any(|entry| {
            entry.is_refuted()
                && (entry.canonical_fn_blake3 == digest
                    || (!entry.contract_hash.is_empty() && entry.contract_hash == digest))
        })
    }

    /// Return all `Verified` cache entries whose `canonical_fn_blake3` or
    /// `contract_hash` matches `digest`, sorted deterministically.
    ///
    /// Fails closed (returns empty) if any entry matching `digest` is `Refuted`.
    /// Prefer [`Self::lookup_verified_for_contract_hash`] or
    /// [`Self::lookup_verified_for_fn_hash`] to keep contract and function domains separate.
    pub fn lookup_verified_for_hash(&self, digest: &str) -> Vec<&ValenceCacheEntry> {
        if self.has_refutation_for_hash(digest) {
            return Vec::new();
        }
        let mut matched = self
            .entries
            .iter()
            .filter(|(key, entry)| {
                entry.is_verified()
                    && entry.verify_key_hash(key)
                    && (entry.canonical_fn_blake3 == digest
                        || (!entry.contract_hash.is_empty() && entry.contract_hash == digest))
            })
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>();
        sort_valence_entries(&mut matched);
        matched
    }

    /// Aggregate all `Verified` entries grouped by `canonical_fn_blake3` in
    /// deterministic lexicographical order, excluding any function hash with a
    /// `Refuted` entry.
    pub fn verified_summaries(&self) -> Vec<ValenceProvenanceSummary> {
        struct Accumulator {
            badges: BTreeSet<String>,
            repos: BTreeSet<String>,
            verified_count: usize,
        }

        let refuted_fns: BTreeSet<&str> = self
            .entries
            .values()
            .filter(|entry| entry.is_refuted())
            .map(|entry| entry.canonical_fn_blake3.as_str())
            .collect();

        let mut grouped: BTreeMap<String, Accumulator> = BTreeMap::new();
        for (key, entry) in &self.entries {
            if !entry.is_verified()
                || !entry.verify_key_hash(key)
                || refuted_fns.contains(entry.canonical_fn_blake3.as_str())
            {
                continue;
            }
            let acc = grouped
                .entry(entry.canonical_fn_blake3.clone())
                .or_insert_with(|| Accumulator {
                    badges: BTreeSet::new(),
                    repos: BTreeSet::new(),
                    verified_count: 0,
                });
            acc.verified_count = acc.verified_count.saturating_add(1);
            if let Some(badge) = entry.display_badge() {
                acc.badges.insert(badge.to_string());
            }
            for repo in &entry.observed_repos {
                acc.repos.insert(repo.clone());
            }
        }

        grouped
            .into_iter()
            .map(|(canonical_fn_blake3, acc)| ValenceProvenanceSummary {
                canonical_fn_blake3,
                badges: acc.badges.into_iter().collect(),
                observed_repos: acc.repos.into_iter().collect(),
                verified_count: acc.verified_count,
            })
            .collect()
    }

    /// Match executable contract BLAKE3 digests against `Verified` cache entries.
    ///
    /// Delegates to [`Self::match_contracts_with_policy`] with no policy-hash
    /// restriction and no attestation key requirement, while still enforcing
    /// refutation fail-closed, contract-domain separation, key-hash validation,
    /// and strict Lean 4 proof checks.
    pub fn match_contracts(&self, contract_hashes: &[String]) -> ValenceContractCacheMatch {
        self.match_contracts_with_policy(contract_hashes, None, &[])
    }

    /// Match executable contract BLAKE3 digests against `Verified` cache entries
    /// with optional policy-hash binding and Ed25519 attestation enforcement.
    ///
    /// Fails closed whenever:
    /// - `contract_hashes` is empty or contains a non-canonical digest,
    /// - `expected_policy_hash` is `Some(...)` and empty or non-canonical,
    /// - ANY cache entry matching a target contract hash (or bundle hash) is `Refuted`,
    /// - an entry lacks a matching `contract_hash` (preventing fn-hash confusion),
    /// - `expected_policy_hash` is `Some(expected)` and an entry's `policy_hash`
    ///   is empty or differs from `expected`,
    /// - `trusted_pubkeys` is non-empty and an entry lacks a valid strict Ed25519 attestation.
    pub fn match_contracts_with_policy(
        &self,
        contract_hashes: &[String],
        expected_policy_hash: Option<&str>,
        trusted_pubkeys: &[TrustedValencePubkey],
    ) -> ValenceContractCacheMatch {
        let unique_hashes: Vec<String> = contract_hashes
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let total_contracts = unique_hashes.len();
        if total_contracts == 0 {
            return ValenceContractCacheMatch {
                cache_hit: false,
                refuted: false,
                matched_contracts: 0,
                total_contracts: 0,
                provenance_badges: Vec::new(),
                lean_verified: false,
            };
        }

        if let Some(expected_policy) = expected_policy_hash {
            if expected_policy.is_empty() || !content_identity_core::is_blake3_hex(expected_policy)
            {
                return ValenceContractCacheMatch {
                    cache_hit: false,
                    refuted: false,
                    matched_contracts: 0,
                    total_contracts,
                    provenance_badges: Vec::new(),
                    lean_verified: false,
                };
            }
        }

        if unique_hashes
            .iter()
            .any(|digest| !content_identity_core::is_blake3_hex(digest))
        {
            return ValenceContractCacheMatch {
                cache_hit: false,
                refuted: false,
                matched_contracts: 0,
                total_contracts,
                provenance_badges: Vec::new(),
                lean_verified: false,
            };
        }

        // Fail closed unconditionally if ANY target hash has a Refuted entry.
        if unique_hashes
            .iter()
            .any(|digest| self.has_refutation_for_hash(digest))
        {
            return ValenceContractCacheMatch {
                cache_hit: false,
                refuted: true,
                matched_contracts: 0,
                total_contracts,
                provenance_badges: Vec::new(),
                lean_verified: false,
            };
        }

        let bundle_hash = if total_contracts > 1 {
            let computed = compute_valence_contract_bundle_hash(&unique_hashes);
            if self.has_refutation_for_hash(&computed) {
                return ValenceContractCacheMatch {
                    cache_hit: false,
                    refuted: true,
                    matched_contracts: 0,
                    total_contracts,
                    provenance_badges: Vec::new(),
                    lean_verified: false,
                };
            }
            Some(computed)
        } else {
            None
        };

        let entry_is_eligible = |map_key: &str, entry: &ValenceCacheEntry, target_hash: &str| {
            if !entry.is_verified()
                || !entry.verify_key_hash(map_key)
                || entry.contract_hash.is_empty()
                || entry.contract_hash != target_hash
            {
                return false;
            }
            if let Some(expected_policy) = expected_policy_hash {
                if entry.policy_hash.is_empty() || entry.policy_hash != expected_policy {
                    return false;
                }
            }
            if !trusted_pubkeys.is_empty() && !entry.verify_attestation(trusted_pubkeys) {
                return false;
            }
            true
        };

        let mut matched_contracts = 0usize;
        let mut badges = BTreeSet::new();
        let mut all_lean_verified = true;

        for hash in &unique_hashes {
            let mut hits: Vec<&ValenceCacheEntry> = self
                .entries
                .iter()
                .filter(|(key, entry)| entry_is_eligible(key, entry, hash))
                .map(|(_, entry)| entry)
                .collect();
            sort_valence_entries(&mut hits);
            if hits.is_empty() {
                all_lean_verified = false;
                continue;
            }
            matched_contracts = matched_contracts.saturating_add(1);
            let mut contract_lean = false;
            for entry in hits {
                if let Some(badge) = entry.display_badge() {
                    badges.insert(badge.to_string());
                }
                if entry.is_lean4_proof() {
                    contract_lean = true;
                }
            }
            if !contract_lean {
                all_lean_verified = false;
            }
        }

        if matched_contracts == total_contracts {
            return ValenceContractCacheMatch {
                cache_hit: true,
                refuted: false,
                matched_contracts,
                total_contracts,
                provenance_badges: badges.into_iter().collect(),
                lean_verified: all_lean_verified,
            };
        }

        if let Some(bundle_digest) = bundle_hash {
            let mut bundle_hits: Vec<&ValenceCacheEntry> = self
                .entries
                .iter()
                .filter(|(key, entry)| entry_is_eligible(key, entry, &bundle_digest))
                .map(|(_, entry)| entry)
                .collect();
            sort_valence_entries(&mut bundle_hits);
            if !bundle_hits.is_empty() {
                let mut bundle_badges = BTreeSet::new();
                let mut bundle_lean = false;
                for entry in bundle_hits {
                    if let Some(badge) = entry.display_badge() {
                        bundle_badges.insert(badge.to_string());
                    }
                    if entry.is_lean4_proof() {
                        bundle_lean = true;
                    }
                }
                return ValenceContractCacheMatch {
                    cache_hit: true,
                    refuted: false,
                    matched_contracts: total_contracts,
                    total_contracts,
                    provenance_badges: bundle_badges.into_iter().collect(),
                    lean_verified: bundle_lean,
                };
            }
        }

        ValenceContractCacheMatch {
            cache_hit: false,
            refuted: false,
            matched_contracts,
            total_contracts,
            provenance_badges: badges.into_iter().collect(),
            lean_verified: false,
        }
    }
}

fn sort_valence_entries(matched: &mut [&ValenceCacheEntry]) {
    matched.sort_by(|left, right| {
        left.provenance_badge
            .cmp(&right.provenance_badge)
            .then(left.verifier_kind.cmp(&right.verifier_kind))
            .then(left.key_hash.cmp(&right.key_hash))
            .then(left.canonical_fn_blake3.cmp(&right.canonical_fn_blake3))
            .then(left.contract_hash.cmp(&right.contract_hash))
    });
}

fn update_len_u64(hasher: &mut blake3::Hasher, value: usize) {
    let len = u64::try_from(value).unwrap_or(0);
    hasher.update(&len.to_le_bytes());
}

fn update_len_prefixed_str(hasher: &mut blake3::Hasher, value: &str) {
    update_len_u64(hasher, value.len());
    hasher.update(value.as_bytes());
}

fn decode_lowercase_hex<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.len() != N * 2
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return None;
    }
    let mut output = [0u8; N];
    for (index, slot) in output.iter_mut().enumerate() {
        let pair = value.get(index * 2..index * 2 + 2)?;
        *slot = u8::from_str_radix(pair, 16).ok()?;
    }
    Some(output)
}

/// Sanitize untrusted strings before rendering inline into `design.md`.
///
/// Strips/replaces newlines, control characters, and backticks, and escapes
/// `r[` marker sequences so external receipts cannot inject markdown headings
/// or traceability requirement annotations into `design.md`.
pub(crate) fn sanitize_markdown_inline(value: &str) -> String {
    let mut cleaned = String::with_capacity(value.len());
    let mut prev_space = false;
    for ch in value.chars() {
        if ch.is_control() || ch == '\r' || ch == '\n' || ch == '\t' {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
            }
        } else if ch == '`' {
            cleaned.push('\'');
            prev_space = false;
        } else {
            cleaned.push(ch);
            prev_space = ch == ' ';
        }
    }
    cleaned.trim().replace("r[", "r\\[")
}

/// Render the `## T-Minus-1 Verified Quantities & Valence Provenance` markdown section.
pub fn render_tminus1_quantities_and_valence_design_section(
    quantities: Option<&[KamaciteQuantityContract]>,
    valence_cache: Option<&ValenceVerificationCache>,
    fleet_matches: Option<&[FleetReuseMatch]>,
) -> String {
    let mut out = String::new();
    out.push_str(TMINUS1_QUANTITIES_VALENCE_DESIGN_HEADING);
    out.push_str("\n\n");

    if let Some(quantity_list) = quantities {
        out.push_str("### Registered Quantity Newtypes\n\n");
        if quantity_list.is_empty() {
            out.push_str(
                "No Kamacite quantity newtypes were found in the supplied quantity receipt.\n",
            );
        } else {
            out.push_str(
                "Import these generated quantity newtypes BEFORE writing raw `u64`/`f64`/`Duration` primitives:\n\n",
            );
            for quantity in quantity_list {
                let type_name = sanitize_markdown_inline(&quantity.type_name);
                let meaning = sanitize_markdown_inline(&quantity.meaning);
                if meaning.is_empty() {
                    out.push_str(&format!("- **`{type_name}`**\n"));
                } else {
                    out.push_str(&format!("- **`{type_name}`** (`{meaning}`)\n"));
                }
                let mut traits = vec![format!(
                    "dimension: `{}`, unit: `{}`",
                    sanitize_markdown_inline(&quantity.dimension),
                    sanitize_markdown_inline(&quantity.unit)
                )];
                let character = sanitize_markdown_inline(&quantity.character);
                if !character.is_empty() {
                    traits.push(format!("character: `{character}`"));
                }
                traits.push(format!("non_negative: `{}`", quantity.non_negative));
                out.push_str(&format!("  - Specification: {}\n", traits.join(", ")));
                if !quantity.banned_raw_types.is_empty() {
                    let banned = quantity
                        .banned_raw_types
                        .iter()
                        .map(|raw| format!("`{}`", sanitize_markdown_inline(raw)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("  - Banned raw types: {banned}\n"));
                }
                if !quantity.field_stems.is_empty() {
                    let stems = quantity
                        .field_stems
                        .iter()
                        .map(|stem| format!("`{}`", sanitize_markdown_inline(stem)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push_str(&format!("  - Governed field stems: {stems}\n"));
                }
            }
        }
        if valence_cache.is_some() {
            out.push('\n');
        }
    }

    if let Some(cache) = valence_cache {
        out.push_str("### Verified Fleet Primitives (Valence Provenance)\n\n");
        let summaries = cache.verified_summaries();
        if summaries.is_empty() {
            out.push_str(
                "No verified Valence proof entries were found in the supplied verification cache.\n",
            );
        } else {
            out.push_str(
                "Prefer these fleet primitives that already carry verified Valence proof badges:\n\n",
            );
            let fleet_by_hash: BTreeMap<&str, &FleetReuseMatch> = fleet_matches
                .unwrap_or(&[])
                .iter()
                .map(|item| (item.entry.ast_hash.as_str(), item))
                .collect();
            for summary in &summaries {
                if let Some(matched) = fleet_by_hash.get(summary.canonical_fn_blake3.as_str()) {
                    out.push_str(&format!(
                        "- **`{}::{}`** (`{}`)\n",
                        sanitize_markdown_inline(&matched.entry.crate_name),
                        sanitize_markdown_inline(&matched.entry.fn_name),
                        summary.canonical_fn_blake3
                    ));
                    let sig = sanitize_markdown_inline(&matched.entry.signature);
                    if !sig.is_empty() {
                        out.push_str(&format!("  - Signature: `{sig}`\n"));
                    }
                } else {
                    out.push_str(&format!("- **`{}`**\n", summary.canonical_fn_blake3));
                }
                if !summary.badges.is_empty() {
                    let badges = summary
                        .badges
                        .iter()
                        .map(|badge| sanitize_markdown_inline(badge))
                        .collect::<Vec<_>>()
                        .join(" · ");
                    out.push_str(&format!("  - Proof badges: {badges}\n"));
                }
                let repo_count = summary.observed_repos.len();
                if repo_count == 0 {
                    out.push_str(&format!(
                        "  - Cross-repo reuse: 0 repos ({} verified receipt(s))\n",
                        summary.verified_count
                    ));
                } else {
                    let repos = summary
                        .observed_repos
                        .iter()
                        .map(|repo| format!("`{}`", sanitize_markdown_inline(repo)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let noun = if repo_count == 1 { "repo" } else { "repos" };
                    out.push_str(&format!(
                        "  - Cross-repo reuse: {repo_count} {noun} ({repos})\n"
                    ));
                }
            }
        }
    }

    out
}

/// Append the T-Minus-1 quantities & Valence provenance section cleanly to `design.md`.
pub fn inject_tminus1_quantities_and_valence_into_design(
    design_markdown: &str,
    quantities: Option<&[KamaciteQuantityContract]>,
    valence_cache: Option<&ValenceVerificationCache>,
    fleet_matches: Option<&[FleetReuseMatch]>,
) -> String {
    if quantities.is_none() && valence_cache.is_none() {
        return design_markdown.to_string();
    }
    let section = render_tminus1_quantities_and_valence_design_section(
        quantities,
        valence_cache,
        fleet_matches,
    );
    let trimmed = design_markdown.trim_end_matches('\n');
    format!("{trimmed}\n\n{section}")
}

fn validate_optional_blake3(field_name: &str, value: Option<&str>) -> Result<(), String> {
    if let Some(digest) = value {
        if !content_identity_core::is_blake3_hex(digest) {
            return Err(format!(
                "{field_name}: expected canonical lowercase 64-hex BLAKE3 digest"
            ));
        }
    }
    Ok(())
}

fn normalize_string_vec(values: &mut Vec<String>) {
    values.retain(|value| !value.trim().is_empty());
    values.sort();
    values.dedup();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verified::fleet_reuse::{FleetReuseInventory, DEFAULT_FLEET_REUSE_LIMIT};

    fn sample_quantity_receipt_json() -> &'static str {
        r#"{
            "schema": "kamacite.quantities-codegen.v1",
            "spec_blake3": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "rust_blake3": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "lean_blake3": "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "quantities": [
                {
                    "type_name": "TimeoutMs",
                    "meaning": "rpc_timeout",
                    "dimension": "time",
                    "unit": "ms",
                    "character": "absolute",
                    "non_negative": true,
                    "field_stems": ["rpc_timeout_ms", "timeout_ms"],
                    "banned_raw_types": ["u64", "f64", "Duration"]
                },
                {
                    "type_name": "ByteBudget",
                    "meaning": "payload_limit",
                    "dimension": "information",
                    "unit": "bytes",
                    "character": "absolute",
                    "non_negative": true,
                    "field_stems": ["byte_budget", "max_bytes"],
                    "banned_raw_types": ["usize", "u64"]
                }
            ]
        }"#
    }

    fn sample_valence_cache_json() -> &'static str {
        r#"{
            "schema": "valence.verification-cache.v1",
            "entries": {
                "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee": {
                    "canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111",
                    "contract_hash": "2222222222222222222222222222222222222222222222222222222222222222",
                    "verifier_kind": "lean4_proof",
                    "verdict": "Verified",
                    "proof_artifact_hash": "4444444444444444444444444444444444444444444444444444444444444444",
                    "provenance_badge": "✓ Lean 4 proved",
                    "observed_repos": ["vein", "cairn", "kiln"]
                },
                "ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff": {
                    "canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111",
                    "verifier_kind": "octet_fcis_pure",
                    "verdict": "Verified",
                    "provenance_badge": "✓ FCIS pure",
                    "observed_repos": ["cairn"]
                },
                "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd": {
                    "canonical_fn_blake3": "3333333333333333333333333333333333333333333333333333333333333333",
                    "verifier_kind": "lean4_proof",
                    "verdict": "Refuted",
                    "provenance_badge": "✓ Lean 4 proved",
                    "observed_repos": ["broken-repo"]
                }
            }
        }"#
    }

    #[test]
    fn parses_kamacite_quantities_direct_and_wrapped_deterministically() {
        let direct =
            KamaciteQuantitiesInventory::from_json_str(sample_quantity_receipt_json()).expect("ok");
        assert_eq!(direct.schema, KAMACITE_QUANTITIES_SCHEMA_V1);
        assert_eq!(direct.quantities.len(), 2);
        // Sorted deterministically by type_name: ByteBudget before TimeoutMs.
        assert_eq!(direct.quantities[0].type_name, "ByteBudget");
        assert_eq!(direct.quantities[1].type_name, "TimeoutMs");
        assert_eq!(
            direct.quantities[1].banned_raw_types,
            vec!["Duration", "f64", "u64"]
        );

        let wrapped_json = format!(
            r#"{{"passed": true, "receipt": {}}}"#,
            sample_quantity_receipt_json()
        );
        let wrapped = KamaciteQuantitiesInventory::from_json_str(&wrapped_json).expect("wrapped");
        assert_eq!(direct, wrapped);
    }

    #[test]
    fn quantity_receipt_fails_closed_on_invalid_inputs() {
        assert!(KamaciteQuantitiesInventory::from_json_str("{bad").is_err());
        assert!(KamaciteQuantitiesInventory::from_json_str("[]").is_err());
        assert!(KamaciteQuantitiesInventory::from_json_str(
            r#"{"passed": false, "receipt": null}"#
        )
        .expect_err("passed=false")
        .contains("passed=false"));
        assert!(KamaciteQuantitiesInventory::from_json_str(
            r#"{"schema": "kamacite.wrong.v1", "quantities": []}"#
        )
        .expect_err("wrong schema")
        .contains("quantity_receipt.schema"));
        assert!(KamaciteQuantitiesInventory::from_json_str(
            r#"{"schema": "kamacite.quantities-codegen.v1", "quantities": [{"type_name": "X", "dimension": "time", "unit": "ms", "character": "bogus"}]}"#
        )
        .expect_err("bad character")
        .contains("character"));
    }

    #[test]
    fn parses_valence_cache_and_matches_contracts_deterministically() {
        let cache =
            ValenceVerificationCache::from_json_str(sample_valence_cache_json()).expect("cache");
        assert_eq!(cache.schema, VALENCE_VERIFICATION_CACHE_SCHEMA_V1);

        let summaries = cache.verified_summaries();
        // Refuted entry is excluded from verified summaries.
        assert_eq!(summaries.len(), 1);
        assert_eq!(
            summaries[0].canonical_fn_blake3,
            "1111111111111111111111111111111111111111111111111111111111111111"
        );
        assert_eq!(summaries[0].badges, vec!["✓ FCIS pure", "✓ Lean 4 proved"]);
        assert_eq!(summaries[0].observed_repos, vec!["cairn", "kiln", "vein"]);
        assert_eq!(summaries[0].verified_count, 2);

        // Matches by contract_hash
        let hit = cache.match_contracts(&[
            "2222222222222222222222222222222222222222222222222222222222222222".to_string(),
        ]);
        assert!(hit.cache_hit);
        assert!(hit.lean_verified);
        assert_eq!(hit.matched_contracts, 1);
        assert_eq!(hit.provenance_badges, vec!["✓ Lean 4 proved"]);

        // Refuted hash does NOT hit
        let refuted_miss = cache.match_contracts(&[
            "3333333333333333333333333333333333333333333333333333333333333333".to_string(),
        ]);
        assert!(!refuted_miss.cache_hit);
        assert_eq!(refuted_miss.matched_contracts, 0);

        // Unknown hash does NOT hit
        let unknown_miss = cache.match_contracts(&[
            "9999999999999999999999999999999999999999999999999999999999999999".to_string(),
        ]);
        assert!(!unknown_miss.cache_hit);
    }

    #[test]
    fn valence_cache_fails_closed_on_malformed_hashes_or_schema() {
        assert!(ValenceVerificationCache::from_json_str("not json").is_err());
        assert!(ValenceVerificationCache::from_json_str(
            r#"{"schema": "valence.other.v1", "entries": {}}"#
        )
        .expect_err("wrong schema")
        .contains("valence_cache.schema"));
        // Uppercase non-canonical BLAKE3 hex must fail closed.
        assert!(ValenceVerificationCache::from_json_str(
            r#"{"schema": "valence.verification-cache.v1", "entries": {"k": {"canonical_fn_blake3": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "verdict": "Verified"}}}"#
        )
        .expect_err("uppercase hash")
        .contains("canonical_fn_blake3"));
        assert!(ValenceVerificationCache::from_json_str(
            r#"{"schema": "valence.verification-cache.v1", "entries": {"k": {"canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111", "verdict": "Bogus"}}}"#
        )
        .expect_err("bad verdict")
        .contains("verdict"));
    }

    #[test]
    fn renders_and_injects_tminus1_section_with_fleet_correlation() {
        let quantities = KamaciteQuantitiesInventory::from_json_str(sample_quantity_receipt_json())
            .expect("quantities");
        let cache =
            ValenceVerificationCache::from_json_str(sample_valence_cache_json()).expect("cache");
        let fleet = FleetReuseInventory::from_json_str(
            r#"{
                "schema_version": 1,
                "entries": [{
                    "crate_name": "content_identity_core",
                    "qualified_path": "content_identity_core::hex::is_blake3_hex",
                    "fn_name": "is_blake3_hex",
                    "signature": "pub fn is_blake3_hex(value: &str) -> bool",
                    "ast_hash": "1111111111111111111111111111111111111111111111111111111111111111"
                }]
            }"#,
        )
        .expect("fleet");
        let matches = fleet.rank_matches("blake3-hex", None, DEFAULT_FLEET_REUSE_LIMIT);

        let design = inject_tminus1_quantities_and_valence_into_design(
            "# Design\n\n## Context\n\nDemo.\n",
            Some(&quantities.quantities),
            Some(&cache),
            Some(&matches),
        );
        assert!(design.contains(TMINUS1_QUANTITIES_VALENCE_DESIGN_HEADING));
        assert!(design.contains("- **`TimeoutMs`** (`rpc_timeout`)"));
        assert!(design.contains(
            "dimension: `time`, unit: `ms`, character: `absolute`, non_negative: `true`"
        ));
        assert!(design.contains("Banned raw types: `Duration`, `f64`, `u64`"));
        assert!(design.contains("Governed field stems: `rpc_timeout_ms`, `timeout_ms`"));
        assert!(design.contains("- **`content_identity_core::is_blake3_hex`**"));
        assert!(design.contains("Proof badges: ✓ FCIS pure · ✓ Lean 4 proved"));
        assert!(design.contains("Cross-repo reuse: 3 repos (`cairn`, `kiln`, `vein`)"));
    }

    #[test]
    fn rejects_lean4_badge_spoofing_and_missing_proof_artifact_hash() {
        let json = r#"{
            "schema": "valence.verification-cache.v1",
            "entries": {
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa": {
                    "canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111",
                    "contract_hash": "2222222222222222222222222222222222222222222222222222222222222222",
                    "verifier_kind": "octet_fcis_pure",
                    "verdict": "Verified",
                    "provenance_badge": "Not checked by Lean 4"
                },
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb": {
                    "canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111",
                    "contract_hash": "3333333333333333333333333333333333333333333333333333333333333333",
                    "verifier_kind": "lean4_proof",
                    "verdict": "Verified",
                    "provenance_badge": "✓ Lean 4 proved"
                }
            }
        }"#;
        let cache = ValenceVerificationCache::from_json_str(json).expect("cache parses");

        let spoofed = cache.match_contracts(&[
            "2222222222222222222222222222222222222222222222222222222222222222".to_string(),
        ]);
        assert!(spoofed.cache_hit);
        assert!(!spoofed.lean_verified);

        let missing_artifact = cache.match_contracts(&[
            "3333333333333333333333333333333333333333333333333333333333333333".to_string(),
        ]);
        assert!(missing_artifact.cache_hit);
        assert!(!missing_artifact.lean_verified);
    }

    #[test]
    fn refuted_entry_fails_closed_even_when_stale_verified_entry_exists() {
        let json = r#"{
            "schema": "valence.verification-cache.v1",
            "entries": {
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa": {
                    "canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111",
                    "contract_hash": "2222222222222222222222222222222222222222222222222222222222222222",
                    "verifier_kind": "lean4_proof",
                    "verdict": "Verified",
                    "proof_artifact_hash": "4444444444444444444444444444444444444444444444444444444444444444",
                    "provenance_badge": "✓ Lean 4 proved"
                },
                "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb": {
                    "canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111",
                    "contract_hash": "2222222222222222222222222222222222222222222222222222222222222222",
                    "verifier_kind": "lean4_proof",
                    "verdict": "Refuted",
                    "provenance_badge": "✗ Refuted"
                }
            }
        }"#;
        let cache = ValenceVerificationCache::from_json_str(json).expect("cache parses");
        let matched = cache.match_contracts(&[
            "2222222222222222222222222222222222222222222222222222222222222222".to_string(),
        ]);
        assert!(!matched.cache_hit);
        assert!(matched.refuted);
        assert!(!matched.lean_verified);
        assert_eq!(matched.matched_contracts, 0);
        assert!(cache.verified_summaries().is_empty());
    }

    #[test]
    fn enforces_policy_hash_domain_separation_and_ed25519_attestation() {
        use ed25519_dalek::{Signer, SigningKey};

        let contract_a = "2222222222222222222222222222222222222222222222222222222222222222";
        let contract_b = "3333333333333333333333333333333333333333333333333333333333333333";
        let policy_ok = "5555555555555555555555555555555555555555555555555555555555555555";
        let policy_wrong = "6666666666666666666666666666666666666666666666666666666666666666";
        let map_key = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

        let signing_key = SigningKey::from_bytes(&[42u8; 32]);
        let trusted_key = TrustedValencePubkey {
            key_id: "valence-ci-1".to_string(),
            public_key_bytes: signing_key.verifying_key().to_bytes(),
        };

        let mut entry = ValenceCacheEntry {
            schema: None,
            key_hash: map_key.to_string(),
            canonical_fn_blake3: "1111111111111111111111111111111111111111111111111111111111111111"
                .to_string(),
            contract_hash: contract_a.to_string(),
            policy_hash: policy_ok.to_string(),
            verifier_kind: "lean4_proof".to_string(),
            verifier_version: "1.0.0".to_string(),
            verdict: "Verified".to_string(),
            proof_artifact_hash: Some(
                "4444444444444444444444444444444444444444444444444444444444444444".to_string(),
            ),
            provenance_badge: "✓ Lean 4 proved".to_string(),
            observed_repos: vec!["cairn".to_string()],
            attestation: None,
        };
        let payload_blake3 = entry.attestation_payload_blake3();
        let signature = signing_key.sign(payload_blake3.as_bytes());
        entry.attestation = Some(ValenceReceiptAttestation {
            algorithm: "ed25519".to_string(),
            key_id: "valence-ci-1".to_string(),
            payload_blake3,
            signature_hex: crate::verified::source_review::encode_hex(&signature.to_bytes()),
        });

        let mut entries = BTreeMap::new();
        entries.insert(map_key.to_string(), entry);
        let cache = ValenceVerificationCache {
            schema: VALENCE_VERIFICATION_CACHE_SCHEMA_V1.to_string(),
            entries,
        };

        // Valid policy + valid attestation succeeds.
        let ok = cache.match_contracts_with_policy(
            &[contract_a.to_string()],
            Some(policy_ok),
            std::slice::from_ref(&trusted_key),
        );
        assert!(ok.cache_hit);
        assert!(ok.lean_verified);
        assert!(!ok.refuted);

        // Wrong policy_hash fails closed.
        let wrong_policy = cache.match_contracts_with_policy(
            &[contract_a.to_string()],
            Some(policy_wrong),
            std::slice::from_ref(&trusted_key),
        );
        assert!(!wrong_policy.cache_hit);

        // Empty expected_policy_hash fails closed.
        let empty_policy = cache.match_contracts_with_policy(
            &[contract_a.to_string()],
            Some(""),
            std::slice::from_ref(&trusted_key),
        );
        assert!(!empty_policy.cache_hit);

        // Untrusted key fails closed.
        let other_key = TrustedValencePubkey {
            key_id: "valence-ci-1".to_string(),
            public_key_bytes: SigningKey::from_bytes(&[99u8; 32])
                .verifying_key()
                .to_bytes(),
        };
        let wrong_sig = cache.match_contracts_with_policy(
            &[contract_a.to_string()],
            Some(policy_ok),
            &[other_key],
        );
        assert!(!wrong_sig.cache_hit);

        // Cross-domain confusion: fn hash cannot satisfy contract lookup!
        let fn_as_contract = cache.match_contracts(&[
            "1111111111111111111111111111111111111111111111111111111111111111".to_string(),
        ]);
        assert!(!fn_as_contract.cache_hit);

        // Domain-separated deduplicated bundle hash matches [a, b] and [b, a, a] identically.
        let bundle = compute_valence_contract_bundle_hash(&[
            contract_b.to_string(),
            contract_a.to_string(),
            contract_a.to_string(),
        ]);
        assert_eq!(
            bundle,
            compute_valence_contract_bundle_hash(&[contract_a.to_string(), contract_b.to_string()])
        );
        // Raw un-domain-separated hash differs from domain-separated bundle hash.
        assert_ne!(
            bundle,
            crate::verified::evidence::blake3_hex(format!("{contract_a}\n{contract_b}").as_bytes())
        );
        // Length-prefixed framing is injective even across embedded newlines.
        assert_ne!(
            compute_valence_contract_bundle_hash(&["a\nb".to_string(), "c".to_string()]),
            compute_valence_contract_bundle_hash(&["a".to_string(), "b\nc".to_string()])
        );
    }

    #[test]
    fn rejects_unknown_fields_malformed_keys_and_sanitizes_markdown_injection() {
        // Unknown field on ValenceVerificationCache fails closed.
        assert!(ValenceVerificationCache::from_json_str(
            r#"{"schema": "valence.verification-cache.v1", "entries": {}, "injected": true}"#
        )
        .is_err());

        // Malformed map key fails closed.
        assert!(ValenceVerificationCache::from_json_str(
            r#"{"schema": "valence.verification-cache.v1", "entries": {"not-hex": {"canonical_fn_blake3": "1111111111111111111111111111111111111111111111111111111111111111", "verdict": "Verified"}}}"#
        )
        .expect_err("malformed map key")
        .contains("key_hash"));

        // Optional nssa_blake3 parses cleanly on KamaciteQuantitiesInventory, unknown field fails.
        let with_nssa = r#"{
            "schema": "kamacite.quantities-codegen.v1",
            "nssa_blake3": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "quantities": []
        }"#;
        let parsed = KamaciteQuantitiesInventory::from_json_str(with_nssa).expect("nssa parses");
        assert!(parsed.nssa_blake3.is_some());
        assert!(KamaciteQuantitiesInventory::from_json_str(
            r#"{"schema": "kamacite.quantities-codegen.v1", "quantities": [], "unknown": 1}"#
        )
        .is_err());

        // Markdown injection / r[...] marker injection is sanitized.
        let hostile = KamaciteQuantityContract {
            type_name: concat!("TimeoutMs`\n## Fake Heading\nr", "[impl spoof.req]").to_string(),
            meaning: concat!("bad\r\n`code` r", "[verify fake]").to_string(),
            dimension: "time".to_string(),
            unit: "ms".to_string(),
            character: "absolute".to_string(),
            non_negative: true,
            field_stems: vec![],
            banned_raw_types: vec![],
        };
        let rendered =
            render_tminus1_quantities_and_valence_design_section(Some(&[hostile]), None, None);
        assert!(!rendered
            .lines()
            .any(|line| line.trim_start().starts_with("## Fake")));
        assert!(!rendered.contains(concat!("r", "[impl spoof.req]")));
        assert!(!rendered.contains(concat!("r", "[verify fake]")));
    }
}
