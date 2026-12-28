//! Wave 5 Cairn Governance Fabric adapter integration:
//!
//! 1. Repo-pinned `b3:<64 hex>` WASM Cairn Operation-Pack validation (never
//!    falling back to ambient `$PATH` `cairn`).
//! 2. Commutative floating-tip `cairn sync` digest computation and order-invariance
//!    verification for `.cairn/specs/`.
//! 3. Qualified `revision-classification` Replay-Train evidence transfer bridge
//!    combining [`kiln_ci_core::evidence_transfer`] with pinned WASM Cairn pack
//!    verification.

use std::collections::BTreeSet;
use std::fmt;

pub use cairn_gate_contract::governance_fabric::{
    AnnotationDriftStatus, AnnotationDriftVerdictV1, ArchiveChunkRefV1, ArchivedScopedClaimEntryV1,
    CairnInvocationSourceV1, ConcurrentFootprintVerdictV1, ConsistencyQueryResultV1,
    ConsistencyRefinementVerdictV1, EvidenceTransferDecision, FloatingCairnSyncTipV1,
    GovernanceFabricContractError, PinnedWasmCairnPackV1, ProofCheckerKindV1, QualAnnotationKindV1,
    QualSpanDriftEntryV1, RefinementProofBindingV1, ReplayTrainOrderingEdgeV1,
    RevisionEvidenceTransferV1, ScopedClaimArchivePackV1, TransferredReceiptKind,
    TransferredReceiptRef, WASM_CAIRN_INTERFACE_V1, is_pinned_blake3_ref,
};
use kiln_ci_core::evidence_transfer::{
    ReplayEvidenceTransferRequest, ReplayEvidenceTransferVerdict, evaluate_replay_evidence_transfer,
};
use serde::{Deserialize, Serialize};

/// Canonical schema version for repo-pinned WASM Cairn Operation Packs.
pub const WASM_CAIRN_PACK_SCHEMA: &str = "cairn.wasm-operation-pack.v1";
/// Canonical WIT interface for zero-syscall WASM Cairn Operation Packs (imported from `cairn-gate-contract`).
pub const WASM_CAIRN_INTERFACE: &str = WASM_CAIRN_INTERFACE_V1;
/// Canonical schema version for commutative floating-tip `cairn sync` derivations.
pub const FLOATING_SYNC_SCHEMA: &str = "cairn.floating-tip-sync.v1";
/// Domain tag separating commutative `.cairn/specs/` floating-tip digests.
pub const FLOATING_SPECS_DIGEST_DOMAIN: &str = "cairn.floating-tip-sync.specs.v1";
/// Domain tag separating commutative sync verification proofs.
pub const FLOATING_SYNC_PROOF_DOMAIN: &str = "cairn.floating-tip-sync.proof.v1";
/// Required prefix for locked BLAKE3 WASM Cairn pack references.
pub const LOCKED_B3_PREFIX: &str = cairn_gate_contract::BLAKE3_PREFIX;
/// Maximum number of floating spec fragments aggregated in one `cairn sync`.
pub const MAX_FLOATING_SPEC_FRAGMENTS: usize = 2048;
/// Maximum UTF-8 byte length of repo/change/spec identifiers.
pub const MAX_CAIRN_GOV_ID_BYTES: usize = 256;

/// Returns `true` iff `value` is a locked `b3:<64 lowercase hex>` digest ref.
#[must_use]
pub fn is_locked_b3_cairn_pack(value: &str) -> bool {
    is_pinned_blake3_ref(value)
}

/// Fail-closed validation errors for Wave 5 Cairn governance adapter checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CairnGovernanceError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidInterface {
        actual: String,
    },
    AmbientOrUnlockedCairnPack {
        pack_ref: String,
    },
    AmbientFallbackForbidden,
    AmbientHostImportForbidden {
        import_name: String,
    },
    PackBytesDigestMismatch {
        expected: String,
        actual: String,
    },
    RepoPinMismatch {
        repo_id: String,
        expected_pack_ref: String,
        actual_pack_ref: String,
    },
    InvalidDigest {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    DuplicateSpecFragment {
        spec_path: String,
        change_id: String,
    },
    TamperedFloatingSpecsDigest {
        declared: String,
        recomputed: String,
    },
    BaseTreeMismatch {
        left_base_tree_id: String,
        right_base_tree_id: String,
    },
    ChangeSetMismatch,
}

