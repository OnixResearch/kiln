//! Wave 7 Mantle Hyper-Store Kiln promotion gate (`kiln-adapter-mantle`).
//!
//! Enforces:
//! 1. `QUORUM_STATUS=ATTESTED` N-of-M distinct-builder Ed25519 quorum receipts
//!    (`reproducibility.rs`) with `repro_diff` divergence diagnostics.
//! 2. Adversarial `perturb-check` oracle and fail-closed ELF64 DWARF5
//!    `.debug_str`/`.debug_line_str` entropy gate for `.cairn/floating-tips.ncl`.
//! 3. Verified `.rmeta` ABI early-cutoff `LocalHit` reuse and 5-format
//!    `#![no_std]` canonicalization parity across `x86_64-linux` and
//!    `aarch64-linux`.
//! 4. Ed25519 QUIC FastCDC + Bao delta sync (`ALPN /onix/mantle-delta/1`,
//!    `--basis-from-store`, concurrency `1..=8`, single-flight coalescing) and
//!    persistent `eval-daemon` `IncrementalEvalCache` / `CatalogLock` binding.
//! 5. Proof-carrying `#![no_std]` `mantle-store-contract` trust-kernel receipt
//!    verification for both Noble `.npkg` and SpaceWasm/Lattice WASM Operation
//!    Packs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::commit_derivation::is_canonical_blake3_hex;
use crate::reproducibility::{
    MantleBuilderAttestation, MantleQuorumFailure, MantleQuorumPolicy, MantleQuorumReceipt,
    MantleQuorumVerification, evaluate_mantle_quorum_attestations, verify_mantle_quorum_receipt,
};

/// Canonical schema version for Wave 7 Kiln Hyper-Store promotion gate decisions.
pub const HYPERSTORE_PROMOTION_GATE_SCHEMA: &str = "kiln.mantle.hyperstore-promotion-gate.v1";

/// Domain separation prefix for canonical gate decision digests.
pub const HYPERSTORE_GATE_DIGEST_DOMAIN: &[u8] = b"kiln.mantle.hyperstore-promotion-gate.v1";

/// Canonical status line required for quorum-attested trunk promotion.
pub const HYPERSTORE_QUORUM_STATUS_ATTESTED: &str = "QUORUM_STATUS=ATTESTED";

/// Canonical status line emitted on multi-builder reproducibility divergence.
pub const HYPERSTORE_QUORUM_STATUS_DIVERGED: &str = "QUORUM_STATUS=DIVERGED";

/// Canonical status line emitted when quorum threshold is not met or fails validation.
pub const HYPERSTORE_QUORUM_STATUS_INSUFFICIENT: &str = "QUORUM_STATUS=INSUFFICIENT";

/// Canonical ALPN token for Mantle Ed25519 QUIC FastCDC + Bao peer sync.
pub const HYPERSTORE_DELTA_ALPN: &str = "/onix/mantle-delta/1";

/// Minimum bounded QUIC delta sync stream concurrency.
pub const HYPERSTORE_MIN_QUIC_CONCURRENCY: u8 = 1;

/// Maximum bounded QUIC delta sync stream concurrency.
pub const HYPERSTORE_MAX_QUIC_CONCURRENCY: u8 = 8;

/// Canonical schema version of `#![no_std]` Mantle trust-kernel receipts.
pub const HYPERSTORE_TRUST_KERNEL_SCHEMA: &str = "mantle.trust-kernel.receipt.v1";

/// Canonical verdict string emitted by Mantle's `perturb-check` on bit-for-bit parity.
pub const PERTURB_VERDICT_REPRODUCIBLE: &str = "reproducible-bit-for-bit";

/// Canonical 5 perturbation axes required by the adversarial `perturb-check` oracle.
pub const REQUIRED_PERTURBATION_AXES: &[&str] = &[
    "build-path-length",
    "hostname",
    "locale",
    "source-date-epoch",
    "timezone",
];

/// Canonical architectures validated for cross-arch canonicalization and `.rmeta` parity.
pub const REQUIRED_CROSS_ARCH_SYSTEMS: &[&str] = &["aarch64-linux", "x86_64-linux"];

/// Canonical `#![no_std]` Mantle trust-kernel crates required in every verified bundle.
pub const REQUIRED_NOSTD_TRUST_KERNEL_CRATES: &[&str] = &[
    "crunch-delta-core",
    "crunch-rust-cache-core",
    "mantle-store-contract",
];

/// Canonical SpaceWasm ABI bundle tag for `#![no_std]` trust-kernel packaging.
pub const SPACEWASM_MOLTEN_ABI_BUNDLE: &str = "spacewasm-molten-abi-bundle";

/// Canonical schema version for `#![no_std]` trust-kernel dual-boundary verdicts.
pub const TRUST_KERNEL_CONSUMPTION_SCHEMA: &str = "kiln.mantle.nostd-trust-kernel-consumption.v1";

/// Maximum trust-kernel receipts accepted in a single gate evaluation.
pub const MAX_TRUST_KERNEL_RECEIPTS: usize = 8;

/// Maximum canonicalized format tags accepted in cross-arch evidence.
pub const MAX_CANONICALIZED_FORMATS: usize = 16;

const FIELD_SEPARATOR: u8 = 0;

/// Packaging target for the `#![no_std]` Mantle trust kernel.
// r[impl derive.w7.nostd_kernel]
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HyperstoreTrustKernelTarget {
    NobleNpkg,
    SpaceWasmPack,
}

impl HyperstoreTrustKernelTarget {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NobleNpkg => "noble-npkg",
            Self::SpaceWasmPack => "spacewasm-pack",
        }
    }
}

impl fmt::Display for HyperstoreTrustKernelTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structural `repro_diff` failure diagnostic surfaced when trusted builders
/// disagree on `(drv_id, tree_id)` or `abi_cutoff_digest_blake3`.
// r[impl derive.w7.quorum_promotion]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperstoreReproDiffDiagnostic {
    pub drv_id: String,
    pub expected_tree_id: String,
    pub conflicting_builder_id: String,
    pub conflicting_tree_id: String,
    pub abi_cutoff_diverged: bool,
    pub primary_category: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_diff_offset: Option<usize>,
    pub detected_ambient_paths: Vec<String>,
    pub detail: String,
}

/// Adversarial `perturb-check` + fail-closed DWARF5 entropy gate evidence.
// r[impl derive.w7.perturb_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PerturbGateEvidence {
    pub recipe_id: String,
    pub verdict: String,
    pub perturbed_axes: Vec<String>,
    pub canonical_sandbox_enforced: bool,
    pub canonical_remap_enabled: bool,
    pub entropy_leak_count: usize,
    pub dwarf5_leak_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub compressed_dwarf_sections: Vec<String>,
}

/// Verified `.rmeta` ABI early-cutoff and cross-architecture 5-format
/// canonicalization evidence.
// r[impl derive.w7.abi_and_canon]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RmetaAbiAndCanonEvidence {
    pub crate_name: String,
    pub abi_cutoff_digest_blake3: String,
    pub previous_frontier_digest_blake3: String,
    pub current_frontier_digest_blake3: String,
    pub local_hit: bool,
    pub rlib_body_changed_count: usize,
    /// Map of `<system>` (e.g. `x86_64-linux`, `aarch64-linux`) -> canonical `tree_id`.
    pub canonical_tree_ids_by_arch: BTreeMap<String, String>,
    /// Canonicalized artifact formats observed (e.g. `ar`, `ustar-tar`, `zip`, `gzip`, `elf64-le`, `macho64-le`).
    pub canonicalized_formats: Vec<String>,
}

/// Ed25519 QUIC FastCDC + Bao delta sync evidence (`ALPN /onix/mantle-delta/1`).
// r[impl derive.w7.fastcdc_eval_daemon]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuicDeltaSyncEvidence {
    pub alpn: String,
    pub basis_from_store: bool,
    pub concurrency: u8,
    pub single_flight_coalescing: bool,
    pub ed25519_peer_auth: bool,
    pub bao_verified: bool,
    pub bao_root_blake3: String,
    pub reused_chunks: u64,
    pub transferred_chunks: u64,
}

