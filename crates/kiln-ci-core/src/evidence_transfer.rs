//! Pure `no_std + alloc` qualified `revision-classification` evidence transfer
//! for Replay-Train admission.
//!
//! When a queued candidate rebases via an observable-preserving locked WASM
//! Operation Pack (`revision-classification.ncl` qualified rule), valid
//! `octet`, test-suite, and `noble` verification receipts are cryptographically
//! re-bound onto the rebased `tree_id`. Semantic deltas and unqualified rebases
//! fail closed and require fresh CI/verification.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use kiln_types::{CandidateId, push_framed_bytes};
use serde::{Deserialize, Serialize};

use crate::replay_train::{BLAKE3_HEX_LEN, is_canonical_blake3_hex};

/// Canonical schema version for Cairn's qualified revision-classification policy.
pub const REVISION_CLASSIFICATION_POLICY_SCHEMA: &str = "cairn.revision-classification-policy.v1";
/// Domain tag separating transferred evidence receipt BLAKE3 digests.
pub const EVIDENCE_TRANSFER_RECEIPT_DOMAIN: &str = "kiln.ci.replay-evidence-transfer.receipt.v1";
/// Domain tag separating aggregate transfer attestation BLAKE3 digests.
pub const EVIDENCE_TRANSFER_ATTESTATION_DOMAIN: &str =
    "kiln.ci.replay-evidence-transfer.attestation.v1";
/// Required prefix for locked content-addressed WASM pack references.
pub const LOCKED_WASM_PACK_PREFIX: &str = "b3:";
/// Maximum number of evidence receipts transferred in one Replay-Train admission.
pub const MAX_TRANSFER_RECEIPTS: usize = 128;
/// Maximum number of semantic delta symbols recorded in one classification record.
pub const MAX_CHANGED_SYMBOLS: usize = 512;
/// Maximum UTF-8 byte length of a receipt or symbol identifier.
pub const MAX_EVIDENCE_ID_BYTES: usize = 256;

/// Returns `true` iff `value` is a locked `b3:<64 lowercase hex>` WASM pack reference.
#[must_use]
pub fn is_locked_wasm_pack_ref(value: &str) -> bool {
    value
        .strip_prefix(LOCKED_WASM_PACK_PREFIX)
        .is_some_and(is_canonical_blake3_hex)
}

/// Supported verification receipt families eligible for qualified transfer.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceReceiptKind {
    /// Checked-Rust Octet property/check bundle receipt.
    Octet,
    /// Deterministic test-suite execution receipt.
    TestSuite,
    /// Noble triple-kernel / proof-carrying compilation receipt.
    NobleProof,
}

impl EvidenceReceiptKind {
    /// Canonical snake_case tag hashed into transferred receipt digests.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Octet => "octet",
            Self::TestSuite => "test_suite",
            Self::NobleProof => "noble_proof",
        }
    }
}

/// Single verification receipt produced on `source_tree_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerifiableEvidenceReceipt {
    pub kind: EvidenceReceiptKind,
    pub receipt_id: String,
    pub source_tree_id: String,
    pub receipt_digest: String,
    pub passed: bool,
    pub checker_version: String,
}

/// Qualified revision classification assigned to a Replay-Train rebase step.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevisionClassificationKind {
    /// Qualified observable-preserving rebase executed by a locked `b3:<64 hex>` WASM pack.
    ObservablePreservingWasmRebase {
        wasm_pack_ref: String,
        qualification_proof_digest: String,
        policy_digest: String,
    },
    /// Rebase introduced or touched semantic behavior; receipts cannot transfer.
    SemanticDelta { changed_symbols: Vec<String> },
    /// Unqualified or unknown rebase classification; fails closed to fresh CI.
    UnqualifiedOrUnknown,
}

/// Input to [`evaluate_replay_evidence_transfer`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayEvidenceTransferRequest {
    pub policy_schema: String,
    pub candidate_id: CandidateId,
    pub source_tree_id: String,
    pub rebased_tree_id: String,
    pub classification: RevisionClassificationKind,
    pub receipts: Vec<VerifiableEvidenceReceipt>,
}