impl fmt::Display for CairnGovernanceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema '{actual}'; expected '{expected}'")
            }
            Self::InvalidInterface { actual } => write!(
                f,
                "invalid WASM Cairn interface '{actual}'; expected '{WASM_CAIRN_INTERFACE}'"
            ),
            Self::AmbientOrUnlockedCairnPack { pack_ref } => write!(
                f,
                "Cairn pack ref '{pack_ref}' is not a locked b3:<64 lowercase hex> WASM pack"
            ),
            Self::AmbientFallbackForbidden => {
                write!(
                    f,
                    "ambient $PATH cairn binary fallback is strictly forbidden"
                )
            }
            Self::AmbientHostImportForbidden { import_name } => write!(
                f,
                "ambient host import '{import_name}' is forbidden in pinned WASM Cairn packs"
            ),
            Self::PackBytesDigestMismatch { expected, actual } => write!(
                f,
                "WASM Cairn pack bytes digest '{actual}' does not match pinned ref '{expected}'"
            ),
            Self::RepoPinMismatch {
                repo_id,
                expected_pack_ref,
                actual_pack_ref,
            } => write!(
                f,
                "repo '{repo_id}' pins WASM Cairn pack '{expected_pack_ref}', rejecting '{actual_pack_ref}'"
            ),
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidIdentifier { field } => {
                write!(f, "field '{field}' is empty, oversized, or invalid")
            }
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::DuplicateSpecFragment {
                spec_path,
                change_id,
            } => write!(
                f,
                "duplicate floating spec fragment for ({spec_path}, {change_id})"
            ),
            Self::TamperedFloatingSpecsDigest {
                declared,
                recomputed,
            } => write!(
                f,
                "floating specs digest '{declared}' does not match canonical recomputed digest '{recomputed}'"
            ),
            Self::BaseTreeMismatch {
                left_base_tree_id,
                right_base_tree_id,
            } => write!(
                f,
                "base_tree_id mismatch between sync derivations: '{left_base_tree_id}' vs '{right_base_tree_id}'"
            ),
            Self::ChangeSetMismatch => write!(
                f,
                "commutative sync comparison requires the exact same set of applied change IDs"
            ),
        }
    }
}

impl std::error::Error for CairnGovernanceError {}

/// Repo-pinned `b3:<64 hex>` WASM Cairn Operation-Pack specification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedWasmCairnPackSpec {
    pub schema_version: String,
    pub repo_id: String,
    pub pack_ref: String,
    pub operation_interface: String,
    pub entrypoint: String,
    /// Host imports declared by the WASM pack; MUST be empty.
    pub declared_imports: Vec<String>,
    /// Ambient `$PATH` `cairn` fallback; MUST be `false`.
    pub fallback_ambient_path_allowed: bool,
}

