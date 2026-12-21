//! Wire contracts and pure fail-closed validation for Derive-the-World Wave 5
//! (`derive-world-cairn-governance`) Formal Specification & Proof-Carrying
//! Governance Fabric.
//!
//! Defines canonical versioned wire contracts, deterministic BLAKE3 attestation
//! digests, and pure fail-closed validators for:
//! - `RevisionEvidenceTransferV1` (`cairn.revision-evidence-transfer.v1`)
//! - `ConcurrentFootprintVerdictV1` (`cairn.concurrent-footprint-verdict.v1`)
//! - `ConsistencyRefinementVerdictV1` (`cairn.consistency-refinement-verdict.v1`)
//! - `ScopedClaimArchivePackV1` (`cairn.scoped-claim-archive-pack.v1`)
//! - `AnnotationDriftVerdictV1` (`cairn.annotation-drift-verdict.v1`)
//! - `PinnedWasmCairnPackV1` (`cairn.pinned-wasm-cairn-pack.v1`)
//! - `FloatingCairnSyncTipV1` (`cairn.floating-cairn-sync-tip.v1`)
//!
//! Performs no filesystem, process, environment, network, or clock access.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::primitive::BLAKE3_PREFIX;
use crate::recipe_verification::is_canonical_blake3_hex;

/// Schema version for qualified cross-revision evidence transfer verdicts.
pub const REVISION_EVIDENCE_TRANSFER_SCHEMA_V1: &str = "cairn.revision-evidence-transfer.v1";

/// Schema version for concurrent-footprint non-interference verdicts.
pub const CONCURRENT_FOOTPRINT_VERDICT_SCHEMA_V1: &str = "cairn.concurrent-footprint-verdict.v1";

/// Schema version for floating consistency + typed refinement proof verdicts.
pub const CONSISTENCY_REFINEMENT_VERDICT_SCHEMA_V1: &str =
    "cairn.consistency-refinement-verdict.v1";

/// Schema version for zero-bloat Iroh-CAS lossless `scoped-claim` archive packs.
pub const SCOPED_CLAIM_ARCHIVE_PACK_SCHEMA_V1: &str = "cairn.scoped-claim-archive-pack.v1";

/// Schema version for AST-migrating `.qual` annotation drift verdicts.
pub const ANNOTATION_DRIFT_VERDICT_SCHEMA_V1: &str = "cairn.annotation-drift-verdict.v1";

/// Schema version for repo-pinned WASM Cairn Operation Pack descriptors.
pub const PINNED_WASM_CAIRN_PACK_SCHEMA_V1: &str = "cairn.pinned-wasm-cairn-pack.v1";

/// Schema version for commutative floating-tip `cairn sync` derivations.
pub const FLOATING_CAIRN_SYNC_TIP_SCHEMA_V1: &str = "cairn.floating-cairn-sync-tip.v1";

/// Required canonical Lattice WASM Operation Pack WIT interface for pinned Cairn packs.
pub const WASM_CAIRN_INTERFACE_V1: &str = "lattice:operation-pack/operation@1.0.0";

/// Required lossless archive compaction profile for Iroh-CAS `scoped-claim` packs.
pub const SCOPED_CLAIM_LOSSLESS_PROFILE_V1: &str = "lossless-pack";

/// Required schema tag for archived `scoped-claim` entries.
pub const SCOPED_CLAIM_ENTRY_SCHEMA_V1: &str = "cairn.scoped-claim.v1";

/// Canonical `ANNOTATION_DRIFT` gate flag emitted when no open `.qual` span drifted semantically.
pub const ANNOTATION_DRIFT_FLAG_CLEAN: &str = "ANNOTATION_DRIFT=CLEAN";

/// Canonical `ANNOTATION_DRIFT` gate flag emitted when an open `.qual` concern/decision drifted.
pub const ANNOTATION_DRIFT_FLAG_VETO: &str = "ANNOTATION_DRIFT=DRIFT_VETO";

/// Mandatory floating consistency-analysis query names.
pub const MANDATORY_CONSISTENCY_QUERIES: [&str; 4] = [
    "assumptions_satisfiable",
    "activation_reachable",
    "guarantees_compatible",
    "guarantee_constraining",
];

/// Domain-separation prefix for `RevisionEvidenceTransferV1` attestations.
pub const REVISION_EVIDENCE_TRANSFER_ATTESTATION_DOMAIN_V1: &str =
    "cairn.revision-evidence-transfer.attestation.v1";

/// Domain-separation prefix for `ConcurrentFootprintVerdictV1` digests.
pub const CONCURRENT_FOOTPRINT_VERDICT_DOMAIN_V1: &str =
    "cairn.concurrent-footprint-verdict.digest.v1";

/// Domain-separation prefix for `ConsistencyRefinementVerdictV1` digests.
pub const CONSISTENCY_REFINEMENT_VERDICT_DOMAIN_V1: &str =
    "cairn.consistency-refinement-verdict.digest.v1";

/// Domain-separation prefix for `ScopedClaimArchivePackV1` root digests.
pub const SCOPED_CLAIM_ARCHIVE_PACK_DOMAIN_V1: &str = "cairn.scoped-claim-archive-pack.root.v1";

/// Domain-separation prefix for `AnnotationDriftVerdictV1` digests.
pub const ANNOTATION_DRIFT_VERDICT_DOMAIN_V1: &str = "cairn.annotation-drift-verdict.digest.v1";

/// Domain-separation prefix for `FloatingCairnSyncTipV1` digests.
pub const FLOATING_CAIRN_SYNC_TIP_DOMAIN_V1: &str = "cairn.floating-cairn-sync-tip.digest.v1";

const ASCII_CONTROL_END_EXCLUSIVE: u8 = 32;
const ASCII_DELETE: u8 = 127;

/// Returns `true` iff `value` is a canonical `b3:<64 lowercase hex>` pinned BLAKE3 reference.
#[must_use]
pub fn is_pinned_blake3_ref(value: &str) -> bool {
    value
        .strip_prefix(BLAKE3_PREFIX)
        .is_some_and(is_canonical_blake3_hex)
}

/// Outcome of qualified cross-revision evidence transfer.
// r[impl derive.cairn_gov.evidence_transfer]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTransferDecision {
    /// Observable-preserving qualified rebase transferred receipts onto `rebased_tree_id`.
    Transferred,
    /// Semantic or unqualified rebase failed closed and invalidated stale receipts.
    Invalidated,
}

impl EvidenceTransferDecision {
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: closed-schema transfer decision requires explicit wire spelling."
        )
    )]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Transferred => "transferred",
            Self::Invalidated => "invalidated",
        }
    }
}

/// Verification receipt class eligible for qualified cross-revision transfer.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TransferredReceiptKind {
    Octet,
    Test,
    NobleProof,
}

impl TransferredReceiptKind {
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: closed-schema receipt kind requires explicit wire spelling."
        )
    )]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Octet => "octet",
            Self::Test => "test",
            Self::NobleProof => "noble_proof",
        }
    }
}

/// Canonical reference to a verification receipt bound to a revision transfer decision.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct TransferredReceiptRef {
    pub kind: TransferredReceiptKind,
    pub check_id: String,
    pub receipt_digest: String,
}

/// Canonical `cairn.revision-evidence-transfer.v1` wire contract.
// r[impl derive.cairn_gov.evidence_transfer]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionEvidenceTransferV1 {
    pub schema_version: String,
    pub source_tree_id: String,
    pub rebased_tree_id: String,
    pub qualification_rule: String,
    pub wasm_pack_digest: String,
    pub observable_preserving: bool,
    pub decision: EvidenceTransferDecision,
    pub transferred_receipts: Vec<TransferredReceiptRef>,
    pub invalidated_receipts: Vec<TransferredReceiptRef>,
    pub reason: String,
    pub attestation_digest: String,
}

/// Deterministic Replay-Train ordering edge emitted on concurrent-change semantic invalidation.
// r[impl derive.cairn_gov.non_interference]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct ReplayTrainOrderingEdgeV1 {
    pub before_change_id: String,
    pub after_change_id: String,
    pub invalidated_interface: String,
    pub reason: String,
}

/// Canonical `cairn.concurrent-footprint-verdict.v1` wire verdict.
// r[impl derive.cairn_gov.non_interference]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConcurrentFootprintVerdictV1 {
    /// Concurrent changes are semantically non-interfering and may dispatch in parallel.
    NonInterfering {
        schema_version: String,
        evaluated_changes: Vec<String>,
        verdict_digest: String,
    },
    /// At least one change invalidates another's interface assumption; Replay-Train ordering required.
    SemanticInvalidation {
        schema_version: String,
        evaluated_changes: Vec<String>,
        insert_replay_edges: Vec<ReplayTrainOrderingEdgeV1>,
        verdict_digest: String,
    },
}

/// Single floating consistency-analysis query outcome.
// r[impl derive.cairn_gov.floating_consistency]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct ConsistencyQueryResultV1 {
    pub query: String,
    pub status: String,
}

/// Registered proof checker admitted for typed refinement verification.
// r[impl derive.cairn_gov.typed_refinement]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum ProofCheckerKindV1 {
    NobleLean4TripleKernel,
    OnixEgglog,
}