/// Verification receipt cryptographically re-bound onto `rebased_tree_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferredEvidenceReceipt {
    pub original_receipt_id: String,
    pub kind: EvidenceReceiptKind,
    pub source_tree_id: String,
    pub rebased_tree_id: String,
    pub original_receipt_digest: String,
    pub transferred_receipt_digest: String,
    pub qualification_proof_digest: String,
}

/// Reason why a candidate must undergo fresh CI/verification instead of receipt transfer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreshVerificationReason {
    SemanticDeltaDetected { changed_symbol_count: usize },
    UnqualifiedClassification,
    FailedSourceReceipt { receipt_id: String },
}

/// Fail-closed structural or integrity error during evidence transfer evaluation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTransferError {
    InvalidPolicySchema {
        actual: String,
    },
    InvalidDigest {
        field: String,
    },
    UnlockedWasmPackRef {
        wasm_pack_ref: String,
    },
    EmptyReceipts,
    BoundExceeded {
        collection: String,
        count: usize,
        max: usize,
    },
    InvalidIdentifier {
        field: String,
    },
    DuplicateReceiptId {
        receipt_id: String,
    },
    SourceTreeMismatch {
        receipt_id: String,
        expected_source_tree_id: String,
        actual_source_tree_id: String,
    },
    EncodingFailed,
}

impl fmt::Display for EvidenceTransferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPolicySchema { actual } => write!(
                f,
                "invalid revision-classification policy schema '{actual}'; expected '{REVISION_CLASSIFICATION_POLICY_SCHEMA}'"
            ),
            Self::InvalidDigest { field } => write!(
                f,
                "field '{field}' must be a canonical lowercase {BLAKE3_HEX_LEN}-hex BLAKE3 digest"
            ),
            Self::UnlockedWasmPackRef { wasm_pack_ref } => write!(
                f,
                "wasm_pack_ref '{wasm_pack_ref}' must be a locked b3:<64 lowercase hex> reference"
            ),
            Self::EmptyReceipts => write!(f, "at least one verification receipt is required"),
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::InvalidIdentifier { field } => {
                write!(
                    f,
                    "identifier field '{field}' is empty, oversized, or invalid"
                )
            }
            Self::DuplicateReceiptId { receipt_id } => {
                write!(f, "duplicate evidence receipt_id '{receipt_id}'")
            }
            Self::SourceTreeMismatch {
                receipt_id,
                expected_source_tree_id,
                actual_source_tree_id,
            } => write!(
                f,
                "receipt '{receipt_id}' source_tree_id '{actual_source_tree_id}' does not match '{expected_source_tree_id}'"
            ),
            Self::EncodingFailed => write!(f, "failed to frame evidence transfer digest"),
        }
    }
}

/// Closed-world verdict returned by [`evaluate_replay_evidence_transfer`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplayEvidenceTransferVerdict {
    /// All receipts were valid and transferred onto `rebased_tree_id` under the
    /// qualified observable-preserving WASM rebase rule.
    Transferred {
        rebased_tree_id: String,
        wasm_pack_ref: String,
        transferred_receipts: Vec<TransferredEvidenceReceipt>,
        transfer_attestation_digest: String,
    },
    /// Receipts were not transferred; Replay-Train must run fresh CI/verification
    /// on `rebased_tree_id`.
    RequiresFreshVerification {
        rebased_tree_id: String,
        reason: FreshVerificationReason,
        invalidated_receipt_ids: Vec<String>,
    },
    /// Input failed structural, digest, or locked-pack fail-closed checks.
    Rejected { reason: EvidenceTransferError },
}

impl ReplayEvidenceTransferVerdict {
    /// Returns `true` iff evidence was cryptographically transferred onto `rebased_tree_id`.
    #[must_use]
    pub const fn is_transferred(&self) -> bool {
        match self {
            Self::Transferred { .. } => true,
            Self::RequiresFreshVerification { .. } | Self::Rejected { .. } => false,
        }
    }
}