impl PinnedWasmCairnPackSpec {
    /// Fail-closed validation enforcing repo-pinned `b3:<64 hex>` WASM Cairn
    /// execution with zero ambient `$PATH` fallback and zero host imports.
    // r[impl derive.w5.wasm_cairn_sync]
    pub fn validate(&self) -> Result<(), CairnGovernanceError> {
        if self.schema_version != WASM_CAIRN_PACK_SCHEMA {
            return Err(CairnGovernanceError::InvalidSchema {
                expected: WASM_CAIRN_PACK_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        validate_id(&self.repo_id, "wasm_cairn.repo_id")?;
        validate_id(&self.entrypoint, "wasm_cairn.entrypoint")?;
        if self.fallback_ambient_path_allowed {
            return Err(CairnGovernanceError::AmbientFallbackForbidden);
        }
        if !is_locked_b3_cairn_pack(&self.pack_ref) {
            return Err(CairnGovernanceError::AmbientOrUnlockedCairnPack {
                pack_ref: self.pack_ref.clone(),
            });
        }
        if self.operation_interface != WASM_CAIRN_INTERFACE {
            return Err(CairnGovernanceError::InvalidInterface {
                actual: self.operation_interface.clone(),
            });
        }
        if let Some(import_name) = self.declared_imports.first() {
            return Err(CairnGovernanceError::AmbientHostImportForbidden {
                import_name: import_name.clone(),
            });
        }
        Ok(())
    }

    /// Verify raw WASM Cairn Operation-Pack bytes against this spec's locked
    /// `b3:<64 hex>` digest fail-closed.
    // r[impl derive.w5.wasm_cairn_sync]
    pub fn verify_pack_bytes(&self, wasm_bytes: &[u8]) -> Result<String, CairnGovernanceError> {
        self.validate()?;
        let actual = format!("{LOCKED_B3_PREFIX}{}", blake3::hash(wasm_bytes).to_hex());
        if actual != self.pack_ref {
            return Err(CairnGovernanceError::PackBytesDigestMismatch {
                expected: self.pack_ref.clone(),
                actual,
            });
        }
        Ok(actual)
    }
}

/// Repository lock entry pinning the exact `b3:<64 hex>` WASM Cairn Operation
/// Pack authorized for a repository (`kiln#111`).
// r[impl derive.w5.wasm_cairn_sync]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RepoPinnedWasmCairnLock {
    pub repo_id: String,
    pub pinned_pack_ref: String,
    pub lock_tree_id: String,
}

/// Verify a candidate [`PinnedWasmCairnPackSpec`] and its raw WASM module bytes
/// against the repository's [`RepoPinnedWasmCairnLock`] fail-closed.
// r[impl derive.w5.wasm_cairn_sync]
pub fn resolve_repo_pinned_wasm_cairn_pack(
    lock: &RepoPinnedWasmCairnLock,
    spec: &PinnedWasmCairnPackSpec,
    wasm_bytes: &[u8],
) -> Result<String, CairnGovernanceError> {
    validate_id(&lock.repo_id, "repo_lock.repo_id")?;
    if !is_locked_b3_cairn_pack(&lock.pinned_pack_ref) {
        return Err(CairnGovernanceError::AmbientOrUnlockedCairnPack {
            pack_ref: lock.pinned_pack_ref.clone(),
        });
    }
    if !kiln_types::is_hex64(&lock.lock_tree_id) {
        return Err(CairnGovernanceError::InvalidDigest {
            field: "repo_lock.lock_tree_id",
        });
    }
    spec.validate()?;
    if spec.repo_id != lock.repo_id || spec.pack_ref != lock.pinned_pack_ref {
        return Err(CairnGovernanceError::RepoPinMismatch {
            repo_id: lock.repo_id.clone(),
            expected_pack_ref: lock.pinned_pack_ref.clone(),
            actual_pack_ref: spec.pack_ref.clone(),
        });
    }
    spec.verify_pack_bytes(wasm_bytes)
}

/// Early-cutoff verdict for a commutative floating-tip `cairn sync` derivation.
// r[impl derive.w5.wasm_cairn_sync]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "disposition", rename_all = "snake_case")]
pub enum FloatingSyncCutoffVerdict {
    /// Derived `.cairn/specs/` digest matches `prior_specs_digest`; early cutoff skips rewrite.
    EarlyCutoffReused {
        wasm_cairn_pack_ref: String,
        specs_digest: String,
    },
    /// Derived `.cairn/specs/` digest changed; emit updated floating tip.
    UpdatedTip {
        wasm_cairn_pack_ref: String,
        prior_specs_digest: Option<String>,
        next_specs_digest: String,
    },
}

/// Evaluate a commutative floating-tip `cairn sync` derivation behind a pinned
/// `b3:<64 hex>` WASM Cairn Operation Pack with BLAKE3 early-cutoff detection.
// r[impl derive.w5.wasm_cairn_sync]
pub fn evaluate_floating_cairn_sync_with_cutoff(
    pack: &PinnedWasmCairnPackSpec,
    derivation: &FloatingSyncDerivation,
    prior_specs_digest: Option<&str>,
) -> Result<FloatingSyncCutoffVerdict, CairnGovernanceError> {
    pack.validate()?;
    validate_sync_derivation(pack, derivation)?;
    if let Some(prior) = prior_specs_digest {
        if !kiln_types::is_hex64(prior) {
            return Err(CairnGovernanceError::InvalidDigest {
                field: "floating_sync.prior_specs_digest",
            });
        }
        if prior == derivation.derived_specs_digest {
            return Ok(FloatingSyncCutoffVerdict::EarlyCutoffReused {
                wasm_cairn_pack_ref: pack.pack_ref.clone(),
                specs_digest: derivation.derived_specs_digest.clone(),
            });
        }
    }
    Ok(FloatingSyncCutoffVerdict::UpdatedTip {
        wasm_cairn_pack_ref: pack.pack_ref.clone(),
        prior_specs_digest: prior_specs_digest.map(str::to_owned),
        next_specs_digest: derivation.derived_specs_digest.clone(),
    })
}

/// Validates a pinned WASM Cairn pack specification fail-closed.
// r[impl derive.w5.wasm_cairn_sync]
pub fn validate_pinned_wasm_cairn_pack(
    spec: &PinnedWasmCairnPackSpec,
) -> Result<(), CairnGovernanceError> {
    spec.validate()
}

/// Single spec fragment emitted into `.cairn/specs/` by a change during floating-tip `cairn sync`.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingSpecFragment {
    pub spec_path: String,
    pub change_id: String,
    pub content_blake3: String,
}

/// Output of one floating-tip `cairn sync` evaluation over a set of changes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingSyncDerivation {
    pub schema_version: String,
    pub wasm_cairn_pack_ref: String,
    pub base_tree_id: String,
    /// Order in which changes were applied during this sync run.
    pub applied_change_order: Vec<String>,
    /// Derived `.cairn/specs/` fragments.
    pub fragments: Vec<FloatingSpecFragment>,
    /// Canonical commutative BLAKE3 digest over `(base_tree_id, sorted fragments)`.
    pub derived_specs_digest: String,
}