impl ProofCheckerKindV1 {
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: closed-schema proof checker requires explicit wire spelling."
        )
    )]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NobleLean4TripleKernel => "noble_lean4_triple_kernel",
            Self::OnixEgglog => "onix_egglog",
        }
    }
}

/// Proof-carrying typed refinement dependency binding.
// r[impl derive.cairn_gov.typed_refinement]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct RefinementProofBindingV1 {
    pub edge_id: String,
    pub relation: String,
    pub proof_checker: ProofCheckerKindV1,
    pub obligation_digest: String,
    pub proof_receipt_digest: String,
    pub verified: bool,
}

/// Canonical `cairn.consistency-refinement-verdict.v1` wire verdict.
// r[impl derive.cairn_gov.floating_consistency]
// r[impl derive.cairn_gov.typed_refinement]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsistencyRefinementVerdictV1 {
    pub schema_version: String,
    pub spec_tree_digest: String,
    pub consistency_passed: bool,
    pub query_results: Vec<ConsistencyQueryResultV1>,
    pub refinement_bindings: Vec<RefinementProofBindingV1>,
    pub all_obligations_verified: bool,
    pub admitted: bool,
    pub blocking_reasons: Vec<String>,
    pub verdict_digest: String,
}

/// Deduplicated BLAKE3 chunk descriptor backed by Iroh CAS.
// r[impl derive.cairn_gov.iroh_archive]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct ArchiveChunkRefV1 {
    pub chunk_digest: String,
    pub byte_length: u64,
    pub iroh_blob_ref: String,
}

/// Archived deductive `cairn.scoped-claim.v1` entry in a lossless archive pack.
// r[impl derive.cairn_gov.iroh_archive]
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct ArchivedScopedClaimEntryV1 {
    pub claim_id: String,
    pub claim_schema: String,
    pub receipt_digest: String,
    pub chunk_digests: Vec<String>,
    pub payload_digest: String,
    pub payload_bytes: u64,
}

/// Canonical `cairn.scoped-claim-archive-pack.v1` lossless Iroh-CAS archive manifest.
// r[impl derive.cairn_gov.iroh_archive]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopedClaimArchivePackV1 {
    pub schema_version: String,
    pub profile: String,
    pub change_id: String,
    pub entries: Vec<ArchivedScopedClaimEntryV1>,
    pub dedup_chunks: Vec<ArchiveChunkRefV1>,
    pub uncompressed_bytes: u64,
    pub deduplicated_bytes: u64,
    pub pack_root_digest: String,
}

/// Gate verdict status for AST-migrating `.qual` annotation drift detection.
// r[impl derive.cairn_gov.annotation_veto]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationDriftStatus {
    /// Mechanical span migration preserved all open `.qual` concern/decision AST digests.
    Clean,
    /// Semantic edit touched an open `.qual` concern/decision span; overrides `verified_derived`.
    DriftVeto,
}

impl AnnotationDriftStatus {
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: closed-schema annotation drift status requires explicit wire spelling."
        )
    )]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clean => "clean",
            Self::DriftVeto => "drift_veto",
        }
    }

    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: closed-schema annotation drift status requires explicit gate flag."
        )
    )]
    #[must_use]
    pub const fn as_gate_flag(self) -> &'static str {
        match self {
            Self::Clean => ANNOTATION_DRIFT_FLAG_CLEAN,
            Self::DriftVeto => ANNOTATION_DRIFT_FLAG_VETO,
        }
    }
}

/// Ambient `.qual` annotation category.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum QualAnnotationKindV1 {
    Concern,
    Decision,
    Note,
}

impl QualAnnotationKindV1 {
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: closed-schema annotation kind requires explicit wire spelling."
        )
    )]
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Concern => "concern",
            Self::Decision => "decision",
            Self::Note => "note",
        }
    }

    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            fragile_exhaustive_enum_match,
            reason = "Cairn gate-contract owner: veto eligibility is exhaustive over closed annotation kinds."
        )
    )]
    #[must_use]
    pub const fn vetoes_approval_bypass(self) -> bool {
        match self {
            Self::Concern | Self::Decision => true,
            Self::Note => false,
        }
    }
}

/// Migrated span observation for a single `.qual` annotation.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(deny_unknown_fields)]
pub struct QualSpanDriftEntryV1 {
    pub annotation_id: String,
    pub kind: QualAnnotationKindV1,
    pub file_path: String,
    pub original_byte_start: u64,
    pub original_byte_end: u64,
    pub migrated_byte_start: u64,
    pub migrated_byte_end: u64,
    pub semantic_content_changed: bool,
    pub open: bool,
}

/// Canonical `cairn.annotation-drift-verdict.v1` wire verdict.
// r[impl derive.cairn_gov.annotation_veto]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotationDriftVerdictV1 {
    pub schema_version: String,
    pub candidate_tree_id: String,
    pub status: AnnotationDriftStatus,
    pub approval_bypass_allowed: bool,
    pub vetoing_annotation_ids: Vec<String>,
    pub migrated_annotations: Vec<QualSpanDriftEntryV1>,
    pub verdict_digest: String,
}

/// Execution source for Cairn governance invocations.
// r[impl derive.cairn_gov.wasm_cairn]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CairnInvocationSourceV1 {
    /// Repo-pinned content-addressed `b3:<64 hex>` WASM Operation Pack.
    PinnedWasmPack,
    /// Unpinned ambient `$PATH` `cairn` binary (strictly forbidden).
    AmbientPathBinary,
}

/// Canonical `cairn.pinned-wasm-cairn-pack.v1` repo-pinned WASM pack identity.
// r[impl derive.cairn_gov.wasm_cairn]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedWasmCairnPackV1 {
    pub schema_version: String,
    pub repo_id: String,
    pub pack_digest: String,
    pub interface_id: String,
    pub invocation_source: CairnInvocationSourceV1,
    pub policy_schema_digest: String,
    pub allow_ambient_fallback: bool,
}

/// Canonical `cairn.floating-cairn-sync-tip.v1` commutative floating-tip spec derivation digest.
// r[impl derive.cairn_gov.floating_sync]
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingCairnSyncTipV1 {
    pub schema_version: String,
    pub base_specs_digest: String,
    pub archived_change_ids: Vec<String>,
    pub early_cutoff_reused: bool,
    pub accepted_specs_digest: String,
    pub tip_digest: String,
}

/// Fail-closed validation errors for Wave 5 Cairn Governance Fabric wire contracts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernanceFabricContractError {
    UnsupportedSchema {
        expected: &'static str,
        found: String,
    },
    InvalidDigest {
        field: &'static str,
    },
    InvalidPinnedPackRef {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
    },
    InvalidPolicyInvariant {
        detail: &'static str,
    },
    DuplicateEntry {
        field: &'static str,
    },
    NonCanonicalOrder {
        field: &'static str,
    },
    MissingChunkReference {
        chunk_digest: String,
    },
    UnreferencedChunk {
        chunk_digest: String,
    },
    ByteAccountingOverflow {
        field: &'static str,
    },
    ByteAccountingMismatch {
        field: &'static str,
        expected: u64,
        actual: u64,
    },
    AmbientCairnInvocationForbidden,
    UnsupportedWasmInterface {
        found: String,
    },
    DigestMismatch {
        field: &'static str,
        expected: String,
        actual: String,
    },
}

impl core::fmt::Display for GovernanceFabricContractError {
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            missing_const_fn,
            reason = "Cairn gate-contract owner: core::fmt::Display requires a non-const trait method."
        )
    )]
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnsupportedSchema { expected, found } => {
                write!(formatter, "unsupported schema: expected `{expected}`, found `{found}`")
            }
            Self::InvalidDigest { field } => {
                write!(
                    formatter,
                    "field `{field}` is not a canonical 64-hex lowercase BLAKE3 digest"
                )
            }
            Self::InvalidPinnedPackRef { field } => {
                write!(
                    formatter,
                    "field `{field}` is not a canonical `b3:<64 lowercase hex>` pinned pack reference"
                )
            }
            Self::InvalidIdentifier { field } => {
                write!(formatter, "field `{field}` is empty or contains disallowed control bytes")
            }
            Self::InvalidPolicyInvariant { detail } => {
                write!(formatter, "governance fabric policy invariant violated: {detail}")
            }
            Self::DuplicateEntry { field } => {
                write!(formatter, "duplicate entry found in `{field}`")
            }
            Self::NonCanonicalOrder { field } => {
                write!(formatter, "entries in `{field}` are not in canonical sorted order")
            }
            Self::MissingChunkReference { chunk_digest } => {
                write!(
                    formatter,
                    "archived scoped-claim references missing chunk digest `{chunk_digest}`"
                )
            }
            Self::UnreferencedChunk { chunk_digest } => {
                write!(
                    formatter,
                    "scoped-claim archive pack contains unreferenced chunk digest `{chunk_digest}`"
                )
            }
            Self::ByteAccountingOverflow { field } => {
                write!(formatter, "byte accounting overflow while summing `{field}`")
            }
            Self::ByteAccountingMismatch {
                field,
                expected,
                actual,
            } => {
                write!(
                    formatter,
                    "byte accounting mismatch for `{field}`: expected {expected}, found {actual}"
                )
            }
            Self::AmbientCairnInvocationForbidden => formatter.write_str(
                "ambient `$PATH` cairn binary invocation or fallback is strictly forbidden; use a pinned `b3:<64 hex>` WASM pack",
            ),
            Self::UnsupportedWasmInterface { found } => {
                write!(
                    formatter,
                    "unsupported WASM cairn interface `{found}`; expected `{WASM_CAIRN_INTERFACE_V1}`"
                )
            }
            Self::DigestMismatch {
                field,
                expected,
                actual,
            } => {
                write!(
                    formatter,
                    "digest mismatch for `{field}`: expected `{expected}`, found `{actual}`"
                )
            }
        }
    }
}