/// Persistent Nickel `eval-daemon` + `IncrementalEvalCache` + `CatalogLock` evidence.
// r[impl derive.w7.fastcdc_eval_daemon]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvalDaemonBindingEvidence {
    pub catalog_lock_digest_blake3: String,
    pub incremental_cache_enabled: bool,
    pub prewarmed: bool,
    pub cache_hit: bool,
}

/// `#![no_std]` `mantle-store-contract` trust-kernel receipt verified by Kiln.
// r[impl derive.w7.nostd_kernel]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperstoreTrustKernelReceipt {
    pub schema: String,
    pub target: HyperstoreTrustKernelTarget,
    pub zero_posix: bool,
    pub drv_id: String,
    pub tree_id: String,
    pub quorum_status: String,
    pub quorum_receipt_digest_blake3: String,
    pub delta_alpn: String,
    pub artifact_package_digest_blake3: String,
}

/// Policy configuring the Wave 7 Kiln Hyper-Store promotion gate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperstorePromotionGatePolicy {
    pub quorum_policy: MantleQuorumPolicy,
    pub require_perturb_gate: bool,
    pub require_cross_arch_canonical_parity: bool,
    pub require_quic_delta_and_eval_daemon: bool,
    pub required_trust_kernel_targets: Vec<HyperstoreTrustKernelTarget>,
}

/// Input payload evaluated by [`evaluate_hyperstore_promotion_gate`].
#[derive(Clone, Debug)]
pub struct HyperstorePromotionGateInput<'a> {
    pub expected_drv_id: &'a str,
    pub floating_tip_update: bool,
    pub attestations: &'a [MantleBuilderAttestation],
    pub quorum_receipt: Option<&'a MantleQuorumReceipt>,
    pub left_artifact_sample: Option<&'a [u8]>,
    pub right_artifact_sample: Option<&'a [u8]>,
    pub perturb_gate: Option<&'a PerturbGateEvidence>,
    pub rmeta_abi_and_canon: Option<&'a RmetaAbiAndCanonEvidence>,
    pub quic_delta_sync: Option<&'a QuicDeltaSyncEvidence>,
    pub eval_daemon_binding: Option<&'a EvalDaemonBindingEvidence>,
    pub trust_kernel_receipts: &'a [HyperstoreTrustKernelReceipt],
}

/// Typed fail-closed failure reason recorded by [`evaluate_hyperstore_promotion_gate`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HyperstoreGateFailure {
    QuorumFailed { detail: String },
    MissingPerturbGateEvidence,
    PerturbGateRejected { detail: String },
    MissingRmetaAbiAndCanonEvidence,
    RmetaAbiCutoffInvalid { detail: String },
    CrossArchCanonicalMismatch { detail: String },
    MissingQuicDeltaSyncEvidence,
    QuicDeltaSyncRejected { detail: String },
    MissingEvalDaemonBinding,
    EvalDaemonBindingRejected { detail: String },
    TrustKernelReceiptRejected { detail: String },
    MissingRequiredTrustKernelTarget { target: HyperstoreTrustKernelTarget },
}

impl fmt::Display for HyperstoreGateFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QuorumFailed { detail } => write!(f, "quorum gate failed: {detail}"),
            Self::MissingPerturbGateEvidence => f.write_str(
                "missing required adversarial perturb-check + DWARF5 entropy gate evidence",
            ),
            Self::PerturbGateRejected { detail } => {
                write!(
                    f,
                    "adversarial perturb-check / DWARF5 gate rejected: {detail}"
                )
            }
            Self::MissingRmetaAbiAndCanonEvidence => f.write_str(
                "missing required .rmeta ABI early-cutoff and cross-arch canonicalization evidence",
            ),
            Self::RmetaAbiCutoffInvalid { detail } => {
                write!(f, ".rmeta ABI early-cutoff evidence invalid: {detail}")
            }
            Self::CrossArchCanonicalMismatch { detail } => {
                write!(
                    f,
                    "cross-arch 5-format canonicalization parity failed: {detail}"
                )
            }
            Self::MissingQuicDeltaSyncEvidence => {
                f.write_str("missing required /onix/mantle-delta/1 QUIC FastCDC+Bao sync evidence")
            }
            Self::QuicDeltaSyncRejected { detail } => {
                write!(f, "QUIC FastCDC+Bao delta sync rejected: {detail}")
            }
            Self::MissingEvalDaemonBinding => {
                f.write_str("missing required persistent eval-daemon CatalogLock binding")
            }
            Self::EvalDaemonBindingRejected { detail } => {
                write!(f, "eval-daemon CatalogLock binding rejected: {detail}")
            }
            Self::TrustKernelReceiptRejected { detail } => {
                write!(f, "#![no_std] trust-kernel receipt rejected: {detail}")
            }
            Self::MissingRequiredTrustKernelTarget { target } => {
                write!(
                    f,
                    "missing verified #![no_std] trust-kernel receipt for target '{target}'"
                )
            }
        }
    }
}

/// Deterministic, self-sealed Wave 7 Kiln promotion gate verdict.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HyperstorePromotionGateDecision {
    pub schema: String,
    pub admitted: bool,
    pub quorum_status: String,
    pub drv_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agreed_tree_id: Option<String>,
    pub quorum_verification: MantleQuorumVerification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quorum_receipt: Option<MantleQuorumReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repro_diff_diagnostic: Option<HyperstoreReproDiffDiagnostic>,
    pub rmeta_local_hit: bool,
    pub cross_arch_canonical_parity: bool,
    pub verified_trust_kernel_targets: Vec<HyperstoreTrustKernelTarget>,
    pub gate_digest_blake3: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<HyperstoreGateFailure>,
}