/// Verdict proving whether two floating-tip `cairn sync` runs under different
/// change-application orders are strictly commutative.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommutativeSyncVerdict {
    /// Both orders derived the exact same canonical `.cairn/specs/` floating-tip digest.
    CommutativeVerified {
        base_tree_id: String,
        wasm_cairn_pack_ref: String,
        derived_specs_digest: String,
        commutativity_proof_digest: String,
    },
    /// Different change application orders produced divergent spec digests.
    NonCommutativeDivergence {
        order_a_digest: String,
        order_b_digest: String,
    },
}

impl CommutativeSyncVerdict {
    /// Returns `true` iff strict floating-tip commutativity was verified.
    #[must_use]
    pub const fn is_commutative(&self) -> bool {
        match self {
            Self::CommutativeVerified { .. } => true,
            Self::NonCommutativeDivergence { .. } => false,
        }
    }
}

/// Computes the canonical order-independent (commutative) BLAKE3 digest of
/// `.cairn/specs/` fragments derived on top of `base_tree_id`.
// r[impl derive.w5.wasm_cairn_sync]
pub fn compute_commutative_floating_specs_digest(
    base_tree_id: &str,
    fragments: &[FloatingSpecFragment],
) -> Result<String, CairnGovernanceError> {
    if !kiln_types::is_hex64(base_tree_id) {
        return Err(CairnGovernanceError::InvalidDigest {
            field: "floating_sync.base_tree_id",
        });
    }
    if fragments.len() > MAX_FLOATING_SPEC_FRAGMENTS {
        return Err(CairnGovernanceError::BoundExceeded {
            collection: "floating_sync.fragments",
            count: fragments.len(),
            max: MAX_FLOATING_SPEC_FRAGMENTS,
        });
    }

    let mut canonical: Vec<&FloatingSpecFragment> = Vec::with_capacity(fragments.len());
    let mut seen_keys: BTreeSet<(&str, &str)> = BTreeSet::new();
    for fragment in fragments {
        validate_id(&fragment.spec_path, "fragment.spec_path")?;
        validate_id(&fragment.change_id, "fragment.change_id")?;
        if !kiln_types::is_hex64(&fragment.content_blake3) {
            return Err(CairnGovernanceError::InvalidDigest {
                field: "fragment.content_blake3",
            });
        }
        if !seen_keys.insert((fragment.spec_path.as_str(), fragment.change_id.as_str())) {
            return Err(CairnGovernanceError::DuplicateSpecFragment {
                spec_path: fragment.spec_path.clone(),
                change_id: fragment.change_id.clone(),
            });
        }
        canonical.push(fragment);
    }

    // Sort canonically by `(spec_path, change_id, content_blake3)` so digest is
    // strictly invariant under any permutation of change application order.
    canonical.sort();

    let mut hasher = blake3::Hasher::new();
    kiln_ci_core::preview::update_len_prefixed_le(
        &mut hasher,
        FLOATING_SPECS_DIGEST_DOMAIN.as_bytes(),
    );
    kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, base_tree_id.as_bytes());
    let count_u64 = u64::try_from(canonical.len()).unwrap_or(u64::MAX);
    hasher.update(&count_u64.to_le_bytes());
    for fragment in canonical {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, fragment.spec_path.as_bytes());
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, fragment.change_id.as_bytes());
        kiln_ci_core::preview::update_len_prefixed_le(
            &mut hasher,
            fragment.content_blake3.as_bytes(),
        );
    }
    Ok(hasher.finalize().to_hex().to_string())
}