/// Computes the canonical BLAKE3 attestation digest for [`RevisionEvidenceTransferV1`].
#[must_use]
pub fn compute_revision_evidence_transfer_attestation(
    verdict: &RevisionEvidenceTransferV1,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(
        &mut hasher,
        REVISION_EVIDENCE_TRANSFER_ATTESTATION_DOMAIN_V1,
    );
    update_str(&mut hasher, &verdict.schema_version);
    update_str(&mut hasher, &verdict.source_tree_id);
    update_str(&mut hasher, &verdict.rebased_tree_id);
    update_str(&mut hasher, &verdict.qualification_rule);
    update_str(&mut hasher, &verdict.wasm_pack_digest);
    hasher.update(&[u8::from(verdict.observable_preserving)]);
    update_str(&mut hasher, verdict.decision.as_str());

    update_len(&mut hasher, verdict.transferred_receipts.len());
    for receipt in &verdict.transferred_receipts {
        update_str(&mut hasher, receipt.kind.as_str());
        update_str(&mut hasher, &receipt.check_id);
        update_str(&mut hasher, &receipt.receipt_digest);
    }

    update_len(&mut hasher, verdict.invalidated_receipts.len());
    for receipt in &verdict.invalidated_receipts {
        update_str(&mut hasher, receipt.kind.as_str());
        update_str(&mut hasher, &receipt.check_id);
        update_str(&mut hasher, &receipt.receipt_digest);
    }

    update_str(&mut hasher, &verdict.reason);
    String::from(hasher.finalize().to_hex().as_str())
}

/// Performs structural and attestation validation of [`RevisionEvidenceTransferV1`] only.
///
/// # Security
///
/// This deprecated helper performs structural and digest validation ONLY and does **not**
/// verify that `verdict.qualification_rule` belongs to a caller-supplied trusted policy set.
/// Use [`validate_revision_evidence_transfer_with_policy`] whenever enforcing admission
/// or trust boundaries.
// r[impl derive.cairn_gov.evidence_transfer]
#[deprecated(
    note = "use validate_revision_evidence_transfer_with_policy with caller-supplied trusted policy rules"
)]
pub fn validate_revision_evidence_transfer(
    verdict: &RevisionEvidenceTransferV1,
) -> Result<(), GovernanceFabricContractError> {
    validate_revision_evidence_transfer_structural(verdict)
}

fn validate_revision_evidence_transfer_structural(
    verdict: &RevisionEvidenceTransferV1,
) -> Result<(), GovernanceFabricContractError> {
    require_schema(
        &verdict.schema_version,
        REVISION_EVIDENCE_TRANSFER_SCHEMA_V1,
    )?;
    require_hex64("source_tree_id", &verdict.source_tree_id)?;
    require_hex64("rebased_tree_id", &verdict.rebased_tree_id)?;
    require_hex64("attestation_digest", &verdict.attestation_digest)?;
    if !verdict.wasm_pack_digest.is_empty()
        || verdict.decision == EvidenceTransferDecision::Transferred
    {
        require_pinned_ref("wasm_pack_digest", &verdict.wasm_pack_digest)?;
    }

    let mut seen_receipts = BTreeSet::new();
    for receipt in &verdict.transferred_receipts {
        require_non_empty_text("transferred_receipts.check_id", &receipt.check_id)?;
        require_hex64(
            "transferred_receipts.receipt_digest",
            &receipt.receipt_digest,
        )?;
        if !seen_receipts.insert((receipt.kind, &receipt.check_id, &receipt.receipt_digest)) {
            return Err(GovernanceFabricContractError::DuplicateEntry {
                field: "transferred_receipts",
            });
        }
    }
    for receipt in &verdict.invalidated_receipts {
        require_non_empty_text("invalidated_receipts.check_id", &receipt.check_id)?;
        require_hex64(
            "invalidated_receipts.receipt_digest",
            &receipt.receipt_digest,
        )?;
        if !seen_receipts.insert((receipt.kind, &receipt.check_id, &receipt.receipt_digest)) {
            return Err(GovernanceFabricContractError::DuplicateEntry {
                field: "invalidated_receipts",
            });
        }
    }

    match verdict.decision {
        EvidenceTransferDecision::Transferred => {
            if !verdict.observable_preserving {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "transferred decision requires observable_preserving == true",
                });
            }
            require_non_empty_text("qualification_rule", &verdict.qualification_rule)?;
            if verdict.transferred_receipts.is_empty() {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "transferred decision must carry at least one transferred receipt",
                });
            }
            if !verdict.invalidated_receipts.is_empty() {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "transferred decision must not contain invalidated receipts",
                });
            }
        }
        EvidenceTransferDecision::Invalidated => {
            if !verdict.transferred_receipts.is_empty() {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "invalidated decision must not transfer any receipts",
                });
            }
            require_non_empty_text("reason", &verdict.reason)?;
        }
    }

    let expected = compute_revision_evidence_transfer_attestation(verdict);
    if verdict.attestation_digest != expected {
        return Err(GovernanceFabricContractError::DigestMismatch {
            field: "attestation_digest",
            expected,
            actual: verdict.attestation_digest.clone(),
        });
    }
    Ok(())
}

/// Validates [`RevisionEvidenceTransferV1`] against a caller-supplied trusted policy set
/// of admitted qualification rules (preventing untrusted inputs from self-admitting rules).
// r[impl derive.cairn_gov.evidence_transfer]
pub fn validate_revision_evidence_transfer_with_policy(
    verdict: &RevisionEvidenceTransferV1,
    trusted_policy_rules: &BTreeSet<String>,
) -> Result<(), GovernanceFabricContractError> {
    validate_revision_evidence_transfer_structural(verdict)?;
    if verdict.decision == EvidenceTransferDecision::Transferred {
        if !trusted_policy_rules.contains(&verdict.qualification_rule) {
            return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "transferred qualification_rule is not admitted by trusted policy",
            });
        }
        require_pinned_ref("wasm_pack_digest", &verdict.wasm_pack_digest)?;
    }
    Ok(())
}

/// Computes the canonical BLAKE3 verdict digest for [`ConcurrentFootprintVerdictV1`].
#[must_use]
pub fn compute_concurrent_footprint_verdict_digest(
    verdict: &ConcurrentFootprintVerdictV1,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, CONCURRENT_FOOTPRINT_VERDICT_DOMAIN_V1);
    match verdict {
        ConcurrentFootprintVerdictV1::NonInterfering {
            schema_version,
            evaluated_changes,
            ..
        } => {
            update_str(&mut hasher, schema_version);
            update_str(&mut hasher, "non_interfering");
            update_len(&mut hasher, evaluated_changes.len());
            for change in evaluated_changes {
                update_str(&mut hasher, change);
            }
            update_len(&mut hasher, 0);
        }
        ConcurrentFootprintVerdictV1::SemanticInvalidation {
            schema_version,
            evaluated_changes,
            insert_replay_edges,
            ..
        } => {
            update_str(&mut hasher, schema_version);
            update_str(&mut hasher, "semantic_invalidation");
            update_len(&mut hasher, evaluated_changes.len());
            for change in evaluated_changes {
                update_str(&mut hasher, change);
            }
            update_len(&mut hasher, insert_replay_edges.len());
            for edge in insert_replay_edges {
                update_str(&mut hasher, &edge.before_change_id);
                update_str(&mut hasher, &edge.after_change_id);
                update_str(&mut hasher, &edge.invalidated_interface);
                update_str(&mut hasher, &edge.reason);
            }
        }
    }
    String::from(hasher.finalize().to_hex().as_str())
}