/// Evaluate the complete Wave 7 Kiln Hyper-Store promotion gate fail-closed.
// r[impl derive.w7.quorum_promotion]
// r[impl derive.w7.perturb_gate]
// r[impl derive.w7.abi_and_canon]
// r[impl derive.w7.fastcdc_eval_daemon]
// r[impl derive.w7.nostd_kernel]
#[must_use]
pub fn evaluate_hyperstore_promotion_gate(
    policy: &HyperstorePromotionGatePolicy,
    input: &HyperstorePromotionGateInput<'_>,
) -> HyperstorePromotionGateDecision {
    let mut failures = Vec::<HyperstoreGateFailure>::new();

    // 1. N-of-M distinct-builder Ed25519 quorum verification + repro_diff diagnostics.
    let (quorum_verification, quorum_receipt) = match input.quorum_receipt {
        Some(supplied_receipt) => {
            let verification = verify_mantle_quorum_receipt(
                &policy.quorum_policy,
                supplied_receipt,
                input.attestations,
            );
            if verification.is_verified()
                && supplied_receipt.action_digest_blake3 == input.expected_drv_id
            {
                (verification, Some(supplied_receipt.clone()))
            } else if verification.is_verified() {
                let mut mismatch = verification;
                let detail = format!(
                    "quorum receipt action_digest '{}' does not match expected drv_id '{}'",
                    supplied_receipt.action_digest_blake3, input.expected_drv_id
                );
                mismatch.failure = Some(MantleQuorumFailure::ActionDigestMismatch {
                    builder_id: "receipt".to_owned(),
                    expected: input.expected_drv_id.to_owned(),
                    actual: supplied_receipt.action_digest_blake3.clone(),
                });
                mismatch.detail = Some(detail);
                (mismatch, None)
            } else {
                (verification, None)
            }
        }
        None => evaluate_mantle_quorum_attestations(
            &policy.quorum_policy,
            input.expected_drv_id,
            input.attestations,
        ),
    };

    let (quorum_status, repro_diff_diagnostic) = if quorum_verification.is_verified() {
        (HYPERSTORE_QUORUM_STATUS_ATTESTED.to_owned(), None)
    } else {
        let diag = build_repro_diff_diagnostic(
            quorum_verification.failure.as_ref(),
            input.left_artifact_sample,
            input.right_artifact_sample,
        );
        let status = if diag.is_some() {
            HYPERSTORE_QUORUM_STATUS_DIVERGED.to_owned()
        } else {
            HYPERSTORE_QUORUM_STATUS_INSUFFICIENT.to_owned()
        };
        let detail = quorum_verification
            .detail
            .clone()
            .unwrap_or_else(|| "quorum verification failed".to_owned());
        failures.push(HyperstoreGateFailure::QuorumFailed { detail });
        (status, diag)
    };

    let agreed_tree_id = quorum_verification.agreed_output_tree_blake3.clone();
    let agreed_receipt_digest = quorum_verification.receipt_digest_blake3.clone();

    // 2. Adversarial perturb-check + fail-closed DWARF5 entropy gate.
    if policy.require_perturb_gate || input.floating_tip_update {
        match input.perturb_gate {
            Some(evidence) => validate_perturb_gate(evidence, &mut failures),
            None => failures.push(HyperstoreGateFailure::MissingPerturbGateEvidence),
        }
    } else if let Some(evidence) = input.perturb_gate {
        validate_perturb_gate(evidence, &mut failures);
    }

    // 3. .rmeta ABI LocalHit early cutoff + 5-format cross-arch canonicalization parity.
    let (rmeta_local_hit, cross_arch_canonical_parity) = match input.rmeta_abi_and_canon {
        Some(evidence) => validate_rmeta_and_canon(
            evidence,
            agreed_tree_id.as_deref(),
            quorum_verification
                .agreed_abi_cutoff_digest_blake3
                .as_deref(),
            policy.require_cross_arch_canonical_parity,
            &mut failures,
        ),
        None => {
            if policy.require_cross_arch_canonical_parity {
                failures.push(HyperstoreGateFailure::MissingRmetaAbiAndCanonEvidence);
            }
            (false, false)
        }
    };

    // 4. ALPN /onix/mantle-delta/1 QUIC FastCDC+Bao sync + persistent eval-daemon CatalogLock.
    if policy.require_quic_delta_and_eval_daemon {
        match input.quic_delta_sync {
            Some(evidence) => validate_quic_delta_sync(evidence, &mut failures),
            None => failures.push(HyperstoreGateFailure::MissingQuicDeltaSyncEvidence),
        }
        match input.eval_daemon_binding {
            Some(evidence) => validate_eval_daemon_binding(evidence, &mut failures),
            None => failures.push(HyperstoreGateFailure::MissingEvalDaemonBinding),
        }
    } else {
        if let Some(evidence) = input.quic_delta_sync {
            validate_quic_delta_sync(evidence, &mut failures);
        }
        if let Some(evidence) = input.eval_daemon_binding {
            validate_eval_daemon_binding(evidence, &mut failures);
        }
    }

    // 5. #![no_std] trust-kernel receipt verification (Noble .npkg + SpaceWasm Pack).
    let verified_trust_kernel_targets = validate_trust_kernel_receipts(
        &policy.required_trust_kernel_targets,
        input.expected_drv_id,
        agreed_tree_id.as_deref(),
        agreed_receipt_digest.as_deref(),
        input.trust_kernel_receipts,
        &mut failures,
    );

    let admitted = failures.is_empty();
    let gate_digest_blake3 = compute_gate_digest(
        admitted,
        &quorum_status,
        input.expected_drv_id,
        agreed_tree_id.as_deref(),
        agreed_receipt_digest.as_deref(),
        rmeta_local_hit,
        cross_arch_canonical_parity,
        &verified_trust_kernel_targets,
        failures.len(),
    );

    HyperstorePromotionGateDecision {
        schema: HYPERSTORE_PROMOTION_GATE_SCHEMA.to_owned(),
        admitted,
        quorum_status,
        drv_id: input.expected_drv_id.to_owned(),
        agreed_tree_id,
        quorum_verification,
        quorum_receipt,
        repro_diff_diagnostic,
        rmeta_local_hit,
        cross_arch_canonical_parity,
        verified_trust_kernel_targets,
        gate_digest_blake3,
        failures,
    }
}