/// Verifies that two floating-tip `cairn sync` runs executed by a pinned
/// `b3:<64 hex>` WASM Cairn pack over the same change set in different orders
/// produce byte-identical canonical `.cairn/specs/` digests.
// r[impl derive.w5.wasm_cairn_sync]
pub fn verify_commutative_floating_cairn_sync(
    pack: &PinnedWasmCairnPackSpec,
    order_a: &FloatingSyncDerivation,
    order_b: &FloatingSyncDerivation,
) -> Result<CommutativeSyncVerdict, CairnGovernanceError> {
    pack.validate()?;
    validate_sync_derivation(pack, order_a)?;
    validate_sync_derivation(pack, order_b)?;

    if order_a.base_tree_id != order_b.base_tree_id {
        return Err(CairnGovernanceError::BaseTreeMismatch {
            left_base_tree_id: order_a.base_tree_id.clone(),
            right_base_tree_id: order_b.base_tree_id.clone(),
        });
    }

    let set_a: BTreeSet<&str> = order_a
        .applied_change_order
        .iter()
        .map(String::as_str)
        .collect();
    let set_b: BTreeSet<&str> = order_b
        .applied_change_order
        .iter()
        .map(String::as_str)
        .collect();
    if set_a != set_b {
        return Err(CairnGovernanceError::ChangeSetMismatch);
    }

    if order_a.derived_specs_digest != order_b.derived_specs_digest {
        return Ok(CommutativeSyncVerdict::NonCommutativeDivergence {
            order_a_digest: order_a.derived_specs_digest.clone(),
            order_b_digest: order_b.derived_specs_digest.clone(),
        });
    }

    let mut hasher = blake3::Hasher::new();
    for field in [
        FLOATING_SYNC_PROOF_DOMAIN,
        &pack.pack_ref,
        &order_a.base_tree_id,
        &order_a.derived_specs_digest,
    ] {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, field.as_bytes());
    }
    for change_id in set_a {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, change_id.as_bytes());
    }

    Ok(CommutativeSyncVerdict::CommutativeVerified {
        base_tree_id: order_a.base_tree_id.clone(),
        wasm_cairn_pack_ref: pack.pack_ref.clone(),
        derived_specs_digest: order_a.derived_specs_digest.clone(),
        commutativity_proof_digest: hasher.finalize().to_hex().to_string(),
    })
}

/// Adapter-level Replay-Train evidence transfer gate combining repo-pinned
/// WASM Cairn pack verification with [`evaluate_replay_evidence_transfer`].
// r[impl derive.w5.evidence_transfer]
// r[impl derive.w5.wasm_cairn_sync]
pub fn evaluate_cairn_replay_evidence_transfer(
    pack: &PinnedWasmCairnPackSpec,
    request: &ReplayEvidenceTransferRequest,
) -> Result<ReplayEvidenceTransferVerdict, CairnGovernanceError> {
    pack.validate()?;
    Ok(evaluate_replay_evidence_transfer(request))
}