/// Validates [`ConcurrentFootprintVerdictV1`] fail-closed.
// r[impl derive.cairn_gov.non_interference]
pub fn validate_concurrent_footprint_verdict(
    verdict: &ConcurrentFootprintVerdictV1,
) -> Result<(), GovernanceFabricContractError> {
    let (schema_version, evaluated_changes, edges, verdict_digest) = match verdict {
        ConcurrentFootprintVerdictV1::NonInterfering {
            schema_version,
            evaluated_changes,
            verdict_digest,
        } => (schema_version, evaluated_changes, None, verdict_digest),
        ConcurrentFootprintVerdictV1::SemanticInvalidation {
            schema_version,
            evaluated_changes,
            insert_replay_edges,
            verdict_digest,
        } => (
            schema_version,
            evaluated_changes,
            Some(insert_replay_edges.as_slice()),
            verdict_digest,
        ),
    };

    require_schema(schema_version, CONCURRENT_FOOTPRINT_VERDICT_SCHEMA_V1)?;
    require_hex64("verdict_digest", verdict_digest)?;
    if evaluated_changes.is_empty() {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "evaluated_changes must not be empty",
        });
    }
    validate_strictly_sorted_unique_ids("evaluated_changes", evaluated_changes)?;

    if let Some(replay_edges) = edges {
        if replay_edges.is_empty() {
            return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "semantic_invalidation must emit at least one replay ordering edge",
            });
        }
        let known: BTreeSet<&str> = evaluated_changes.iter().map(String::as_str).collect();
        let mut prev_key: Option<(&str, &str, &str)> = None;
        for edge in replay_edges {
            require_non_empty_text(
                "insert_replay_edges.before_change_id",
                &edge.before_change_id,
            )?;
            require_non_empty_text("insert_replay_edges.after_change_id", &edge.after_change_id)?;
            require_non_empty_text(
                "insert_replay_edges.invalidated_interface",
                &edge.invalidated_interface,
            )?;
            require_non_empty_text("insert_replay_edges.reason", &edge.reason)?;
            if edge.before_change_id == edge.after_change_id {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "replay ordering edge cannot form a self-loop",
                });
            }
            if !known.contains(edge.before_change_id.as_str())
                || !known.contains(edge.after_change_id.as_str())
            {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "replay ordering edge references unknown change id",
                });
            }
            let key = (
                edge.before_change_id.as_str(),
                edge.after_change_id.as_str(),
                edge.invalidated_interface.as_str(),
            );
            if let Some(prev) = prev_key {
                if key == prev {
                    return Err(GovernanceFabricContractError::DuplicateEntry {
                        field: "insert_replay_edges",
                    });
                }
                if key < prev {
                    return Err(GovernanceFabricContractError::NonCanonicalOrder {
                        field: "insert_replay_edges",
                    });
                }
            }
            prev_key = Some(key);
        }
    }

    let expected = compute_concurrent_footprint_verdict_digest(verdict);
    if verdict_digest != &expected {
        return Err(GovernanceFabricContractError::DigestMismatch {
            field: "verdict_digest",
            expected,
            actual: verdict_digest.clone(),
        });
    }
    Ok(())
}

/// Computes the canonical BLAKE3 verdict digest for [`ConsistencyRefinementVerdictV1`].
#[must_use]
pub fn compute_consistency_refinement_verdict_digest(
    verdict: &ConsistencyRefinementVerdictV1,
) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, CONSISTENCY_REFINEMENT_VERDICT_DOMAIN_V1);
    update_str(&mut hasher, &verdict.schema_version);
    update_str(&mut hasher, &verdict.spec_tree_digest);
    hasher.update(&[u8::from(verdict.consistency_passed)]);

    update_len(&mut hasher, verdict.query_results.len());
    for qr in &verdict.query_results {
        update_str(&mut hasher, &qr.query);
        update_str(&mut hasher, &qr.status);
    }

    update_len(&mut hasher, verdict.refinement_bindings.len());
    for binding in &verdict.refinement_bindings {
        update_str(&mut hasher, &binding.edge_id);
        update_str(&mut hasher, &binding.relation);
        update_str(&mut hasher, binding.proof_checker.as_str());
        update_str(&mut hasher, &binding.obligation_digest);
        update_str(&mut hasher, &binding.proof_receipt_digest);
        hasher.update(&[u8::from(binding.verified)]);
    }

    hasher.update(&[u8::from(verdict.all_obligations_verified)]);
    hasher.update(&[u8::from(verdict.admitted)]);
    update_len(&mut hasher, verdict.blocking_reasons.len());
    for reason in &verdict.blocking_reasons {
        update_str(&mut hasher, reason);
    }

    String::from(hasher.finalize().to_hex().as_str())
}

/// Validates [`ConsistencyRefinementVerdictV1`] fail-closed.
// r[impl derive.cairn_gov.floating_consistency]
// r[impl derive.cairn_gov.typed_refinement]
pub fn validate_consistency_refinement_verdict(
    verdict: &ConsistencyRefinementVerdictV1,
) -> Result<(), GovernanceFabricContractError> {
    require_schema(
        &verdict.schema_version,
        CONSISTENCY_REFINEMENT_VERDICT_SCHEMA_V1,
    )?;
    require_hex64("spec_tree_digest", &verdict.spec_tree_digest)?;
    require_hex64("verdict_digest", &verdict.verdict_digest)?;

    let mut seen_queries = BTreeMap::new();
    for qr in &verdict.query_results {
        require_non_empty_text("query_results.query", &qr.query)?;
        require_non_empty_text("query_results.status", &qr.status)?;
        if seen_queries
            .insert(qr.query.as_str(), qr.status.as_str())
            .is_some()
        {
            return Err(GovernanceFabricContractError::DuplicateEntry {
                field: "query_results",
            });
        }
    }

    let mut seen_edges = BTreeSet::new();
    let mut every_binding_verified = !verdict.refinement_bindings.is_empty();
    for binding in &verdict.refinement_bindings {
        require_non_empty_text("refinement_bindings.edge_id", &binding.edge_id)?;
        require_non_empty_text("refinement_bindings.relation", &binding.relation)?;
        require_hex64(
            "refinement_bindings.obligation_digest",
            &binding.obligation_digest,
        )?;
        if binding.verified || !binding.proof_receipt_digest.is_empty() {
            require_hex64(
                "refinement_bindings.proof_receipt_digest",
                &binding.proof_receipt_digest,
            )?;
        }
        if !seen_edges.insert(binding.edge_id.as_str()) {
            return Err(GovernanceFabricContractError::DuplicateEntry {
                field: "refinement_bindings",
            });
        }
        if !binding.verified {
            every_binding_verified = false;
        }
    }

    let all_mandatory_consistent = MANDATORY_CONSISTENCY_QUERIES
        .iter()
        .all(|query| seen_queries.get(query) == Some(&"consistent"));
    let all_queries_consistent = seen_queries.values().all(|status| *status == "consistent");

    if verdict.consistency_passed && !all_mandatory_consistent {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "consistency_passed cannot be true unless all mandatory consistency queries are consistent",
        });
    }
    if verdict.consistency_passed && !all_queries_consistent {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "consistency_passed cannot be true when any reported consistency query is not consistent",
        });
    }
    if verdict.all_obligations_verified && !every_binding_verified {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "all_obligations_verified cannot be true with empty or unverified refinement bindings",
        });
    }
    if verdict.admitted {
        if !verdict.consistency_passed
            || !verdict.all_obligations_verified
            || !verdict.blocking_reasons.is_empty()
        {
            return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "admitted verdict requires passing consistency, verified obligations, and zero blocking reasons",
            });
        }
    } else if verdict.blocking_reasons.is_empty() {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "rejected verdict must record at least one blocking reason",
        });
    }

    for reason in &verdict.blocking_reasons {
        require_non_empty_text("blocking_reasons", reason)?;
    }

    let expected = compute_consistency_refinement_verdict_digest(verdict);
    if verdict.verdict_digest != expected {
        return Err(GovernanceFabricContractError::DigestMismatch {
            field: "verdict_digest",
            expected,
            actual: verdict.verdict_digest.clone(),
        });
    }
    Ok(())
}

/// Computes the canonical BLAKE3 root digest for [`ScopedClaimArchivePackV1`].
#[must_use]
pub fn compute_scoped_claim_archive_pack_root(pack: &ScopedClaimArchivePackV1) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, SCOPED_CLAIM_ARCHIVE_PACK_DOMAIN_V1);
    update_str(&mut hasher, &pack.schema_version);
    update_str(&mut hasher, &pack.profile);
    update_str(&mut hasher, &pack.change_id);

    update_len(&mut hasher, pack.entries.len());
    for entry in &pack.entries {
        update_str(&mut hasher, &entry.claim_id);
        update_str(&mut hasher, &entry.claim_schema);
        update_str(&mut hasher, &entry.receipt_digest);
        update_len(&mut hasher, entry.chunk_digests.len());
        for chunk in &entry.chunk_digests {
            update_str(&mut hasher, chunk);
        }
        update_str(&mut hasher, &entry.payload_digest);
        hasher.update(&entry.payload_bytes.to_le_bytes());
    }

    update_len(&mut hasher, pack.dedup_chunks.len());
    for chunk in &pack.dedup_chunks {
        update_str(&mut hasher, &chunk.chunk_digest);
        hasher.update(&chunk.byte_length.to_le_bytes());
        update_str(&mut hasher, &chunk.iroh_blob_ref);
    }

    hasher.update(&pack.uncompressed_bytes.to_le_bytes());
    hasher.update(&pack.deduplicated_bytes.to_le_bytes());
    String::from(hasher.finalize().to_hex().as_str())
}