fn build_repro_diff_diagnostic(
    failure: Option<&MantleQuorumFailure>,
    left_sample: Option<&[u8]>,
    right_sample: Option<&[u8]>,
) -> Option<HyperstoreReproDiffDiagnostic> {
    let Some(MantleQuorumFailure::EquivocationDetected {
        action_digest_blake3,
        expected_output_tree_blake3,
        conflicting_builder_id,
        conflicting_output_tree_blake3,
        abi_cutoff_diverged,
    }) = failure
    else {
        return None;
    };

    let mut detected_ambient_paths = BTreeSet::<String>::new();
    let mut first_diff_offset = None;
    let mut primary_category = "tree-digest-divergence".to_owned();

    if let (Some(left), Some(right)) = (left_sample, right_sample) {
        let min_len = left.len().min(right.len());
        for idx in 0..min_len {
            if left.get(idx) != right.get(idx) {
                first_diff_offset = Some(idx);
                break;
            }
        }
        if first_diff_offset.is_none() && left.len() != right.len() {
            first_diff_offset = Some(min_len);
        }

        for marker in ["/home/", "/Users/", "/tmp/", "/var/tmp/"] {
            if contains_bytes(left, marker.as_bytes()) || contains_bytes(right, marker.as_bytes()) {
                detected_ambient_paths.insert(marker.to_owned());
            }
        }

        if !detected_ambient_paths.is_empty() {
            primary_category = "path-leak".to_owned();
        } else if left.len() != right.len() {
            primary_category = "size-or-structure-mismatch".to_owned();
        } else {
            primary_category = "codegen-nondeterminism".to_owned();
        }
    }

    let detail = format!(
        "repro_diff: builder '{conflicting_builder_id}' produced tree '{conflicting_output_tree_blake3}' vs expected '{expected_output_tree_blake3}' (abi_cutoff_diverged={abi_cutoff_diverged}, category={primary_category})"
    );

    Some(HyperstoreReproDiffDiagnostic {
        drv_id: action_digest_blake3.clone(),
        expected_tree_id: expected_output_tree_blake3.clone(),
        conflicting_builder_id: conflicting_builder_id.clone(),
        conflicting_tree_id: conflicting_output_tree_blake3.clone(),
        abi_cutoff_diverged: *abi_cutoff_diverged,
        primary_category,
        first_diff_offset,
        detected_ambient_paths: detected_ambient_paths.into_iter().collect(),
        detail,
    })
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn validate_perturb_gate(
    evidence: &PerturbGateEvidence,
    failures: &mut Vec<HyperstoreGateFailure>,
) {
    if evidence.recipe_id.trim().is_empty() {
        failures.push(HyperstoreGateFailure::PerturbGateRejected {
            detail: "recipe_id must be non-empty".to_owned(),
        });
    }
    if evidence.verdict != PERTURB_VERDICT_REPRODUCIBLE {
        failures.push(HyperstoreGateFailure::PerturbGateRejected {
            detail: format!(
                "verdict '{}' != '{PERTURB_VERDICT_REPRODUCIBLE}'",
                evidence.verdict
            ),
        });
    }
    if !evidence.canonical_sandbox_enforced {
        failures.push(HyperstoreGateFailure::PerturbGateRejected {
            detail: "canonical_sandbox_enforced must be true".to_owned(),
        });
    }
    if !evidence.canonical_remap_enabled {
        failures.push(HyperstoreGateFailure::PerturbGateRejected {
            detail: "canonical_remap_enabled must be true".to_owned(),
        });
    }
    let observed_axes: BTreeSet<&str> =
        evidence.perturbed_axes.iter().map(String::as_str).collect();
    for &required_axis in REQUIRED_PERTURBATION_AXES {
        if !observed_axes.contains(required_axis) {
            failures.push(HyperstoreGateFailure::PerturbGateRejected {
                detail: format!("missing required perturbation axis '{required_axis}'"),
            });
        }
    }
    if evidence.entropy_leak_count > 0 {
        failures.push(HyperstoreGateFailure::PerturbGateRejected {
            detail: format!(
                "detected {} ambient entropy leaks",
                evidence.entropy_leak_count
            ),
        });
    }
    if evidence.dwarf5_leak_count > 0 {
        failures.push(HyperstoreGateFailure::PerturbGateRejected {
            detail: format!(
                "detected {} ELF64 DWARF5 string path leaks",
                evidence.dwarf5_leak_count
            ),
        });
    }
    if !evidence.compressed_dwarf_sections.is_empty() {
        failures.push(HyperstoreGateFailure::PerturbGateRejected {
            detail: format!(
                "unverifiable compressed DWARF sections present: {}",
                evidence.compressed_dwarf_sections.join(", ")
            ),
        });
    }
}

fn validate_rmeta_and_canon(
    evidence: &RmetaAbiAndCanonEvidence,
    agreed_tree_id: Option<&str>,
    agreed_abi_cutoff: Option<&str>,
    require_cross_arch: bool,
    failures: &mut Vec<HyperstoreGateFailure>,
) -> (bool, bool) {
    let mut abi_ok = true;
    if evidence.crate_name.trim().is_empty() {
        abi_ok = false;
        failures.push(HyperstoreGateFailure::RmetaAbiCutoffInvalid {
            detail: "crate_name must be non-empty".to_owned(),
        });
    }
    if !is_canonical_blake3_hex(&evidence.abi_cutoff_digest_blake3) {
        abi_ok = false;
        failures.push(HyperstoreGateFailure::RmetaAbiCutoffInvalid {
            detail: "abi_cutoff_digest_blake3 is not canonical 64-hex BLAKE3".to_owned(),
        });
    }
    if !is_canonical_blake3_hex(&evidence.previous_frontier_digest_blake3)
        || !is_canonical_blake3_hex(&evidence.current_frontier_digest_blake3)
    {
        abi_ok = false;
        failures.push(HyperstoreGateFailure::RmetaAbiCutoffInvalid {
            detail: "ABI frontier digests must be canonical 64-hex BLAKE3".to_owned(),
        });
    }
    if let Some(quorum_abi) = agreed_abi_cutoff
        && quorum_abi != evidence.abi_cutoff_digest_blake3
    {
        abi_ok = false;
        failures.push(HyperstoreGateFailure::RmetaAbiCutoffInvalid {
            detail: format!(
                "abi_cutoff_digest_blake3 '{}' disagrees with quorum receipt '{quorum_abi}'",
                evidence.abi_cutoff_digest_blake3
            ),
        });
    }
    if evidence.local_hit
        && evidence.previous_frontier_digest_blake3 != evidence.current_frontier_digest_blake3
    {
        abi_ok = false;
        failures.push(HyperstoreGateFailure::RmetaAbiCutoffInvalid {
            detail: "LocalHit claimed while downstream ABI frontier digest changed".to_owned(),
        });
    }

    let mut canon_ok = true;
    if evidence.canonicalized_formats.len() > MAX_CANONICALIZED_FORMATS {
        canon_ok = false;
        failures.push(HyperstoreGateFailure::CrossArchCanonicalMismatch {
            detail: "canonicalized_formats exceeds bound".to_owned(),
        });
    }

    let mut distinct_tree_ids = BTreeSet::<&str>::new();
    for (arch, tree_id) in &evidence.canonical_tree_ids_by_arch {
        if !is_canonical_blake3_hex(tree_id) {
            canon_ok = false;
            failures.push(HyperstoreGateFailure::CrossArchCanonicalMismatch {
                detail: format!("architecture '{arch}' reported invalid tree_id '{tree_id}'"),
            });
        } else {
            distinct_tree_ids.insert(tree_id.as_str());
        }
    }

    if require_cross_arch {
        for &required_arch in REQUIRED_CROSS_ARCH_SYSTEMS {
            if !evidence
                .canonical_tree_ids_by_arch
                .contains_key(required_arch)
            {
                canon_ok = false;
                failures.push(HyperstoreGateFailure::CrossArchCanonicalMismatch {
                    detail: format!("missing canonical tree_id attestation for '{required_arch}'"),
                });
            }
        }
    }

    if distinct_tree_ids.len() > 1 {
        canon_ok = false;
        failures.push(HyperstoreGateFailure::CrossArchCanonicalMismatch {
            detail: "canonicalized tree_id diverged across architectures".to_owned(),
        });
    }

    if let (Some(quorum_tree), Some(&arch_tree)) = (agreed_tree_id, distinct_tree_ids.iter().next())
        && quorum_tree != arch_tree
    {
        canon_ok = false;
        failures.push(HyperstoreGateFailure::CrossArchCanonicalMismatch {
            detail: format!(
                "canonicalized arch tree_id '{arch_tree}' disagrees with quorum tree_id '{quorum_tree}'"
            ),
        });
    }

    let rmeta_local_hit = abi_ok
        && evidence.local_hit
        && evidence.previous_frontier_digest_blake3 == evidence.current_frontier_digest_blake3;
    let cross_arch_parity = canon_ok && !distinct_tree_ids.is_empty();
    (rmeta_local_hit, cross_arch_parity)
}

fn validate_quic_delta_sync(
    evidence: &QuicDeltaSyncEvidence,
    failures: &mut Vec<HyperstoreGateFailure>,
) {
    if evidence.alpn != HYPERSTORE_DELTA_ALPN {
        failures.push(HyperstoreGateFailure::QuicDeltaSyncRejected {
            detail: format!("ALPN '{}' != '{HYPERSTORE_DELTA_ALPN}'", evidence.alpn),
        });
    }
    if !evidence.basis_from_store {
        failures.push(HyperstoreGateFailure::QuicDeltaSyncRejected {
            detail: "--basis-from-store must be enabled".to_owned(),
        });
    }
    if evidence.concurrency < HYPERSTORE_MIN_QUIC_CONCURRENCY
        || evidence.concurrency > HYPERSTORE_MAX_QUIC_CONCURRENCY
    {
        failures.push(HyperstoreGateFailure::QuicDeltaSyncRejected {
            detail: format!(
                "concurrency {} outside bounded range {HYPERSTORE_MIN_QUIC_CONCURRENCY}..={HYPERSTORE_MAX_QUIC_CONCURRENCY}",
                evidence.concurrency
            ),
        });
    }
    if !evidence.single_flight_coalescing {
        failures.push(HyperstoreGateFailure::QuicDeltaSyncRejected {
            detail: "single_flight_coalescing must be enabled".to_owned(),
        });
    }
    if !evidence.ed25519_peer_auth {
        failures.push(HyperstoreGateFailure::QuicDeltaSyncRejected {
            detail: "Ed25519 peer authentication must be enforced".to_owned(),
        });
    }
    if !evidence.bao_verified {
        failures.push(HyperstoreGateFailure::QuicDeltaSyncRejected {
            detail: "incremental Bao Merkle verification must succeed".to_owned(),
        });
    }
    if !is_canonical_blake3_hex(&evidence.bao_root_blake3) {
        failures.push(HyperstoreGateFailure::QuicDeltaSyncRejected {
            detail: "bao_root_blake3 must be canonical 64-hex BLAKE3".to_owned(),
        });
    }
}

fn validate_eval_daemon_binding(
    evidence: &EvalDaemonBindingEvidence,
    failures: &mut Vec<HyperstoreGateFailure>,
) {
    if !is_canonical_blake3_hex(&evidence.catalog_lock_digest_blake3) {
        failures.push(HyperstoreGateFailure::EvalDaemonBindingRejected {
            detail: "catalog_lock_digest_blake3 must be canonical 64-hex BLAKE3".to_owned(),
        });
    }
    if !evidence.incremental_cache_enabled {
        failures.push(HyperstoreGateFailure::EvalDaemonBindingRejected {
            detail: "persistent eval-daemon IncrementalEvalCache must be enabled".to_owned(),
        });
    }
}

fn validate_trust_kernel_receipts(
    required_targets: &[HyperstoreTrustKernelTarget],
    expected_drv_id: &str,
    agreed_tree_id: Option<&str>,
    agreed_receipt_digest: Option<&str>,
    receipts: &[HyperstoreTrustKernelReceipt],
    failures: &mut Vec<HyperstoreGateFailure>,
) -> Vec<HyperstoreTrustKernelTarget> {
    if receipts.len() > MAX_TRUST_KERNEL_RECEIPTS {
        failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
            detail: format!(
                "receipt count {} exceeds bound {MAX_TRUST_KERNEL_RECEIPTS}",
                receipts.len()
            ),
        });
        return Vec::new();
    }

    let mut verified_targets = BTreeSet::<HyperstoreTrustKernelTarget>::new();
    let mut seen_targets = BTreeSet::<HyperstoreTrustKernelTarget>::new();

    for receipt in receipts {
        if !seen_targets.insert(receipt.target) {
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!(
                    "duplicate trust-kernel receipt for target '{}'",
                    receipt.target
                ),
            });
            continue;
        }
        let mut receipt_ok = true;
        if receipt.schema != HYPERSTORE_TRUST_KERNEL_SCHEMA {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!(
                    "target '{}': schema '{}' != '{HYPERSTORE_TRUST_KERNEL_SCHEMA}'",
                    receipt.target, receipt.schema
                ),
            });
        }
        if !receipt.zero_posix {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!("target '{}': zero_posix must be true", receipt.target),
            });
        }
        if receipt.drv_id != expected_drv_id {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!("target '{}': drv_id mismatch", receipt.target),
            });
        }
        if let Some(tree_id) = agreed_tree_id
            && receipt.tree_id != tree_id
        {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!("target '{}': tree_id mismatch", receipt.target),
            });
        } else if !is_canonical_blake3_hex(&receipt.tree_id) {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!("target '{}': invalid tree_id", receipt.target),
            });
        }
        if receipt.quorum_status != HYPERSTORE_QUORUM_STATUS_ATTESTED {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!(
                    "target '{}': quorum_status '{}' != '{HYPERSTORE_QUORUM_STATUS_ATTESTED}'",
                    receipt.target, receipt.quorum_status
                ),
            });
        }
        if let Some(expected_receipt_digest) = agreed_receipt_digest
            && receipt.quorum_receipt_digest_blake3 != expected_receipt_digest
        {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!(
                    "target '{}': quorum_receipt_digest_blake3 mismatch",
                    receipt.target
                ),
            });
        } else if !is_canonical_blake3_hex(&receipt.quorum_receipt_digest_blake3) {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!(
                    "target '{}': invalid quorum_receipt_digest_blake3",
                    receipt.target
                ),
            });
        }
        if receipt.delta_alpn != HYPERSTORE_DELTA_ALPN {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!(
                    "target '{}': delta_alpn '{}' != '{HYPERSTORE_DELTA_ALPN}'",
                    receipt.target, receipt.delta_alpn
                ),
            });
        }
        if !is_canonical_blake3_hex(&receipt.artifact_package_digest_blake3) {
            receipt_ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!(
                    "target '{}': invalid artifact_package_digest_blake3",
                    receipt.target
                ),
            });
        }
        if receipt_ok {
            verified_targets.insert(receipt.target);
        }
    }

    for &required_target in required_targets {
        if !verified_targets.contains(&required_target) {
            failures.push(HyperstoreGateFailure::MissingRequiredTrustKernelTarget {
                target: required_target,
            });
        }
    }

    verified_targets.into_iter().collect()
}