/// Evaluates whether verification receipts (`octet`, `test_suite`, `noble_proof`)
/// from `source_tree_id` may transfer onto `rebased_tree_id` during Replay-Train
/// admission.
// r[impl derive.w5.evidence_transfer]
#[must_use]
pub fn evaluate_replay_evidence_transfer(
    request: &ReplayEvidenceTransferRequest,
) -> ReplayEvidenceTransferVerdict {
    if request.policy_schema != REVISION_CLASSIFICATION_POLICY_SCHEMA {
        return ReplayEvidenceTransferVerdict::Rejected {
            reason: EvidenceTransferError::InvalidPolicySchema {
                actual: request.policy_schema.clone(),
            },
        };
    }
    if !is_canonical_blake3_hex(&request.source_tree_id) {
        return ReplayEvidenceTransferVerdict::Rejected {
            reason: EvidenceTransferError::InvalidDigest {
                field: "source_tree_id".to_string(),
            },
        };
    }
    if !is_canonical_blake3_hex(&request.rebased_tree_id) {
        return ReplayEvidenceTransferVerdict::Rejected {
            reason: EvidenceTransferError::InvalidDigest {
                field: "rebased_tree_id".to_string(),
            },
        };
    }
    if request.receipts.is_empty() {
        return ReplayEvidenceTransferVerdict::Rejected {
            reason: EvidenceTransferError::EmptyReceipts,
        };
    }
    if request.receipts.len() > MAX_TRANSFER_RECEIPTS {
        return ReplayEvidenceTransferVerdict::Rejected {
            reason: EvidenceTransferError::BoundExceeded {
                collection: "receipts".to_string(),
                count: request.receipts.len(),
                max: MAX_TRANSFER_RECEIPTS,
            },
        };
    }

    let mut seen_ids: BTreeSet<String> = BTreeSet::new();
    let mut ordered_receipts: Vec<&VerifiableEvidenceReceipt> =
        Vec::with_capacity(request.receipts.len());
    for receipt in &request.receipts {
        if !is_valid_identifier(&receipt.receipt_id) {
            return ReplayEvidenceTransferVerdict::Rejected {
                reason: EvidenceTransferError::InvalidIdentifier {
                    field: "receipt.receipt_id".to_string(),
                },
            };
        }
        if !is_valid_identifier(&receipt.checker_version) {
            return ReplayEvidenceTransferVerdict::Rejected {
                reason: EvidenceTransferError::InvalidIdentifier {
                    field: "receipt.checker_version".to_string(),
                },
            };
        }
        if !is_canonical_blake3_hex(&receipt.source_tree_id) {
            return ReplayEvidenceTransferVerdict::Rejected {
                reason: EvidenceTransferError::InvalidDigest {
                    field: "receipt.source_tree_id".to_string(),
                },
            };
        }
        if !is_canonical_blake3_hex(&receipt.receipt_digest) {
            return ReplayEvidenceTransferVerdict::Rejected {
                reason: EvidenceTransferError::InvalidDigest {
                    field: "receipt.receipt_digest".to_string(),
                },
            };
        }
        if receipt.source_tree_id != request.source_tree_id {
            return ReplayEvidenceTransferVerdict::Rejected {
                reason: EvidenceTransferError::SourceTreeMismatch {
                    receipt_id: receipt.receipt_id.clone(),
                    expected_source_tree_id: request.source_tree_id.clone(),
                    actual_source_tree_id: receipt.source_tree_id.clone(),
                },
            };
        }
        if !seen_ids.insert(receipt.receipt_id.clone()) {
            return ReplayEvidenceTransferVerdict::Rejected {
                reason: EvidenceTransferError::DuplicateReceiptId {
                    receipt_id: receipt.receipt_id.clone(),
                },
            };
        }
        ordered_receipts.push(receipt);
    }
    ordered_receipts.sort_by(|left, right| left.receipt_id.cmp(&right.receipt_id));

    let all_receipt_ids: Vec<String> = ordered_receipts
        .iter()
        .map(|r| r.receipt_id.clone())
        .collect();

    if let Some(failed) = ordered_receipts.iter().find(|r| !r.passed) {
        return ReplayEvidenceTransferVerdict::RequiresFreshVerification {
            rebased_tree_id: request.rebased_tree_id.clone(),
            reason: FreshVerificationReason::FailedSourceReceipt {
                receipt_id: failed.receipt_id.clone(),
            },
            invalidated_receipt_ids: all_receipt_ids,
        };
    }

    match &request.classification {
        RevisionClassificationKind::SemanticDelta { changed_symbols } => {
            if changed_symbols.len() > MAX_CHANGED_SYMBOLS {
                return ReplayEvidenceTransferVerdict::Rejected {
                    reason: EvidenceTransferError::BoundExceeded {
                        collection: "changed_symbols".to_string(),
                        count: changed_symbols.len(),
                        max: MAX_CHANGED_SYMBOLS,
                    },
                };
            }
            ReplayEvidenceTransferVerdict::RequiresFreshVerification {
                rebased_tree_id: request.rebased_tree_id.clone(),
                reason: FreshVerificationReason::SemanticDeltaDetected {
                    changed_symbol_count: changed_symbols.len(),
                },
                invalidated_receipt_ids: all_receipt_ids,
            }
        }
        RevisionClassificationKind::UnqualifiedOrUnknown => {
            ReplayEvidenceTransferVerdict::RequiresFreshVerification {
                rebased_tree_id: request.rebased_tree_id.clone(),
                reason: FreshVerificationReason::UnqualifiedClassification,
                invalidated_receipt_ids: all_receipt_ids,
            }
        }
        RevisionClassificationKind::ObservablePreservingWasmRebase {
            wasm_pack_ref,
            qualification_proof_digest,
            policy_digest,
        } => {
            if !is_locked_wasm_pack_ref(wasm_pack_ref) {
                return ReplayEvidenceTransferVerdict::Rejected {
                    reason: EvidenceTransferError::UnlockedWasmPackRef {
                        wasm_pack_ref: wasm_pack_ref.clone(),
                    },
                };
            }
            if !is_canonical_blake3_hex(qualification_proof_digest) {
                return ReplayEvidenceTransferVerdict::Rejected {
                    reason: EvidenceTransferError::InvalidDigest {
                        field: "classification.qualification_proof_digest".to_string(),
                    },
                };
            }
            if !is_canonical_blake3_hex(policy_digest) {
                return ReplayEvidenceTransferVerdict::Rejected {
                    reason: EvidenceTransferError::InvalidDigest {
                        field: "classification.policy_digest".to_string(),
                    },
                };
            }

            let mut transferred_receipts = Vec::with_capacity(ordered_receipts.len());
            for receipt in ordered_receipts {
                let transferred_digest = match compute_transferred_receipt_digest(
                    request.candidate_id.as_str(),
                    receipt,
                    &request.rebased_tree_id,
                    wasm_pack_ref,
                    qualification_proof_digest,
                    policy_digest,
                ) {
                    Ok(d) => d,
                    Err(reason) => return ReplayEvidenceTransferVerdict::Rejected { reason },
                };
                transferred_receipts.push(TransferredEvidenceReceipt {
                    original_receipt_id: receipt.receipt_id.clone(),
                    kind: receipt.kind,
                    source_tree_id: receipt.source_tree_id.clone(),
                    rebased_tree_id: request.rebased_tree_id.clone(),
                    original_receipt_digest: receipt.receipt_digest.clone(),
                    transferred_receipt_digest: transferred_digest,
                    qualification_proof_digest: qualification_proof_digest.clone(),
                });
            }

            let transfer_attestation_digest = match compute_transfer_attestation_digest(
                request.candidate_id.as_str(),
                &request.source_tree_id,
                &request.rebased_tree_id,
                wasm_pack_ref,
                qualification_proof_digest,
                policy_digest,
                &transferred_receipts,
            ) {
                Ok(d) => d,
                Err(reason) => return ReplayEvidenceTransferVerdict::Rejected { reason },
            };

            ReplayEvidenceTransferVerdict::Transferred {
                rebased_tree_id: request.rebased_tree_id.clone(),
                wasm_pack_ref: wasm_pack_ref.clone(),
                transferred_receipts,
                transfer_attestation_digest,
            }
        }
    }
}