/// Validates [`ScopedClaimArchivePackV1`] fail-closed.
// r[impl derive.cairn_gov.iroh_archive]
pub fn validate_scoped_claim_archive_pack(
    pack: &ScopedClaimArchivePackV1,
) -> Result<(), GovernanceFabricContractError> {
    require_schema(&pack.schema_version, SCOPED_CLAIM_ARCHIVE_PACK_SCHEMA_V1)?;
    if pack.profile != SCOPED_CLAIM_LOSSLESS_PROFILE_V1 {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "scoped-claim archive pack must use lossless-pack profile",
        });
    }
    require_non_empty_text("change_id", &pack.change_id)?;
    require_hex64("pack_root_digest", &pack.pack_root_digest)?;
    if pack.entries.is_empty() {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "scoped-claim archive pack must contain at least one claim entry",
        });
    }

    let mut chunk_sizes = BTreeMap::new();
    let mut prev_chunk: Option<&str> = None;
    let mut sum_dedup: u64 = 0;
    for chunk in &pack.dedup_chunks {
        require_hex64("dedup_chunks.chunk_digest", &chunk.chunk_digest)?;
        require_pinned_ref("dedup_chunks.iroh_blob_ref", &chunk.iroh_blob_ref)?;
        let expected_blob_ref = format!("{BLAKE3_PREFIX}{}", chunk.chunk_digest);
        if chunk.iroh_blob_ref != expected_blob_ref {
            return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "iroh_blob_ref must equal b3:<chunk_digest>",
            });
        }
        if let Some(prev) = prev_chunk {
            if chunk.chunk_digest.as_str() == prev {
                return Err(GovernanceFabricContractError::DuplicateEntry {
                    field: "dedup_chunks",
                });
            }
            if chunk.chunk_digest.as_str() < prev {
                return Err(GovernanceFabricContractError::NonCanonicalOrder {
                    field: "dedup_chunks",
                });
            }
        }
        prev_chunk = Some(chunk.chunk_digest.as_str());
        chunk_sizes.insert(chunk.chunk_digest.as_str(), chunk.byte_length);
        sum_dedup = sum_dedup.checked_add(chunk.byte_length).ok_or(
            GovernanceFabricContractError::ByteAccountingOverflow {
                field: "deduplicated_bytes",
            },
        )?;
    }

    if pack.deduplicated_bytes != sum_dedup {
        return Err(GovernanceFabricContractError::ByteAccountingMismatch {
            field: "deduplicated_bytes",
            expected: sum_dedup,
            actual: pack.deduplicated_bytes,
        });
    }

    let mut prev_claim: Option<&str> = None;
    let mut sum_uncompressed: u64 = 0;
    let mut referenced_chunks = BTreeSet::new();
    for entry in &pack.entries {
        require_hex64("entries.claim_id", &entry.claim_id)?;
        require_schema(&entry.claim_schema, SCOPED_CLAIM_ENTRY_SCHEMA_V1)?;
        require_hex64("entries.receipt_digest", &entry.receipt_digest)?;
        require_hex64("entries.payload_digest", &entry.payload_digest)?;
        if let Some(prev) = prev_claim {
            if entry.claim_id.as_str() == prev {
                return Err(GovernanceFabricContractError::DuplicateEntry { field: "entries" });
            }
            if entry.claim_id.as_str() < prev {
                return Err(GovernanceFabricContractError::NonCanonicalOrder { field: "entries" });
            }
        }
        prev_claim = Some(entry.claim_id.as_str());

        let mut entry_bytes: u64 = 0;
        for chunk_digest in &entry.chunk_digests {
            require_hex64("entries.chunk_digests", chunk_digest)?;
            let Some(size) = chunk_sizes.get(chunk_digest.as_str()) else {
                return Err(GovernanceFabricContractError::MissingChunkReference {
                    chunk_digest: chunk_digest.clone(),
                });
            };
            referenced_chunks.insert(chunk_digest.as_str());
            entry_bytes = entry_bytes.checked_add(*size).ok_or(
                GovernanceFabricContractError::ByteAccountingOverflow {
                    field: "entries.payload_bytes",
                },
            )?;
        }
        if entry.payload_bytes != entry_bytes {
            return Err(GovernanceFabricContractError::ByteAccountingMismatch {
                field: "entries.payload_bytes",
                expected: entry_bytes,
                actual: entry.payload_bytes,
            });
        }
        sum_uncompressed = sum_uncompressed.checked_add(entry.payload_bytes).ok_or(
            GovernanceFabricContractError::ByteAccountingOverflow {
                field: "uncompressed_bytes",
            },
        )?;
    }

    for chunk_digest in chunk_sizes.keys() {
        if !referenced_chunks.contains(chunk_digest) {
            return Err(GovernanceFabricContractError::UnreferencedChunk {
                chunk_digest: String::from(*chunk_digest),
            });
        }
    }

    if pack.uncompressed_bytes != sum_uncompressed {
        return Err(GovernanceFabricContractError::ByteAccountingMismatch {
            field: "uncompressed_bytes",
            expected: sum_uncompressed,
            actual: pack.uncompressed_bytes,
        });
    }

    let expected = compute_scoped_claim_archive_pack_root(pack);
    if pack.pack_root_digest != expected {
        return Err(GovernanceFabricContractError::DigestMismatch {
            field: "pack_root_digest",
            expected,
            actual: pack.pack_root_digest.clone(),
        });
    }
    Ok(())
}

/// Computes the canonical BLAKE3 verdict digest for [`AnnotationDriftVerdictV1`].
#[must_use]
pub fn compute_annotation_drift_verdict_digest(verdict: &AnnotationDriftVerdictV1) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, ANNOTATION_DRIFT_VERDICT_DOMAIN_V1);
    update_str(&mut hasher, &verdict.schema_version);
    update_str(&mut hasher, &verdict.candidate_tree_id);
    update_str(&mut hasher, verdict.status.as_str());
    hasher.update(&[u8::from(verdict.approval_bypass_allowed)]);

    update_len(&mut hasher, verdict.vetoing_annotation_ids.len());
    for id in &verdict.vetoing_annotation_ids {
        update_str(&mut hasher, id);
    }

    update_len(&mut hasher, verdict.migrated_annotations.len());
    for entry in &verdict.migrated_annotations {
        update_str(&mut hasher, &entry.annotation_id);
        update_str(&mut hasher, entry.kind.as_str());
        update_str(&mut hasher, &entry.file_path);
        hasher.update(&entry.original_byte_start.to_le_bytes());
        hasher.update(&entry.original_byte_end.to_le_bytes());
        hasher.update(&entry.migrated_byte_start.to_le_bytes());
        hasher.update(&entry.migrated_byte_end.to_le_bytes());
        hasher.update(&[u8::from(entry.semantic_content_changed)]);
        hasher.update(&[u8::from(entry.open)]);
    }

    String::from(hasher.finalize().to_hex().as_str())
}

/// Validates [`AnnotationDriftVerdictV1`] fail-closed.
// r[impl derive.cairn_gov.annotation_veto]
pub fn validate_annotation_drift_verdict(
    verdict: &AnnotationDriftVerdictV1,
) -> Result<(), GovernanceFabricContractError> {
    require_schema(&verdict.schema_version, ANNOTATION_DRIFT_VERDICT_SCHEMA_V1)?;
    require_hex64("candidate_tree_id", &verdict.candidate_tree_id)?;
    require_hex64("verdict_digest", &verdict.verdict_digest)?;

    let mut seen_ids = BTreeSet::new();
    let mut expected_vetoes = BTreeSet::new();
    for entry in &verdict.migrated_annotations {
        require_non_empty_text("migrated_annotations.annotation_id", &entry.annotation_id)?;
        require_non_empty_text("migrated_annotations.file_path", &entry.file_path)?;
        if entry.original_byte_start > entry.original_byte_end
            || entry.migrated_byte_start > entry.migrated_byte_end
        {
            return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "annotation byte span start must not exceed span end",
            });
        }
        if !seen_ids.insert(entry.annotation_id.as_str()) {
            return Err(GovernanceFabricContractError::DuplicateEntry {
                field: "migrated_annotations",
            });
        }
        if entry.open && entry.semantic_content_changed && entry.kind.vetoes_approval_bypass() {
            expected_vetoes.insert(entry.annotation_id.as_str());
        }
    }

    validate_strictly_sorted_unique_ids("vetoing_annotation_ids", &verdict.vetoing_annotation_ids)?;
    let declared_vetoes: BTreeSet<&str> = verdict
        .vetoing_annotation_ids
        .iter()
        .map(String::as_str)
        .collect();

    if declared_vetoes != expected_vetoes {
        return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
            detail: "vetoing_annotation_ids must match open concern/decision annotations with semantic drift",
        });
    }

    match verdict.status {
        AnnotationDriftStatus::Clean => {
            if !expected_vetoes.is_empty() {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "annotation drift status cannot be clean when open concern/decision spans drifted",
                });
            }
        }
        AnnotationDriftStatus::DriftVeto => {
            if expected_vetoes.is_empty() {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "drift_veto status requires at least one vetoing annotation",
                });
            }
            if verdict.approval_bypass_allowed {
                return Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                    detail: "drift_veto must strictly forbid approval_bypass_allowed",
                });
            }
        }
    }

    let expected = compute_annotation_drift_verdict_digest(verdict);
    if verdict.verdict_digest != expected {
        return Err(GovernanceFabricContractError::DigestMismatch {
            field: "verdict_digest",
            expected,
            actual: verdict.verdict_digest.clone(),
        });
    }
    Ok(())
}