/// Packaging boundary metadata proving how a `#![no_std]` `mantle-store-contract`
/// trust-kernel receipt was consumed as either a Noble `.npkg` or a
/// `spacewasm-molten-abi-bundle` / Lattice WASM Operation Pack.
// r[impl derive.w7.nostd_kernel]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "boundary", rename_all = "snake_case")]
pub enum TrustKernelPackagingBoundary {
    NobleNpkg {
        /// Locked `b3:<64 hex>` `.npkg` reference.
        pinned_npkg_ref: String,
        /// Canonical 64-hex BLAKE3 digest of `noble-pinned-spec-manifest/v2`.
        spec_manifest_v2_digest: String,
        /// Canonical 64-hex BLAKE3 digest of LMS/HSS signature binding.
        lms_hss_signature_digest: String,
    },
    SpaceWasmPack {
        /// Locked `b3:<64 hex>` WASM Operation-Pack reference.
        pinned_wasm_pack_ref: String,
        /// Must equal [`SPACEWASM_MOLTEN_ABI_BUNDLE`] or `lattice:operation-pack/operation@1.0.0`.
        abi_bundle_interface: String,
        /// Host imports declared by the WASM pack; MUST be empty.
        declared_host_imports: Vec<String>,
        /// Zero-syscall execution sandbox enforced.
        zero_syscall_enforced: bool,
    },
}

/// Full `#![no_std]` trust-kernel consumption attestation binding a
/// [`HyperstoreTrustKernelReceipt`] to its packaging boundary and crate closure.
// r[impl derive.w7.nostd_kernel]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustKernelConsumptionBundle {
    pub receipt: HyperstoreTrustKernelReceipt,
    pub boundary: TrustKernelPackagingBoundary,
    pub no_std_verified: bool,
    pub ambient_inputs_rejected: bool,
    pub trust_kernel_source_digest_blake3: String,
    pub included_crates: Vec<String>,
}

/// Verified dual-boundary (`NobleNpkg` + `SpaceWasmPack`) `#![no_std]`
/// trust-kernel consumption verdict.
// r[impl derive.w7.nostd_kernel]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrustKernelConsumptionVerdict {
    pub schema: String,
    pub verified: bool,
    pub drv_id: String,
    pub tree_id: String,
    pub trust_kernel_source_digest_blake3: String,
    pub verified_targets: Vec<HyperstoreTrustKernelTarget>,
    pub consumption_digest_blake3: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failures: Vec<HyperstoreGateFailure>,
}