fn is_valid_identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_EVIDENCE_ID_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
        && value.trim() == value
}

fn compute_transferred_receipt_digest(
    candidate_id: &str,
    receipt: &VerifiableEvidenceReceipt,
    rebased_tree_id: &str,
    wasm_pack_ref: &str,
    qualification_proof_digest: &str,
    policy_digest: &str,
) -> Result<String, EvidenceTransferError> {
    let mut framed = Vec::new();
    for (label, value) in [
        ("domain", EVIDENCE_TRANSFER_RECEIPT_DOMAIN),
        ("candidate_id", candidate_id),
        ("receipt_id", &receipt.receipt_id),
        ("kind", receipt.kind.as_str()),
        ("checker_version", &receipt.checker_version),
        ("source_tree_id", &receipt.source_tree_id),
        ("rebased_tree_id", rebased_tree_id),
        ("original_receipt_digest", &receipt.receipt_digest),
        ("wasm_pack_ref", wasm_pack_ref),
        ("qualification_proof_digest", qualification_proof_digest),
        ("policy_digest", policy_digest),
    ] {
        push_framed_bytes(&mut framed, value.as_bytes(), label)
            .map_err(|_| EvidenceTransferError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

fn compute_transfer_attestation_digest(
    candidate_id: &str,
    source_tree_id: &str,
    rebased_tree_id: &str,
    wasm_pack_ref: &str,
    qualification_proof_digest: &str,
    policy_digest: &str,
    transferred: &[TransferredEvidenceReceipt],
) -> Result<String, EvidenceTransferError> {
    let mut framed = Vec::new();
    for (label, value) in [
        ("domain", EVIDENCE_TRANSFER_ATTESTATION_DOMAIN),
        ("candidate_id", candidate_id),
        ("source_tree_id", source_tree_id),
        ("rebased_tree_id", rebased_tree_id),
        ("wasm_pack_ref", wasm_pack_ref),
        ("qualification_proof_digest", qualification_proof_digest),
        ("policy_digest", policy_digest),
    ] {
        push_framed_bytes(&mut framed, value.as_bytes(), label)
            .map_err(|_| EvidenceTransferError::EncodingFailed)?;
    }
    let count =
        u32::try_from(transferred.len()).map_err(|_| EvidenceTransferError::EncodingFailed)?;
    framed.extend_from_slice(&count.to_le_bytes());
    for item in transferred {
        push_framed_bytes(&mut framed, item.original_receipt_id.as_bytes(), "id")
            .map_err(|_| EvidenceTransferError::EncodingFailed)?;
        push_framed_bytes(
            &mut framed,
            item.transferred_receipt_digest.as_bytes(),
            "transferred_digest",
        )
        .map_err(|_| EvidenceTransferError::EncodingFailed)?;
    }
    Ok(blake3::hash(&framed).to_hex().to_string())
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use alloc::vec;

    use super::*;

    fn hex64(ch: char) -> String {
        core::iter::repeat_n(ch, BLAKE3_HEX_LEN).collect()
    }

    fn candidate_id() -> Result<CandidateId, String> {
        CandidateId::new("cand-wave5-001").map_err(|err| err.message)
    }

    fn valid_receipts(source_tree_id: &str) -> Vec<VerifiableEvidenceReceipt> {
        vec![
            VerifiableEvidenceReceipt {
                kind: EvidenceReceiptKind::Octet,
                receipt_id: "octet-check-bundle".to_string(),
                source_tree_id: source_tree_id.to_string(),
                receipt_digest: hex64('1'),
                passed: true,
                checker_version: "octet-0.9.0".to_string(),
            },
            VerifiableEvidenceReceipt {
                kind: EvidenceReceiptKind::TestSuite,
                receipt_id: "cargo-test-lib".to_string(),
                source_tree_id: source_tree_id.to_string(),
                receipt_digest: hex64('2'),
                passed: true,
                checker_version: "rustc-1.97.1".to_string(),
            },
            VerifiableEvidenceReceipt {
                kind: EvidenceReceiptKind::NobleProof,
                receipt_id: "noble-triple-kernel".to_string(),
                source_tree_id: source_tree_id.to_string(),
                receipt_digest: hex64('3'),
                passed: true,
                checker_version: "noble-w54".to_string(),
            },
        ]
    }

    #[test]
    fn transfers_octet_test_and_noble_receipts_on_observable_preserving_wasm_rebase()
    -> Result<(), String> {
        let src = hex64('a');
        let dst = hex64('b');
        let req = ReplayEvidenceTransferRequest {
            policy_schema: REVISION_CLASSIFICATION_POLICY_SCHEMA.to_string(),
            candidate_id: candidate_id()?,
            source_tree_id: src.clone(),
            rebased_tree_id: dst.clone(),
            classification: RevisionClassificationKind::ObservablePreservingWasmRebase {
                wasm_pack_ref: format!("{LOCKED_WASM_PACK_PREFIX}{}", hex64('9')),
                qualification_proof_digest: hex64('8'),
                policy_digest: hex64('7'),
            },
            receipts: valid_receipts(&src),
        };

        let verdict = evaluate_replay_evidence_transfer(&req);
        assert!(verdict.is_transferred());
        if let ReplayEvidenceTransferVerdict::Transferred {
            rebased_tree_id,
            transferred_receipts,
            transfer_attestation_digest,
            ..
        } = verdict
        {
            assert_eq!(rebased_tree_id, dst);
            assert_eq!(transferred_receipts.len(), 3);
            assert!(is_canonical_blake3_hex(&transfer_attestation_digest));
            for item in &transferred_receipts {
                assert_eq!(item.rebased_tree_id, dst);
                assert!(is_canonical_blake3_hex(&item.transferred_receipt_digest));
                assert_ne!(
                    item.transferred_receipt_digest,
                    item.original_receipt_digest
                );
            }
        }
        Ok(())
    }

    #[test]
    fn semantic_delta_forces_fresh_verification() -> Result<(), String> {
        let src = hex64('a');
        let dst = hex64('c');
        let req = ReplayEvidenceTransferRequest {
            policy_schema: REVISION_CLASSIFICATION_POLICY_SCHEMA.to_string(),
            candidate_id: candidate_id()?,
            source_tree_id: src.clone(),
            rebased_tree_id: dst.clone(),
            classification: RevisionClassificationKind::SemanticDelta {
                changed_symbols: vec!["kiln_ci_core::replay_train::admit".to_string()],
            },
            receipts: valid_receipts(&src),
        };

        let verdict = evaluate_replay_evidence_transfer(&req);
        assert!(!verdict.is_transferred());
        assert_eq!(
            verdict,
            ReplayEvidenceTransferVerdict::RequiresFreshVerification {
                rebased_tree_id: dst,
                reason: FreshVerificationReason::SemanticDeltaDetected {
                    changed_symbol_count: 1,
                },
                invalidated_receipt_ids: vec![
                    "cargo-test-lib".to_string(),
                    "noble-triple-kernel".to_string(),
                    "octet-check-bundle".to_string(),
                ],
            }
        );
        Ok(())
    }

    #[test]
    fn failed_receipt_or_unlocked_pack_cannot_transfer() -> Result<(), String> {
        let src = hex64('a');
        let dst = hex64('d');
        let mut receipts = valid_receipts(&src);
        if let Some(first) = receipts.first_mut() {
            first.passed = false;
        }
        let failed_req = ReplayEvidenceTransferRequest {
            policy_schema: REVISION_CLASSIFICATION_POLICY_SCHEMA.to_string(),
            candidate_id: candidate_id()?,
            source_tree_id: src.clone(),
            rebased_tree_id: dst.clone(),
            classification: RevisionClassificationKind::ObservablePreservingWasmRebase {
                wasm_pack_ref: format!("{LOCKED_WASM_PACK_PREFIX}{}", hex64('9')),
                qualification_proof_digest: hex64('8'),
                policy_digest: hex64('7'),
            },
            receipts,
        };
        assert!(matches!(
            evaluate_replay_evidence_transfer(&failed_req),
            ReplayEvidenceTransferVerdict::RequiresFreshVerification {
                reason: FreshVerificationReason::FailedSourceReceipt { .. },
                ..
            }
        ));

        let unlocked_req = ReplayEvidenceTransferRequest {
            policy_schema: REVISION_CLASSIFICATION_POLICY_SCHEMA.to_string(),
            candidate_id: candidate_id()?,
            source_tree_id: src.clone(),
            rebased_tree_id: dst,
            classification: RevisionClassificationKind::ObservablePreservingWasmRebase {
                wasm_pack_ref: "wasm://unpinned/pack:latest".to_string(),
                qualification_proof_digest: hex64('8'),
                policy_digest: hex64('7'),
            },
            receipts: valid_receipts(&src),
        };
        assert!(matches!(
            evaluate_replay_evidence_transfer(&unlocked_req),
            ReplayEvidenceTransferVerdict::Rejected {
                reason: EvidenceTransferError::UnlockedWasmPackRef { .. }
            }
        ));
        Ok(())
    }
}