/// Validates [`PinnedWasmCairnPackV1`] fail-closed, forbidding ambient `$PATH` binaries.
// r[impl derive.cairn_gov.wasm_cairn]
pub fn validate_pinned_wasm_cairn_pack(
    pack: &PinnedWasmCairnPackV1,
) -> Result<(), GovernanceFabricContractError> {
    require_schema(&pack.schema_version, PINNED_WASM_CAIRN_PACK_SCHEMA_V1)?;
    require_non_empty_text("repo_id", &pack.repo_id)?;
    if pack.invocation_source != CairnInvocationSourceV1::PinnedWasmPack
        || pack.allow_ambient_fallback
    {
        return Err(GovernanceFabricContractError::AmbientCairnInvocationForbidden);
    }
    require_pinned_ref("pack_digest", &pack.pack_digest)?;
    if pack.interface_id != WASM_CAIRN_INTERFACE_V1 {
        return Err(GovernanceFabricContractError::UnsupportedWasmInterface {
            found: pack.interface_id.clone(),
        });
    }
    require_hex64("policy_schema_digest", &pack.policy_schema_digest)?;
    Ok(())
}

/// Computes the canonical order-independent BLAKE3 digest for [`FloatingCairnSyncTipV1`].
#[must_use]
pub fn compute_floating_cairn_sync_tip_digest(tip: &FloatingCairnSyncTipV1) -> String {
    let mut hasher = blake3::Hasher::new();
    update_str(&mut hasher, FLOATING_CAIRN_SYNC_TIP_DOMAIN_V1);
    update_str(&mut hasher, &tip.schema_version);
    update_str(&mut hasher, &tip.base_specs_digest);

    update_len(&mut hasher, tip.archived_change_ids.len());
    for change_id in &tip.archived_change_ids {
        update_str(&mut hasher, change_id);
    }

    update_str(&mut hasher, &tip.accepted_specs_digest);
    String::from(hasher.finalize().to_hex().as_str())
}

/// Validates [`FloatingCairnSyncTipV1`] fail-closed.
// r[impl derive.cairn_gov.floating_sync]
pub fn validate_floating_cairn_sync_tip(
    tip: &FloatingCairnSyncTipV1,
) -> Result<(), GovernanceFabricContractError> {
    require_schema(&tip.schema_version, FLOATING_CAIRN_SYNC_TIP_SCHEMA_V1)?;
    require_hex64("base_specs_digest", &tip.base_specs_digest)?;
    require_hex64("accepted_specs_digest", &tip.accepted_specs_digest)?;
    require_hex64("tip_digest", &tip.tip_digest)?;
    validate_strictly_sorted_unique_ids("archived_change_ids", &tip.archived_change_ids)?;

    let expected = compute_floating_cairn_sync_tip_digest(tip);
    if tip.tip_digest != expected {
        return Err(GovernanceFabricContractError::DigestMismatch {
            field: "tip_digest",
            expected,
            actual: tip.tip_digest.clone(),
        });
    }
    Ok(())
}

fn require_schema(
    actual: &str,
    expected: &'static str,
) -> Result<(), GovernanceFabricContractError> {
    if actual == expected {
        Ok(())
    } else {
        Err(GovernanceFabricContractError::UnsupportedSchema {
            expected,
            found: String::from(actual),
        })
    }
}

fn require_hex64(field: &'static str, value: &str) -> Result<(), GovernanceFabricContractError> {
    if is_canonical_blake3_hex(value) {
        Ok(())
    } else {
        Err(GovernanceFabricContractError::InvalidDigest { field })
    }
}

fn require_pinned_ref(
    field: &'static str,
    value: &str,
) -> Result<(), GovernanceFabricContractError> {
    if is_pinned_blake3_ref(value) {
        Ok(())
    } else {
        Err(GovernanceFabricContractError::InvalidPinnedPackRef { field })
    }
}

fn require_non_empty_text(
    field: &'static str,
    value: &str,
) -> Result<(), GovernanceFabricContractError> {
    if !value.is_empty()
        && value.trim() == value
        && !value
            .bytes()
            .any(|byte| byte < ASCII_CONTROL_END_EXCLUSIVE || byte == ASCII_DELETE)
    {
        Ok(())
    } else {
        Err(GovernanceFabricContractError::InvalidIdentifier { field })
    }
}

fn validate_strictly_sorted_unique_ids(
    field: &'static str,
    values: &[String],
) -> Result<(), GovernanceFabricContractError> {
    let mut prev: Option<&str> = None;
    for value in values {
        require_non_empty_text(field, value)?;
        if let Some(previous) = prev {
            if value.as_str() == previous {
                return Err(GovernanceFabricContractError::DuplicateEntry { field });
            }
            if value.as_str() < previous {
                return Err(GovernanceFabricContractError::NonCanonicalOrder { field });
            }
        }
        prev = Some(value.as_str());
    }
    Ok(())
}

fn update_len(hasher: &mut blake3::Hasher, value: usize) {
    let len = u64::try_from(value).unwrap_or(0);
    hasher.update(&len.to_le_bytes());
}