/// Verify fail-closed that Kiln and Lattice consume the pinned `#![no_std]`
/// `mantle-store-contract` + `crunch-delta-core` + `crunch-rust-cache-core`
/// trust kernel across BOTH Noble `.npkg` and SpaceWasm / Lattice WASM Operation
/// Pack boundaries while rejecting unpinned ambient inputs.
// r[impl derive.w7.nostd_kernel]
#[must_use]
pub fn verify_nostd_trust_kernel_consumption(
    expected_drv_id: &str,
    expected_tree_id: &str,
    expected_quorum_receipt_digest: &str,
    bundles: &[TrustKernelConsumptionBundle],
) -> TrustKernelConsumptionVerdict {
    let mut failures = Vec::new();
    if bundles.len() > MAX_TRUST_KERNEL_RECEIPTS {
        failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
            detail: format!(
                "bundle count {} exceeds bound {MAX_TRUST_KERNEL_RECEIPTS}",
                bundles.len()
            ),
        });
    }

    let raw_receipts: Vec<HyperstoreTrustKernelReceipt> =
        bundles.iter().map(|b| b.receipt.clone()).collect();
    let required_targets = [
        HyperstoreTrustKernelTarget::NobleNpkg,
        HyperstoreTrustKernelTarget::SpaceWasmPack,
    ];
    let receipt_verified_targets = validate_trust_kernel_receipts(
        &required_targets,
        expected_drv_id,
        Some(expected_tree_id),
        Some(expected_quorum_receipt_digest),
        &raw_receipts,
        &mut failures,
    );
    let receipt_verified_set: BTreeSet<HyperstoreTrustKernelTarget> =
        receipt_verified_targets.into_iter().collect();

    let mut source_digests = BTreeSet::<String>::new();
    let mut fully_verified_targets = BTreeSet::<HyperstoreTrustKernelTarget>::new();

    for bundle in bundles {
        let target = bundle.receipt.target;
        let mut ok = receipt_verified_set.contains(&target);

        if !bundle.no_std_verified {
            ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!("target '{target}': no_std_verified must be true"),
            });
        }
        if !bundle.ambient_inputs_rejected {
            ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!("target '{target}': ambient_inputs_rejected must be true"),
            });
        }
        if !is_canonical_blake3_hex(&bundle.trust_kernel_source_digest_blake3) {
            ok = false;
            failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                detail: format!("target '{target}': invalid trust_kernel_source_digest_blake3"),
            });
        } else {
            source_digests.insert(bundle.trust_kernel_source_digest_blake3.clone());
        }

        let crate_set: BTreeSet<&str> = bundle.included_crates.iter().map(String::as_str).collect();
        for &required_crate in REQUIRED_NOSTD_TRUST_KERNEL_CRATES {
            if !crate_set.contains(required_crate) {
                ok = false;
                failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                    detail: format!(
                        "target '{target}': missing required #![no_std] crate '{required_crate}'"
                    ),
                });
            }
        }

        match (&bundle.boundary, target) {
            (
                TrustKernelPackagingBoundary::NobleNpkg {
                    pinned_npkg_ref,
                    spec_manifest_v2_digest,
                    lms_hss_signature_digest,
                },
                HyperstoreTrustKernelTarget::NobleNpkg,
            ) => {
                if !crate::wasm_pack_commit::is_locked_b3_ref(pinned_npkg_ref) {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail: format!(
                            "noble-npkg boundary ref '{pinned_npkg_ref}' must be locked b3:<64 hex>"
                        ),
                    });
                } else if pinned_npkg_ref
                    .strip_prefix("b3:")
                    .is_some_and(|hex| hex != bundle.receipt.artifact_package_digest_blake3)
                {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail: "noble-npkg pinned_npkg_ref disagrees with receipt artifact_package_digest_blake3".to_owned(),
                    });
                }
                if !is_canonical_blake3_hex(spec_manifest_v2_digest) {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail:
                            "noble-npkg spec_manifest_v2_digest must be canonical 64-hex BLAKE3"
                                .to_owned(),
                    });
                }
                if !is_canonical_blake3_hex(lms_hss_signature_digest) {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail:
                            "noble-npkg lms_hss_signature_digest must be canonical 64-hex BLAKE3"
                                .to_owned(),
                    });
                }
            }
            (
                TrustKernelPackagingBoundary::SpaceWasmPack {
                    pinned_wasm_pack_ref,
                    abi_bundle_interface,
                    declared_host_imports,
                    zero_syscall_enforced,
                },
                HyperstoreTrustKernelTarget::SpaceWasmPack,
            ) => {
                if !crate::wasm_pack_commit::is_locked_b3_ref(pinned_wasm_pack_ref) {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail: format!(
                            "spacewasm-pack boundary ref '{pinned_wasm_pack_ref}' must be locked b3:<64 hex>"
                        ),
                    });
                } else if pinned_wasm_pack_ref
                    .strip_prefix("b3:")
                    .is_some_and(|hex| hex != bundle.receipt.artifact_package_digest_blake3)
                {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail: "spacewasm-pack pinned_wasm_pack_ref disagrees with receipt artifact_package_digest_blake3".to_owned(),
                    });
                }
                if abi_bundle_interface != SPACEWASM_MOLTEN_ABI_BUNDLE
                    && abi_bundle_interface
                        != crate::wasm_pack_commit::WASM_PACK_OPERATION_INTERFACE
                {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail: format!(
                            "spacewasm-pack abi_bundle_interface '{abi_bundle_interface}' unsupported"
                        ),
                    });
                }
                if !declared_host_imports.is_empty() {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail: format!(
                            "spacewasm-pack forbids ambient host imports: {}",
                            declared_host_imports.join(", ")
                        ),
                    });
                }
                if !zero_syscall_enforced {
                    ok = false;
                    failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                        detail: "spacewasm-pack must enforce zero_syscall_enforced=true".to_owned(),
                    });
                }
            }
            _ => {
                ok = false;
                failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
                    detail: format!("boundary kind does not match receipt target '{target}'"),
                });
            }
        }

        if ok {
            fully_verified_targets.insert(target);
        }
    }

    if source_digests.len() > 1 {
        failures.push(HyperstoreGateFailure::TrustKernelReceiptRejected {
            detail:
                "Noble .npkg and SpaceWasm bundles disagree on trust_kernel_source_digest_blake3"
                    .to_owned(),
        });
    }

    let source_digest = source_digests.into_iter().next().unwrap_or_default();
    let verified_targets: Vec<HyperstoreTrustKernelTarget> =
        fully_verified_targets.into_iter().collect();
    let verified = failures.is_empty()
        && verified_targets.contains(&HyperstoreTrustKernelTarget::NobleNpkg)
        && verified_targets.contains(&HyperstoreTrustKernelTarget::SpaceWasmPack);

    let mut hasher = blake3::Hasher::new();
    hasher.update(TRUST_KERNEL_CONSUMPTION_SCHEMA.as_bytes());
    hasher.update(&[FIELD_SEPARATOR, u8::from(verified)]);
    hash_str(&mut hasher, b"drv_id", expected_drv_id);
    hash_str(&mut hasher, b"tree_id", expected_tree_id);
    hash_str(&mut hasher, b"source_digest", &source_digest);
    for target in &verified_targets {
        hash_str(&mut hasher, b"target", target.as_str());
    }
    let consumption_digest_blake3 = hasher.finalize().to_hex().to_string();

    TrustKernelConsumptionVerdict {
        schema: TRUST_KERNEL_CONSUMPTION_SCHEMA.to_owned(),
        verified,
        drv_id: expected_drv_id.to_owned(),
        tree_id: expected_tree_id.to_owned(),
        trust_kernel_source_digest_blake3: source_digest,
        verified_targets,
        consumption_digest_blake3,
        failures,
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_gate_digest(
    admitted: bool,
    quorum_status: &str,
    drv_id: &str,
    agreed_tree_id: Option<&str>,
    agreed_receipt_digest: Option<&str>,
    rmeta_local_hit: bool,
    cross_arch_canonical_parity: bool,
    verified_targets: &[HyperstoreTrustKernelTarget],
    failure_count: usize,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(HYPERSTORE_GATE_DIGEST_DOMAIN);
    hasher.update(&[FIELD_SEPARATOR]);
    hasher.update(&[u8::from(admitted)]);
    hash_str(&mut hasher, b"quorum_status", quorum_status);
    hash_str(&mut hasher, b"drv_id", drv_id);
    hash_opt_str(&mut hasher, b"agreed_tree_id", agreed_tree_id);
    hash_opt_str(&mut hasher, b"agreed_receipt_digest", agreed_receipt_digest);
    hasher.update(&[
        u8::from(rmeta_local_hit),
        u8::from(cross_arch_canonical_parity),
    ]);
    let target_len = u64::try_from(verified_targets.len()).unwrap_or(u64::MAX);
    hasher.update(&target_len.to_le_bytes());
    for target in verified_targets {
        hash_str(&mut hasher, b"target", target.as_str());
    }
    let fail_len = u64::try_from(failure_count).unwrap_or(u64::MAX);
    hasher.update(&fail_len.to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

fn hash_str(hasher: &mut blake3::Hasher, tag: &[u8], value: &str) {
    hasher.update(tag);
    hasher.update(&[FIELD_SEPARATOR]);
    let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(value.as_bytes());
}

fn hash_opt_str(hasher: &mut blake3::Hasher, tag: &[u8], value: Option<&str>) {
    hasher.update(tag);
    hasher.update(&[FIELD_SEPARATOR]);
    match value {
        Some(text) => {
            hasher.update(&[1]);
            let len = u64::try_from(text.len()).unwrap_or(u64::MAX);
            hasher.update(&len.to_le_bytes());
            hasher.update(text.as_bytes());
        }
        None => {
            hasher.update(&[0]);
        }
    }
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::SigningKey;

    use super::*;
    use crate::reproducibility::{
        MANTLE_BUILDER_ATTESTATION_SCHEMA, MantleBuilderAttestationPayload, MantleTrustedBuilder,
        sign_mantle_builder_attestation,
    };

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn encode_lower_hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(bytes.len().saturating_mul(2));
        for &byte in bytes {
            let _ = write!(&mut out, "{byte:02x}");
        }
        out
    }

    struct FleetFixture {
        policy: HyperstorePromotionGatePolicy,
        desktop: (&'static str, &'static str, SigningKey),
        aspen3: (&'static str, &'static str, SigningKey),
        macpro: (&'static str, &'static str, SigningKey),
    }

    fn fleet_policy_and_keys() -> FleetFixture {
        let desktop = (
            "britton-desktop",
            "key-desktop",
            SigningKey::from_bytes(&[0x11_u8; 32]),
        );
        let aspen3 = (
            "aspen3",
            "key-aspen3",
            SigningKey::from_bytes(&[0x22_u8; 32]),
        );
        let macpro = (
            "britton-mac-pro",
            "key-macpro",
            SigningKey::from_bytes(&[0x33_u8; 32]),
        );

        let trusted_builders = vec![
            MantleTrustedBuilder {
                builder_id: desktop.0.to_owned(),
                key_id: desktop.1.to_owned(),
                public_key_hex: encode_lower_hex(&desktop.2.verifying_key().to_bytes()),
            },
            MantleTrustedBuilder {
                builder_id: aspen3.0.to_owned(),
                key_id: aspen3.1.to_owned(),
                public_key_hex: encode_lower_hex(&aspen3.2.verifying_key().to_bytes()),
            },
            MantleTrustedBuilder {
                builder_id: macpro.0.to_owned(),
                key_id: macpro.1.to_owned(),
                public_key_hex: encode_lower_hex(&macpro.2.verifying_key().to_bytes()),
            },
        ];

        let policy = HyperstorePromotionGatePolicy {
            quorum_policy: MantleQuorumPolicy {
                min_distinct_builders: 2,
                trusted_builders,
                require_abi_cutoff_digest: true,
            },
            require_perturb_gate: true,
            require_cross_arch_canonical_parity: true,
            require_quic_delta_and_eval_daemon: true,
            required_trust_kernel_targets: vec![
                HyperstoreTrustKernelTarget::NobleNpkg,
                HyperstoreTrustKernelTarget::SpaceWasmPack,
            ],
        };
        FleetFixture {
            policy,
            desktop,
            aspen3,
            macpro,
        }
    }

    fn sign_att(
        builder: &(&'static str, &'static str, SigningKey),
        drv_id: &str,
        tree_id: &str,
        abi_digest: &str,
        host_arch: &str,
    ) -> Result<MantleBuilderAttestation, MantleQuorumFailure> {
        let payload = MantleBuilderAttestationPayload {
            schema: MANTLE_BUILDER_ATTESTATION_SCHEMA.to_owned(),
            action_digest_blake3: drv_id.to_owned(),
            output_tree_blake3: tree_id.to_owned(),
            abi_cutoff_digest_blake3: Some(abi_digest.to_owned()),
            builder_id: builder.0.to_owned(),
            host_arch: host_arch.to_owned(),
            rustc_version_digest: hex64('9'),
        };
        sign_mantle_builder_attestation(payload, builder.1.to_owned(), &builder.2)
    }

    #[test]
    fn admits_full_wave7_hyperstore_promotion_across_x86_64_and_aarch64() -> Result<(), String> {
        let fixture = fleet_policy_and_keys();
        let drv_id = hex64('a');
        let tree_id = hex64('b');
        let abi_digest = hex64('c');

        let att_x86 = sign_att(
            &fixture.desktop,
            &drv_id,
            &tree_id,
            &abi_digest,
            "x86_64-linux",
        )
        .map_err(|err| err.to_string())?;
        let att_arm = sign_att(
            &fixture.macpro,
            &drv_id,
            &tree_id,
            &abi_digest,
            "aarch64-linux",
        )
        .map_err(|err| err.to_string())?;

        let (_, receipt_opt) = evaluate_mantle_quorum_attestations(
            &fixture.policy.quorum_policy,
            &drv_id,
            &[att_x86.clone(), att_arm.clone()],
        );
        let quorum_receipt = receipt_opt.ok_or_else(|| "missing quorum receipt".to_owned())?;

        let perturb = PerturbGateEvidence {
            recipe_id: "floating-tip-rust-toolchain".to_owned(),
            verdict: PERTURB_VERDICT_REPRODUCIBLE.to_owned(),
            perturbed_axes: REQUIRED_PERTURBATION_AXES
                .iter()
                .map(|axis| (*axis).to_owned())
                .collect(),
            canonical_sandbox_enforced: true,
            canonical_remap_enabled: true,
            entropy_leak_count: 0,
            dwarf5_leak_count: 0,
            compressed_dwarf_sections: Vec::new(),
        };

        let mut canonical_tree_ids_by_arch = BTreeMap::new();
        canonical_tree_ids_by_arch.insert("x86_64-linux".to_owned(), tree_id.clone());
        canonical_tree_ids_by_arch.insert("aarch64-linux".to_owned(), tree_id.clone());
        let rmeta_canon = RmetaAbiAndCanonEvidence {
            crate_name: "kiln_adapter_mantle".to_owned(),
            abi_cutoff_digest_blake3: abi_digest,
            previous_frontier_digest_blake3: hex64('d'),
            current_frontier_digest_blake3: hex64('d'),
            local_hit: true,
            rlib_body_changed_count: 2,
            canonical_tree_ids_by_arch,
            canonicalized_formats: vec![
                "ar".to_owned(),
                "elf64-le".to_owned(),
                "gzip".to_owned(),
                "ustar-tar".to_owned(),
                "zip".to_owned(),
            ],
        };

        let quic = QuicDeltaSyncEvidence {
            alpn: HYPERSTORE_DELTA_ALPN.to_owned(),
            basis_from_store: true,
            concurrency: 4,
            single_flight_coalescing: true,
            ed25519_peer_auth: true,
            bao_verified: true,
            bao_root_blake3: hex64('e'),
            reused_chunks: 120,
            transferred_chunks: 4,
        };

        let eval_daemon = EvalDaemonBindingEvidence {
            catalog_lock_digest_blake3: hex64('f'),
            incremental_cache_enabled: true,
            prewarmed: true,
            cache_hit: true,
        };

        let tk_receipts = vec![
            HyperstoreTrustKernelReceipt {
                schema: HYPERSTORE_TRUST_KERNEL_SCHEMA.to_owned(),
                target: HyperstoreTrustKernelTarget::NobleNpkg,
                zero_posix: true,
                drv_id: drv_id.clone(),
                tree_id: tree_id.clone(),
                quorum_status: HYPERSTORE_QUORUM_STATUS_ATTESTED.to_owned(),
                quorum_receipt_digest_blake3: quorum_receipt.receipt_digest_blake3.clone(),
                delta_alpn: HYPERSTORE_DELTA_ALPN.to_owned(),
                artifact_package_digest_blake3: hex64('1'),
            },
            HyperstoreTrustKernelReceipt {
                schema: HYPERSTORE_TRUST_KERNEL_SCHEMA.to_owned(),
                target: HyperstoreTrustKernelTarget::SpaceWasmPack,
                zero_posix: true,
                drv_id: drv_id.clone(),
                tree_id: tree_id.clone(),
                quorum_status: HYPERSTORE_QUORUM_STATUS_ATTESTED.to_owned(),
                quorum_receipt_digest_blake3: quorum_receipt.receipt_digest_blake3.clone(),
                delta_alpn: HYPERSTORE_DELTA_ALPN.to_owned(),
                artifact_package_digest_blake3: hex64('2'),
            },
        ];

        let decision = evaluate_hyperstore_promotion_gate(
            &fixture.policy,
            &HyperstorePromotionGateInput {
                expected_drv_id: &drv_id,
                floating_tip_update: true,
                attestations: &[att_x86, att_arm],
                quorum_receipt: Some(&quorum_receipt),
                left_artifact_sample: None,
                right_artifact_sample: None,
                perturb_gate: Some(&perturb),
                rmeta_abi_and_canon: Some(&rmeta_canon),
                quic_delta_sync: Some(&quic),
                eval_daemon_binding: Some(&eval_daemon),
                trust_kernel_receipts: &tk_receipts,
            },
        );

        assert!(
            decision.admitted,
            "unexpected failures: {:?}",
            decision.failures
        );
        assert_eq!(decision.quorum_status, HYPERSTORE_QUORUM_STATUS_ATTESTED);
        assert_eq!(decision.agreed_tree_id.as_deref(), Some(tree_id.as_str()));
        assert!(decision.rmeta_local_hit);
        assert!(decision.cross_arch_canonical_parity);
        assert_eq!(
            decision.verified_trust_kernel_targets,
            vec![
                HyperstoreTrustKernelTarget::NobleNpkg,
                HyperstoreTrustKernelTarget::SpaceWasmPack,
            ]
        );
        assert!(is_canonical_blake3_hex(&decision.gate_digest_blake3));
        Ok(())
    }

    #[test]
    fn fails_closed_with_repro_diff_on_builder_divergence_and_rejects_bad_gates()
    -> Result<(), String> {
        let fixture = fleet_policy_and_keys();
        let drv_id = hex64('a');
        let tree_a = hex64('b');
        let tree_b = hex64('7');
        let abi_digest = hex64('c');

        let att_x86 = sign_att(
            &fixture.desktop,
            &drv_id,
            &tree_a,
            &abi_digest,
            "x86_64-linux",
        )
        .map_err(|err| err.to_string())?;
        let att_aspen = sign_att(
            &fixture.aspen3,
            &drv_id,
            &tree_b,
            &abi_digest,
            "x86_64-linux",
        )
        .map_err(|err| err.to_string())?;

        let decision = evaluate_hyperstore_promotion_gate(
            &fixture.policy,
            &HyperstorePromotionGateInput {
                expected_drv_id: &drv_id,
                floating_tip_update: true,
                attestations: &[att_x86, att_aspen],
                quorum_receipt: None,
                left_artifact_sample: Some(b"clean-binary-bytes"),
                right_artifact_sample: Some(b"leaked-/home/brittonr/src"),
                perturb_gate: None,
                rmeta_abi_and_canon: None,
                quic_delta_sync: None,
                eval_daemon_binding: None,
                trust_kernel_receipts: &[],
            },
        );

        assert!(!decision.admitted);
        assert_eq!(decision.quorum_status, HYPERSTORE_QUORUM_STATUS_DIVERGED);
        let diag = decision
            .repro_diff_diagnostic
            .as_ref()
            .ok_or_else(|| "missing repro_diff diagnostic".to_owned())?;
        assert_eq!(diag.primary_category, "path-leak");
        assert_eq!(diag.detected_ambient_paths, vec!["/home/"]);
        assert!(diag.first_diff_offset.is_some());
        assert!(
            decision
                .failures
                .iter()
                .any(|f| matches!(f, HyperstoreGateFailure::MissingPerturbGateEvidence))
        );
        assert!(
            decision
                .failures
                .iter()
                .any(|f| matches!(f, HyperstoreGateFailure::MissingQuicDeltaSyncEvidence))
        );
        assert!(decision.failures.iter().any(|f| matches!(
            f,
            HyperstoreGateFailure::MissingRequiredTrustKernelTarget { .. }
        )));
        Ok(())
    }

    // r[verify derive.w7.nostd_kernel]
    #[test]
    fn verifies_dual_boundary_nostd_trust_kernel_and_rejects_ambient_or_mismatched_bundles() {
        let drv_id = hex64('a');
        let tree_id = hex64('b');
        let quorum_digest = hex64('c');
        let source_digest = hex64('d');
        let npkg_digest = hex64('1');
        let wasm_digest = hex64('2');

        let noble_bundle = TrustKernelConsumptionBundle {
            receipt: HyperstoreTrustKernelReceipt {
                schema: HYPERSTORE_TRUST_KERNEL_SCHEMA.to_owned(),
                target: HyperstoreTrustKernelTarget::NobleNpkg,
                zero_posix: true,
                drv_id: drv_id.clone(),
                tree_id: tree_id.clone(),
                quorum_status: HYPERSTORE_QUORUM_STATUS_ATTESTED.to_owned(),
                quorum_receipt_digest_blake3: quorum_digest.clone(),
                delta_alpn: HYPERSTORE_DELTA_ALPN.to_owned(),
                artifact_package_digest_blake3: npkg_digest.clone(),
            },
            boundary: TrustKernelPackagingBoundary::NobleNpkg {
                pinned_npkg_ref: format!("b3:{npkg_digest}"),
                spec_manifest_v2_digest: hex64('3'),
                lms_hss_signature_digest: hex64('4'),
            },
            no_std_verified: true,
            ambient_inputs_rejected: true,
            trust_kernel_source_digest_blake3: source_digest.clone(),
            included_crates: REQUIRED_NOSTD_TRUST_KERNEL_CRATES
                .iter()
                .map(|c| (*c).to_owned())
                .collect(),
        };

        let spacewasm_bundle = TrustKernelConsumptionBundle {
            receipt: HyperstoreTrustKernelReceipt {
                schema: HYPERSTORE_TRUST_KERNEL_SCHEMA.to_owned(),
                target: HyperstoreTrustKernelTarget::SpaceWasmPack,
                zero_posix: true,
                drv_id: drv_id.clone(),
                tree_id: tree_id.clone(),
                quorum_status: HYPERSTORE_QUORUM_STATUS_ATTESTED.to_owned(),
                quorum_receipt_digest_blake3: quorum_digest.clone(),
                delta_alpn: HYPERSTORE_DELTA_ALPN.to_owned(),
                artifact_package_digest_blake3: wasm_digest.clone(),
            },
            boundary: TrustKernelPackagingBoundary::SpaceWasmPack {
                pinned_wasm_pack_ref: format!("b3:{wasm_digest}"),
                abi_bundle_interface: SPACEWASM_MOLTEN_ABI_BUNDLE.to_owned(),
                declared_host_imports: Vec::new(),
                zero_syscall_enforced: true,
            },
            no_std_verified: true,
            ambient_inputs_rejected: true,
            trust_kernel_source_digest_blake3: source_digest,
            included_crates: REQUIRED_NOSTD_TRUST_KERNEL_CRATES
                .iter()
                .map(|c| (*c).to_owned())
                .collect(),
        };

        let ok = verify_nostd_trust_kernel_consumption(
            &drv_id,
            &tree_id,
            &quorum_digest,
            &[noble_bundle.clone(), spacewasm_bundle.clone()],
        );
        assert!(ok.verified, "unexpected failures: {:?}", ok.failures);
        assert_eq!(
            ok.verified_targets,
            vec![
                HyperstoreTrustKernelTarget::NobleNpkg,
                HyperstoreTrustKernelTarget::SpaceWasmPack,
            ]
        );
        assert!(is_canonical_blake3_hex(&ok.consumption_digest_blake3));

        // Negative 1: ambient/unpinned WASM pack ref + host import fails closed.
        let mut ambient_wasm = spacewasm_bundle.clone();
        ambient_wasm.boundary = TrustKernelPackagingBoundary::SpaceWasmPack {
            pinned_wasm_pack_ref: "/usr/local/bin/mantle-kernel.wasm".to_owned(),
            abi_bundle_interface: SPACEWASM_MOLTEN_ABI_BUNDLE.to_owned(),
            declared_host_imports: vec!["wasi:io/streams@0.2.0".to_owned()],
            zero_syscall_enforced: true,
        };
        let bad_ambient = verify_nostd_trust_kernel_consumption(
            &drv_id,
            &tree_id,
            &quorum_digest,
            &[noble_bundle.clone(), ambient_wasm],
        );
        assert!(!bad_ambient.verified);
        assert!(bad_ambient.failures.len() >= 2);

        // Negative 2: missing required #![no_std] crate (`mantle-store-contract`) fails closed.
        let mut missing_crate = noble_bundle.clone();
        missing_crate
            .included_crates
            .retain(|c| c != "mantle-store-contract");
        let bad_crate = verify_nostd_trust_kernel_consumption(
            &drv_id,
            &tree_id,
            &quorum_digest,
            &[missing_crate, spacewasm_bundle.clone()],
        );
        assert!(!bad_crate.verified);

        // Negative 3: Noble .npkg and SpaceWasm pack built from different source digests fails closed.
        let mut diverged_source = spacewasm_bundle;
        diverged_source.trust_kernel_source_digest_blake3 = hex64('9');
        let bad_source = verify_nostd_trust_kernel_consumption(
            &drv_id,
            &tree_id,
            &quorum_digest,
            &[noble_bundle.clone(), diverged_source],
        );
        assert!(!bad_source.verified);

        // Negative 4: missing SpaceWasm target fails closed.
        let missing_target = verify_nostd_trust_kernel_consumption(
            &drv_id,
            &tree_id,
            &quorum_digest,
            &[noble_bundle],
        );
        assert!(!missing_target.verified);
        assert!(missing_target.failures.iter().any(|f| matches!(
            f,
            HyperstoreGateFailure::MissingRequiredTrustKernelTarget {
                target: HyperstoreTrustKernelTarget::SpaceWasmPack
            }
        )));
    }
}