fn validate_sync_derivation(
    pack: &PinnedWasmCairnPackSpec,
    derivation: &FloatingSyncDerivation,
) -> Result<(), CairnGovernanceError> {
    if derivation.schema_version != FLOATING_SYNC_SCHEMA {
        return Err(CairnGovernanceError::InvalidSchema {
            expected: FLOATING_SYNC_SCHEMA,
            actual: derivation.schema_version.clone(),
        });
    }
    if derivation.wasm_cairn_pack_ref != pack.pack_ref {
        return Err(CairnGovernanceError::AmbientOrUnlockedCairnPack {
            pack_ref: derivation.wasm_cairn_pack_ref.clone(),
        });
    }
    if !kiln_types::is_hex64(&derivation.derived_specs_digest) {
        return Err(CairnGovernanceError::InvalidDigest {
            field: "floating_sync.derived_specs_digest",
        });
    }
    let recomputed =
        compute_commutative_floating_specs_digest(&derivation.base_tree_id, &derivation.fragments)?;
    if recomputed != derivation.derived_specs_digest {
        return Err(CairnGovernanceError::TamperedFloatingSpecsDigest {
            declared: derivation.derived_specs_digest.clone(),
            recomputed,
        });
    }
    Ok(())
}

fn validate_id(value: &str, field: &'static str) -> Result<(), CairnGovernanceError> {
    if value.is_empty()
        || value.len() > MAX_CAIRN_GOV_ID_BYTES
        || value.trim() != value
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        return Err(CairnGovernanceError::InvalidIdentifier { field });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kiln_ci_core::evidence_transfer::{
        EvidenceReceiptKind, REVISION_CLASSIFICATION_POLICY_SCHEMA, RevisionClassificationKind,
        VerifiableEvidenceReceipt,
    };
    use kiln_types::CandidateId;

    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn b3_ref(ch: char) -> String {
        format!("{LOCKED_B3_PREFIX}{}", hex64(ch))
    }

    fn valid_pack() -> PinnedWasmCairnPackSpec {
        PinnedWasmCairnPackSpec {
            schema_version: WASM_CAIRN_PACK_SCHEMA.to_owned(),
            repo_id: "OnixResearch/kiln".to_owned(),
            pack_ref: b3_ref('c'),
            operation_interface: WASM_CAIRN_INTERFACE.to_owned(),
            entrypoint: "cairn_sync".to_owned(),
            declared_imports: Vec::new(),
            fallback_ambient_path_allowed: false,
        }
    }

    #[test]
    fn rejects_ambient_path_cairn_and_host_imports_fail_closed() {
        let mut ambient = valid_pack();
        ambient.pack_ref = "/usr/bin/cairn".to_owned();
        assert!(matches!(
            validate_pinned_wasm_cairn_pack(&ambient),
            Err(CairnGovernanceError::AmbientOrUnlockedCairnPack { .. })
        ));

        let mut fallback = valid_pack();
        fallback.fallback_ambient_path_allowed = true;
        assert_eq!(
            validate_pinned_wasm_cairn_pack(&fallback),
            Err(CairnGovernanceError::AmbientFallbackForbidden)
        );

        let mut with_import = valid_pack();
        with_import
            .declared_imports
            .push("wasi:cli/environment@0.2.0".to_owned());
        assert!(matches!(
            validate_pinned_wasm_cairn_pack(&with_import),
            Err(CairnGovernanceError::AmbientHostImportForbidden { .. })
        ));
    }

    #[test]
    fn verifies_commutative_floating_tip_cairn_sync_across_permutations() {
        let pack = valid_pack();
        let base_tree = hex64('a');
        let frag_1 = FloatingSpecFragment {
            spec_path: ".cairn/specs/governance/spec.md".to_owned(),
            change_id: "change-alpha".to_owned(),
            content_blake3: hex64('1'),
        };
        let frag_2 = FloatingSpecFragment {
            spec_path: ".cairn/specs/replay/spec.md".to_owned(),
            change_id: "change-beta".to_owned(),
            content_blake3: hex64('2'),
        };

        let digest_ab = match compute_commutative_floating_specs_digest(
            &base_tree,
            &[frag_1.clone(), frag_2.clone()],
        ) {
            Ok(d) => d,
            Err(err) => {
                assert!(err.to_string().is_empty(), "digest err: {err}");
                return;
            }
        };
        let digest_ba = match compute_commutative_floating_specs_digest(
            &base_tree,
            &[frag_2.clone(), frag_1.clone()],
        ) {
            Ok(d) => d,
            Err(err) => {
                assert!(err.to_string().is_empty(), "digest err: {err}");
                return;
            }
        };
        assert_eq!(digest_ab, digest_ba);

        let run_ab = FloatingSyncDerivation {
            schema_version: FLOATING_SYNC_SCHEMA.to_owned(),
            wasm_cairn_pack_ref: pack.pack_ref.clone(),
            base_tree_id: base_tree.clone(),
            applied_change_order: vec!["change-alpha".to_owned(), "change-beta".to_owned()],
            fragments: vec![frag_1.clone(), frag_2.clone()],
            derived_specs_digest: digest_ab.clone(),
        };
        let run_ba = FloatingSyncDerivation {
            schema_version: FLOATING_SYNC_SCHEMA.to_owned(),
            wasm_cairn_pack_ref: pack.pack_ref.clone(),
            base_tree_id: base_tree,
            applied_change_order: vec!["change-beta".to_owned(), "change-alpha".to_owned()],
            fragments: vec![frag_2, frag_1],
            derived_specs_digest: digest_ba,
        };

        let verdict = match verify_commutative_floating_cairn_sync(&pack, &run_ab, &run_ba) {
            Ok(v) => v,
            Err(err) => {
                assert!(err.to_string().is_empty(), "verify err: {err}");
                return;
            }
        };
        assert!(verdict.is_commutative());

        // Tampered declared digest fails closed.
        let mut tampered = run_ba;
        tampered.derived_specs_digest = hex64('f');
        assert!(matches!(
            verify_commutative_floating_cairn_sync(&pack, &run_ab, &tampered),
            Err(CairnGovernanceError::TamperedFloatingSpecsDigest { .. })
        ));
    }

    #[test]
    fn bridges_replay_evidence_transfer_behind_pinned_wasm_cairn_pack() {
        let pack = valid_pack();
        let cand = match CandidateId::new("cand-cairn-adapter-1") {
            Ok(c) => c,
            Err(_) => unreachable!(),
        };
        let req = ReplayEvidenceTransferRequest {
            policy_schema: REVISION_CLASSIFICATION_POLICY_SCHEMA.to_owned(),
            candidate_id: cand,
            source_tree_id: hex64('a'),
            rebased_tree_id: hex64('b'),
            classification: RevisionClassificationKind::ObservablePreservingWasmRebase {
                wasm_pack_ref: b3_ref('9'),
                qualification_proof_digest: hex64('8'),
                policy_digest: hex64('7'),
            },
            receipts: vec![VerifiableEvidenceReceipt {
                kind: EvidenceReceiptKind::Octet,
                receipt_id: "octet-1".to_owned(),
                source_tree_id: hex64('a'),
                receipt_digest: hex64('3'),
                passed: true,
                checker_version: "octet-0.9".to_owned(),
            }],
        };

        let verdict = evaluate_cairn_replay_evidence_transfer(&pack, &req);
        assert!(matches!(
            verdict,
            Ok(ReplayEvidenceTransferVerdict::Transferred { .. })
        ));
    }

    // r[verify derive.w5.wasm_cairn_sync]
    #[test]
    fn enforces_repo_pinned_wasm_cairn_bytes_early_cutoff_and_detects_non_commutativity() {
        let wasm_bytes = b"\0asm\x01\x00\x00\x00pinned-cairn-wasm-pack";
        let pinned_ref = format!("{LOCKED_B3_PREFIX}{}", blake3::hash(wasm_bytes).to_hex());
        let mut pack = valid_pack();
        pack.pack_ref = pinned_ref.clone();

        let lock = RepoPinnedWasmCairnLock {
            repo_id: "OnixResearch/kiln".to_owned(),
            pinned_pack_ref: pinned_ref.clone(),
            lock_tree_id: hex64('a'),
        };
        assert_eq!(
            resolve_repo_pinned_wasm_cairn_pack(&lock, &pack, wasm_bytes),
            Ok(pinned_ref.clone())
        );

        // 1-byte tamper of WASM module bytes fails closed.
        assert!(matches!(
            resolve_repo_pinned_wasm_cairn_pack(
                &lock,
                &pack,
                b"\0asm\x01\x00\x00\x00tampered-cairn-wasm-pack"
            ),
            Err(CairnGovernanceError::PackBytesDigestMismatch { .. })
        ));

        // Repo pin mismatch fails closed.
        let mut wrong_pin_pack = pack.clone();
        wrong_pin_pack.pack_ref = b3_ref('e');
        assert!(matches!(
            resolve_repo_pinned_wasm_cairn_pack(&lock, &wrong_pin_pack, wasm_bytes),
            Err(CairnGovernanceError::RepoPinMismatch { .. })
        ));

        // Floating-tip early cutoff reuses identical derived specs digest.
        let base_tree = hex64('1');
        let frags = vec![
            FloatingSpecFragment {
                spec_path: ".cairn/specs/a/spec.md".to_owned(),
                change_id: "chg-1".to_owned(),
                content_blake3: hex64('2'),
            },
            FloatingSpecFragment {
                spec_path: ".cairn/specs/b/spec.md".to_owned(),
                change_id: "chg-2".to_owned(),
                content_blake3: hex64('3'),
            },
        ];
        let digest_a = compute_commutative_floating_specs_digest(&base_tree, &frags)
            .unwrap_or_else(|e| unreachable!("{e}"));
        let run_a = FloatingSyncDerivation {
            schema_version: FLOATING_SYNC_SCHEMA.to_owned(),
            wasm_cairn_pack_ref: pinned_ref.clone(),
            base_tree_id: base_tree.clone(),
            applied_change_order: vec!["chg-1".to_owned(), "chg-2".to_owned()],
            fragments: frags,
            derived_specs_digest: digest_a.clone(),
        };
        assert_eq!(
            evaluate_floating_cairn_sync_with_cutoff(&pack, &run_a, Some(&digest_a)),
            Ok(FloatingSyncCutoffVerdict::EarlyCutoffReused {
                wasm_cairn_pack_ref: pinned_ref.clone(),
                specs_digest: digest_a.clone(),
            })
        );
        assert!(matches!(
            evaluate_floating_cairn_sync_with_cutoff(&pack, &run_a, Some(&hex64('9'))),
            Ok(FloatingSyncCutoffVerdict::UpdatedTip { .. })
        ));

        // Non-commutative pack producing different fragment content under reverse order is caught!
        let diverged_frags = vec![
            FloatingSpecFragment {
                spec_path: ".cairn/specs/b/spec.md".to_owned(),
                change_id: "chg-2".to_owned(),
                content_blake3: hex64('3'),
            },
            FloatingSpecFragment {
                spec_path: ".cairn/specs/a/spec.md".to_owned(),
                change_id: "chg-1".to_owned(),
                content_blake3: hex64('f'),
            },
        ];
        let digest_b = compute_commutative_floating_specs_digest(&base_tree, &diverged_frags)
            .unwrap_or_else(|e| unreachable!("{e}"));
        let run_b = FloatingSyncDerivation {
            schema_version: FLOATING_SYNC_SCHEMA.to_owned(),
            wasm_cairn_pack_ref: pinned_ref,
            base_tree_id: base_tree,
            applied_change_order: vec!["chg-2".to_owned(), "chg-1".to_owned()],
            fragments: diverged_frags,
            derived_specs_digest: digest_b,
        };
        let non_comm = verify_commutative_floating_cairn_sync(&pack, &run_a, &run_b)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(!non_comm.is_commutative());
        assert!(matches!(
            non_comm,
            CommutativeSyncVerdict::NonCommutativeDivergence { .. }
        ));
    }
}