fn update_str(hasher: &mut blake3::Hasher, value: &str) {
    update_len(hasher, value.len());
    hasher.update(value.as_bytes());
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use crate::recipe_verification::CANONICAL_BLAKE3_HEX_LENGTH;

    use super::*;

    fn hex64(ch: char) -> String {
        core::iter::repeat_n(ch, CANONICAL_BLAKE3_HEX_LENGTH).collect()
    }

    fn pinned_b3(ch: char) -> String {
        format!("{BLAKE3_PREFIX}{}", hex64(ch))
    }

    #[test]
    fn revision_evidence_transfer_round_trips_and_enforces_invariants() {
        let mut transfer = RevisionEvidenceTransferV1 {
            schema_version: REVISION_EVIDENCE_TRANSFER_SCHEMA_V1.to_string(),
            source_tree_id: hex64('1'),
            rebased_tree_id: hex64('2'),
            qualification_rule: "mantle.wasm.observable-preserving.v1".to_string(),
            wasm_pack_digest: pinned_b3('a'),
            observable_preserving: true,
            decision: EvidenceTransferDecision::Transferred,
            transferred_receipts: vec![
                TransferredReceiptRef {
                    kind: TransferredReceiptKind::Octet,
                    check_id: "octet.verified_purity".to_string(),
                    receipt_digest: hex64('3'),
                },
                TransferredReceiptRef {
                    kind: TransferredReceiptKind::NobleProof,
                    check_id: "noble.lean4.triple_kernel".to_string(),
                    receipt_digest: hex64('4'),
                },
            ],
            invalidated_receipts: vec![],
            reason: "qualified observable-preserving wasm rebase".to_string(),
            attestation_digest: hex64('0'),
        };
        transfer.attestation_digest = compute_revision_evidence_transfer_attestation(&transfer);

        let trusted_rules = BTreeSet::from(["mantle.wasm.observable-preserving.v1".to_string()]);
        assert_eq!(
            validate_revision_evidence_transfer_with_policy(&transfer, &trusted_rules),
            Ok(())
        );
        let encoded = serde_json::to_string(&transfer);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded: Result<RevisionEvidenceTransferV1, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(transfer.clone()));
        }

        // Negative: claiming Transferred while observable_preserving == false fails closed.
        let mut bad = transfer;
        bad.observable_preserving = false;
        bad.attestation_digest = compute_revision_evidence_transfer_attestation(&bad);
        assert_eq!(
            validate_revision_evidence_transfer_with_policy(&bad, &trusted_rules),
            Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "transferred decision requires observable_preserving == true",
            })
        );
    }

    #[test]
    fn concurrent_footprint_verdict_round_trips_and_rejects_self_loop() {
        let mut non_interfering = ConcurrentFootprintVerdictV1::NonInterfering {
            schema_version: CONCURRENT_FOOTPRINT_VERDICT_SCHEMA_V1.to_string(),
            evaluated_changes: vec!["change-a".to_string(), "change-b".to_string()],
            verdict_digest: hex64('0'),
        };
        let digest = compute_concurrent_footprint_verdict_digest(&non_interfering);
        if let ConcurrentFootprintVerdictV1::NonInterfering { verdict_digest, .. } =
            &mut non_interfering
        {
            *verdict_digest = digest;
        }
        assert_eq!(
            validate_concurrent_footprint_verdict(&non_interfering),
            Ok(())
        );

        let mut invalidation = ConcurrentFootprintVerdictV1::SemanticInvalidation {
            schema_version: CONCURRENT_FOOTPRINT_VERDICT_SCHEMA_V1.to_string(),
            evaluated_changes: vec!["change-a".to_string(), "change-b".to_string()],
            insert_replay_edges: vec![ReplayTrainOrderingEdgeV1 {
                before_change_id: "change-a".to_string(),
                after_change_id: "change-b".to_string(),
                invalidated_interface: "cairn::gate::RequestV1".to_string(),
                reason: "change-a renames field assumed by change-b".to_string(),
            }],
            verdict_digest: hex64('0'),
        };
        let inv_digest = compute_concurrent_footprint_verdict_digest(&invalidation);
        if let ConcurrentFootprintVerdictV1::SemanticInvalidation { verdict_digest, .. } =
            &mut invalidation
        {
            *verdict_digest = inv_digest;
        }
        assert_eq!(validate_concurrent_footprint_verdict(&invalidation), Ok(()));

        let encoded = serde_json::to_string(&invalidation);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded: Result<ConcurrentFootprintVerdictV1, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(invalidation));
        }

        // Negative: self-loop edge fails closed.
        let mut self_loop = ConcurrentFootprintVerdictV1::SemanticInvalidation {
            schema_version: CONCURRENT_FOOTPRINT_VERDICT_SCHEMA_V1.to_string(),
            evaluated_changes: vec!["change-a".to_string()],
            insert_replay_edges: vec![ReplayTrainOrderingEdgeV1 {
                before_change_id: "change-a".to_string(),
                after_change_id: "change-a".to_string(),
                invalidated_interface: "iface".to_string(),
                reason: "self".to_string(),
            }],
            verdict_digest: hex64('0'),
        };
        let loop_digest = compute_concurrent_footprint_verdict_digest(&self_loop);
        if let ConcurrentFootprintVerdictV1::SemanticInvalidation { verdict_digest, .. } =
            &mut self_loop
        {
            *verdict_digest = loop_digest;
        }
        assert_eq!(
            validate_concurrent_footprint_verdict(&self_loop),
            Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "replay ordering edge cannot form a self-loop",
            })
        );
    }

    #[test]
    fn consistency_refinement_verdict_round_trips_and_fails_closed_on_missing_query() {
        let mut verdict = ConsistencyRefinementVerdictV1 {
            schema_version: CONSISTENCY_REFINEMENT_VERDICT_SCHEMA_V1.to_string(),
            spec_tree_digest: hex64('c'),
            consistency_passed: true,
            query_results: vec![
                ConsistencyQueryResultV1 {
                    query: "assumptions_satisfiable".to_string(),
                    status: "consistent".to_string(),
                },
                ConsistencyQueryResultV1 {
                    query: "activation_reachable".to_string(),
                    status: "consistent".to_string(),
                },
                ConsistencyQueryResultV1 {
                    query: "guarantees_compatible".to_string(),
                    status: "consistent".to_string(),
                },
                ConsistencyQueryResultV1 {
                    query: "guarantee_constraining".to_string(),
                    status: "consistent".to_string(),
                },
            ],
            refinement_bindings: vec![RefinementProofBindingV1 {
                edge_id: "edge-1".to_string(),
                relation: "verified_candidate".to_string(),
                proof_checker: ProofCheckerKindV1::NobleLean4TripleKernel,
                obligation_digest: hex64('d'),
                proof_receipt_digest: hex64('e'),
                verified: true,
            }],
            all_obligations_verified: true,
            admitted: true,
            blocking_reasons: vec![],
            verdict_digest: hex64('0'),
        };
        verdict.verdict_digest = compute_consistency_refinement_verdict_digest(&verdict);

        assert_eq!(validate_consistency_refinement_verdict(&verdict), Ok(()));
        let encoded = serde_json::to_string(&verdict);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded: Result<ConsistencyRefinementVerdictV1, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(verdict.clone()));
        }

        // Negative: dropping a mandatory query while claiming consistency_passed fails closed.
        let mut bad = verdict;
        bad.query_results.pop();
        bad.verdict_digest = compute_consistency_refinement_verdict_digest(&bad);
        assert_eq!(
            validate_consistency_refinement_verdict(&bad),
            Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "consistency_passed cannot be true unless all mandatory consistency queries are consistent",
            })
        );
    }

    #[test]
    fn scoped_claim_archive_pack_round_trips_and_verifies_dedup_accounting() {
        let chunk_a = hex64('1');
        let chunk_b = hex64('2');
        let mut pack = ScopedClaimArchivePackV1 {
            schema_version: SCOPED_CLAIM_ARCHIVE_PACK_SCHEMA_V1.to_string(),
            profile: SCOPED_CLAIM_LOSSLESS_PROFILE_V1.to_string(),
            change_id: "derive-world-cairn-governance".to_string(),
            entries: vec![
                ArchivedScopedClaimEntryV1 {
                    claim_id: hex64('a'),
                    claim_schema: SCOPED_CLAIM_ENTRY_SCHEMA_V1.to_string(),
                    receipt_digest: hex64('3'),
                    chunk_digests: vec![chunk_a.clone(), chunk_b.clone()],
                    payload_digest: hex64('4'),
                    payload_bytes: 160,
                },
                ArchivedScopedClaimEntryV1 {
                    claim_id: hex64('b'),
                    claim_schema: SCOPED_CLAIM_ENTRY_SCHEMA_V1.to_string(),
                    receipt_digest: hex64('5'),
                    chunk_digests: vec![chunk_a.clone()],
                    payload_digest: hex64('6'),
                    payload_bytes: 100,
                },
            ],
            dedup_chunks: vec![
                ArchiveChunkRefV1 {
                    chunk_digest: chunk_a.clone(),
                    byte_length: 100,
                    iroh_blob_ref: format!("{BLAKE3_PREFIX}{chunk_a}"),
                },
                ArchiveChunkRefV1 {
                    chunk_digest: chunk_b.clone(),
                    byte_length: 60,
                    iroh_blob_ref: format!("{BLAKE3_PREFIX}{chunk_b}"),
                },
            ],
            uncompressed_bytes: 260,
            deduplicated_bytes: 160,
            pack_root_digest: hex64('0'),
        };
        pack.pack_root_digest = compute_scoped_claim_archive_pack_root(&pack);

        assert_eq!(validate_scoped_claim_archive_pack(&pack), Ok(()));
        let encoded = serde_json::to_string(&pack);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded: Result<ScopedClaimArchivePackV1, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(pack.clone()));
        }

        // Negative: tampered byte accounting fails closed.
        let mut bad = pack;
        bad.deduplicated_bytes = 999;
        bad.pack_root_digest = compute_scoped_claim_archive_pack_root(&bad);
        assert_eq!(
            validate_scoped_claim_archive_pack(&bad),
            Err(GovernanceFabricContractError::ByteAccountingMismatch {
                field: "deduplicated_bytes",
                expected: 160,
                actual: 999,
            })
        );
    }

    #[test]
    fn annotation_drift_verdict_enforces_drift_veto_blocks_bypass() {
        let mut veto = AnnotationDriftVerdictV1 {
            schema_version: ANNOTATION_DRIFT_VERDICT_SCHEMA_V1.to_string(),
            candidate_tree_id: hex64('a'),
            status: AnnotationDriftStatus::DriftVeto,
            approval_bypass_allowed: false,
            vetoing_annotation_ids: vec!["qual-concern-1".to_string()],
            migrated_annotations: vec![QualSpanDriftEntryV1 {
                annotation_id: "qual-concern-1".to_string(),
                kind: QualAnnotationKindV1::Concern,
                file_path: "src/policy.rs".to_string(),
                original_byte_start: 10,
                original_byte_end: 80,
                migrated_byte_start: 14,
                migrated_byte_end: 92,
                semantic_content_changed: true,
                open: true,
            }],
            verdict_digest: hex64('0'),
        };
        veto.verdict_digest = compute_annotation_drift_verdict_digest(&veto);
        assert_eq!(validate_annotation_drift_verdict(&veto), Ok(()));
        assert_eq!(veto.status.as_gate_flag(), ANNOTATION_DRIFT_FLAG_VETO);

        // Negative: DriftVeto with approval_bypass_allowed == true fails closed.
        let mut bypass = veto;
        bypass.approval_bypass_allowed = true;
        bypass.verdict_digest = compute_annotation_drift_verdict_digest(&bypass);
        assert_eq!(
            validate_annotation_drift_verdict(&bypass),
            Err(GovernanceFabricContractError::InvalidPolicyInvariant {
                detail: "drift_veto must strictly forbid approval_bypass_allowed",
            })
        );
    }

    #[test]
    fn pinned_wasm_cairn_pack_forbids_ambient_binary_and_unpinned_refs() {
        let pack = PinnedWasmCairnPackV1 {
            schema_version: PINNED_WASM_CAIRN_PACK_SCHEMA_V1.to_string(),
            repo_id: "OnixResearch/cairn".to_string(),
            pack_digest: pinned_b3('7'),
            interface_id: WASM_CAIRN_INTERFACE_V1.to_string(),
            invocation_source: CairnInvocationSourceV1::PinnedWasmPack,
            policy_schema_digest: hex64('8'),
            allow_ambient_fallback: false,
        };
        assert_eq!(validate_pinned_wasm_cairn_pack(&pack), Ok(()));
        let encoded = serde_json::to_string(&pack);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded: Result<PinnedWasmCairnPackV1, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(pack.clone()));
        }

        // Negative: ambient $PATH invocation forbidden.
        let mut ambient = pack.clone();
        ambient.invocation_source = CairnInvocationSourceV1::AmbientPathBinary;
        assert_eq!(
            validate_pinned_wasm_cairn_pack(&ambient),
            Err(GovernanceFabricContractError::AmbientCairnInvocationForbidden)
        );

        // Negative: unpinned or uppercase digest forbidden.
        let mut uppercase = pack;
        uppercase.pack_digest = format!("{BLAKE3_PREFIX}{}", hex64('A'));
        assert_eq!(
            validate_pinned_wasm_cairn_pack(&uppercase),
            Err(GovernanceFabricContractError::InvalidPinnedPackRef {
                field: "pack_digest",
            })
        );
    }

    #[test]
    fn floating_cairn_sync_tip_round_trips_and_enforces_canonical_order() {
        let mut tip = FloatingCairnSyncTipV1 {
            schema_version: FLOATING_CAIRN_SYNC_TIP_SCHEMA_V1.to_string(),
            base_specs_digest: hex64('1'),
            archived_change_ids: vec!["change-a".to_string(), "change-b".to_string()],
            early_cutoff_reused: false,
            accepted_specs_digest: hex64('2'),
            tip_digest: hex64('0'),
        };
        tip.tip_digest = compute_floating_cairn_sync_tip_digest(&tip);
        assert_eq!(validate_floating_cairn_sync_tip(&tip), Ok(()));

        let encoded = serde_json::to_string(&tip);
        assert!(encoded.is_ok());
        if let Ok(json) = encoded {
            let decoded: Result<FloatingCairnSyncTipV1, _> = serde_json::from_str(&json);
            assert_eq!(decoded.ok(), Some(tip.clone()));
        }

        // Negative: unsorted archived_change_ids violates canonical order.
        let mut unsorted = tip;
        unsorted.archived_change_ids = vec!["change-b".to_string(), "change-a".to_string()];
        unsorted.tip_digest = compute_floating_cairn_sync_tip_digest(&unsorted);
        assert_eq!(
            validate_floating_cairn_sync_tip(&unsorted),
            Err(GovernanceFabricContractError::NonCanonicalOrder {
                field: "archived_change_ids",
            })
        );
    }

    #[test]
    fn floating_sync_tip_digest_ignores_early_cutoff_cache_flag() {
        let mut tip_cold = FloatingCairnSyncTipV1 {
            schema_version: FLOATING_CAIRN_SYNC_TIP_SCHEMA_V1.to_string(),
            base_specs_digest: hex64('1'),
            archived_change_ids: vec!["change-a".to_string()],
            early_cutoff_reused: false,
            accepted_specs_digest: hex64('2'),
            tip_digest: hex64('0'),
        };
        tip_cold.tip_digest = compute_floating_cairn_sync_tip_digest(&tip_cold);

        let mut tip_warm = tip_cold.clone();
        tip_warm.early_cutoff_reused = true;
        assert_eq!(
            compute_floating_cairn_sync_tip_digest(&tip_cold),
            compute_floating_cairn_sync_tip_digest(&tip_warm)
        );
        assert_eq!(validate_floating_cairn_sync_tip(&tip_warm), Ok(()));
    }

    #[test]
    fn archive_pack_rejects_u64_overflow_and_unreferenced_chunks() {
        let mut overflow_pack = ScopedClaimArchivePackV1 {
            schema_version: SCOPED_CLAIM_ARCHIVE_PACK_SCHEMA_V1.to_string(),
            profile: SCOPED_CLAIM_LOSSLESS_PROFILE_V1.to_string(),
            change_id: "change-overflow".to_string(),
            entries: vec![ArchivedScopedClaimEntryV1 {
                claim_id: hex64('1'),
                claim_schema: SCOPED_CLAIM_ENTRY_SCHEMA_V1.to_string(),
                receipt_digest: hex64('2'),
                chunk_digests: vec![hex64('a'), hex64('b')],
                payload_digest: hex64('3'),
                payload_bytes: u64::MAX,
            }],
            dedup_chunks: vec![
                ArchiveChunkRefV1 {
                    chunk_digest: hex64('a'),
                    byte_length: u64::MAX,
                    iroh_blob_ref: pinned_b3('a'),
                },
                ArchiveChunkRefV1 {
                    chunk_digest: hex64('b'),
                    byte_length: 1,
                    iroh_blob_ref: pinned_b3('b'),
                },
            ],
            uncompressed_bytes: u64::MAX,
            deduplicated_bytes: u64::MAX,
            pack_root_digest: hex64('0'),
        };
        overflow_pack.pack_root_digest = compute_scoped_claim_archive_pack_root(&overflow_pack);
        assert_eq!(
            validate_scoped_claim_archive_pack(&overflow_pack),
            Err(GovernanceFabricContractError::ByteAccountingOverflow {
                field: "deduplicated_bytes",
            })
        );

        let mut orphan_pack = ScopedClaimArchivePackV1 {
            schema_version: SCOPED_CLAIM_ARCHIVE_PACK_SCHEMA_V1.to_string(),
            profile: SCOPED_CLAIM_LOSSLESS_PROFILE_V1.to_string(),
            change_id: "change-orphan".to_string(),
            entries: vec![ArchivedScopedClaimEntryV1 {
                claim_id: hex64('1'),
                claim_schema: SCOPED_CLAIM_ENTRY_SCHEMA_V1.to_string(),
                receipt_digest: hex64('2'),
                chunk_digests: vec![hex64('a')],
                payload_digest: hex64('3'),
                payload_bytes: 10,
            }],
            dedup_chunks: vec![
                ArchiveChunkRefV1 {
                    chunk_digest: hex64('a'),
                    byte_length: 10,
                    iroh_blob_ref: pinned_b3('a'),
                },
                ArchiveChunkRefV1 {
                    chunk_digest: hex64('b'),
                    byte_length: 5,
                    iroh_blob_ref: pinned_b3('b'),
                },
            ],
            uncompressed_bytes: 10,
            deduplicated_bytes: 15,
            pack_root_digest: hex64('0'),
        };
        orphan_pack.pack_root_digest = compute_scoped_claim_archive_pack_root(&orphan_pack);
        assert_eq!(
            validate_scoped_claim_archive_pack(&orphan_pack),
            Err(GovernanceFabricContractError::UnreferencedChunk {
                chunk_digest: hex64('b'),
            })
        );
    }

    #[test]
    fn consistency_verdict_rejects_inconsistent_extra_query_and_policy_enforces_transfer_rules() {
        let mut verdict = ConsistencyRefinementVerdictV1 {
            schema_version: CONSISTENCY_REFINEMENT_VERDICT_SCHEMA_V1.to_string(),
            spec_tree_digest: hex64('1'),
            consistency_passed: true,
            query_results: vec![
                ConsistencyQueryResultV1 {
                    query: "assumptions_satisfiable".to_string(),
                    status: "consistent".to_string(),
                },
                ConsistencyQueryResultV1 {
                    query: "activation_reachable".to_string(),
                    status: "consistent".to_string(),
                },
                ConsistencyQueryResultV1 {
                    query: "guarantees_compatible".to_string(),
                    status: "consistent".to_string(),
                },
                ConsistencyQueryResultV1 {
                    query: "guarantee_constraining".to_string(),
                    status: "consistent".to_string(),
                },
                ConsistencyQueryResultV1 {
                    query: "extra_domain_invariant".to_string(),
                    status: "inconsistent".to_string(),
                },
            ],
            refinement_bindings: vec![RefinementProofBindingV1 {
                edge_id: "edge-1".to_string(),
                relation: "verified_candidate".to_string(),
                proof_checker: ProofCheckerKindV1::NobleLean4TripleKernel,
                obligation_digest: hex64('2'),
                proof_receipt_digest: hex64('3'),
                verified: true,
            }],
            all_obligations_verified: true,
            admitted: true,
            blocking_reasons: vec![],
            verdict_digest: hex64('0'),
        };
        verdict.verdict_digest = compute_consistency_refinement_verdict_digest(&verdict);
        assert!(matches!(
            validate_consistency_refinement_verdict(&verdict),
            Err(GovernanceFabricContractError::InvalidPolicyInvariant { .. })
        ));

        let mut transfer = RevisionEvidenceTransferV1 {
            schema_version: REVISION_EVIDENCE_TRANSFER_SCHEMA_V1.to_string(),
            source_tree_id: hex64('1'),
            rebased_tree_id: hex64('2'),
            qualification_rule: "untrusted.self_admitted.v1".to_string(),
            wasm_pack_digest: pinned_b3('a'),
            observable_preserving: true,
            decision: EvidenceTransferDecision::Transferred,
            transferred_receipts: vec![TransferredReceiptRef {
                kind: TransferredReceiptKind::Octet,
                check_id: "octet.purity".to_string(),
                receipt_digest: hex64('3'),
            }],
            invalidated_receipts: vec![],
            reason: "self admitted".to_string(),
            attestation_digest: hex64('0'),
        };
        transfer.attestation_digest = compute_revision_evidence_transfer_attestation(&transfer);
        let trusted = BTreeSet::from(["mantle.wasm.observable-preserving.v1".to_string()]);
        assert!(matches!(
            validate_revision_evidence_transfer_with_policy(&transfer, &trusted),
            Err(GovernanceFabricContractError::InvalidPolicyInvariant { .. })
        ));
    }
}
