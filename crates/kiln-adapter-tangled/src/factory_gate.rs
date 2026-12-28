//! Wave 8 Tangled knot multi-forge merge-train gate (`r[derive.w8.multiforge_gate]`).
//!
//! Screens incoming Tangled `org.tangled.event.pullRequest` / `org.tangled.event.push`
//! candidates (`did:` authority, knot hostname, repository, commit SHA, summary,
//! changed paths) via `kiln_types::contains_secret_pattern`, enforces 4-way
//! zero-drift (`vein` + `octet` + `kamacite` + `cairn`) and `VerifiedBitForBit`
//! quorum, and emits structured CDEvents routing tokens without echoing secrets.

use kiln_types::{ContentId, GitRevision, contains_secret_pattern};
use serde::{Deserialize, Serialize};

use crate::nsid;

/// Canonical schema version for Tangled knot merge-train gate verdicts.
pub const TANGLED_MERGE_TRAIN_GATE_SCHEMA: &str = "kiln.tangled.merge-train-gate.v1";

/// Domain separator for sealed Tangled merge-train receipts.
const TANGLED_GATE_RECEIPT_DOMAIN: &[u8] = b"kiln.tangled.merge-train-gate.v1\0";

/// Minimum distinct builders required for `VerifiedBitForBit` quorum.
pub const TANGLED_MIN_QUORUM_BUILDERS: u8 = 2;

/// Zero-drift and `VerifiedBitForBit` quorum proof for a Tangled knot candidate.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TangledMergeTrainProof {
    pub vein_equiv_ok: bool,
    pub octet_seams_ok: bool,
    pub kamacite_valid: bool,
    pub cairn_drift_clean: bool,
    pub quorum_verified_bit_for_bit: bool,
    pub distinct_builders: u8,
    pub evidence_digest: ContentId,
    pub quorum_receipt_digest: ContentId,
}

/// Incoming Tangled knot candidate evaluated by Kiln's unified merge train.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TangledMergeTrainCandidate {
    /// Must be `org.tangled.event.pullRequest` or `org.tangled.event.push`.
    pub event_nsid: String,
    pub repo_did: String,
    pub knot_host: String,
    pub repo_name: String,
    pub change_ref: String,
    pub commit_sha: GitRevision,
    pub summary: String,
    pub changed_paths: Vec<String>,
    pub proof: TangledMergeTrainProof,
}

/// Fail-closed verdict for a Tangled knot merge-train candidate.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TangledMergeTrainVerdict {
    Admitted {
        schema: String,
        repo_did: String,
        knot_host: String,
        change_ref: String,
        receipt_identity: ContentId,
        cdevents_subject_detail: String,
    },
    Rejected {
        failure_code: String,
        trunk_mutated: bool,
        cdevents_subject_detail: String,
    },
}

impl TangledMergeTrainVerdict {
    /// Returns `true` iff the Tangled candidate passed all merge-train gates.
    #[must_use]
    pub const fn is_admitted(&self) -> bool {
        matches!(self, Self::Admitted { .. })
    }
}

/// Evaluate a Tangled knot candidate fail-closed against NSID/DID bounds,
/// secret screening, 4-way zero-drift checks, and `VerifiedBitForBit` quorum.
// r[impl derive.w8.multiforge_gate]
#[must_use]
pub fn evaluate_tangled_merge_train_gate(
    candidate: &TangledMergeTrainCandidate,
) -> TangledMergeTrainVerdict {
    if candidate.event_nsid != nsid::PULL_REQUEST && candidate.event_nsid != nsid::PUSH {
        return reject("tangled_unsupported_event_nsid");
    }
    if !candidate.repo_did.starts_with("did:") {
        return reject("tangled_invalid_repo_did");
    }
    if candidate.knot_host.is_empty()
        || candidate.repo_name.is_empty()
        || candidate.change_ref.is_empty()
        || candidate.changed_paths.is_empty()
    {
        return reject("tangled_incomplete_candidate");
    }

    // 1. Fail-closed secret screening (never echoing leaked values).
    if contains_secret_pattern(&candidate.repo_did)
        || contains_secret_pattern(&candidate.knot_host)
        || contains_secret_pattern(&candidate.repo_name)
        || contains_secret_pattern(&candidate.change_ref)
        || contains_secret_pattern(&candidate.summary)
        || candidate
            .changed_paths
            .iter()
            .any(|path| contains_secret_pattern(path))
    {
        return reject("tangled_secret_leak");
    }

    // 2. 4-way zero-drift + VerifiedBitForBit quorum proof checks.
    let proof = &candidate.proof;
    if !proof.vein_equiv_ok {
        return reject("tangled_vein_drift");
    }
    if !proof.octet_seams_ok {
        return reject("tangled_octet_seam_drift");
    }
    if !proof.kamacite_valid {
        return reject("tangled_kamacite_invalid");
    }
    if !proof.cairn_drift_clean {
        return reject("tangled_cairn_drift");
    }
    if !proof.quorum_verified_bit_for_bit || proof.distinct_builders < TANGLED_MIN_QUORUM_BUILDERS {
        return reject("tangled_quorum_failed");
    }
    if proof.evidence_digest.validate().is_err() || proof.quorum_receipt_digest.validate().is_err()
    {
        return reject("tangled_invalid_proof_digest");
    }

    // 3. Deterministic canonical receipt digest.
    let mut hasher = blake3::Hasher::new();
    hasher.update(TANGLED_GATE_RECEIPT_DOMAIN);
    for field in [
        candidate.event_nsid.as_str(),
        candidate.repo_did.as_str(),
        candidate.knot_host.as_str(),
        candidate.repo_name.as_str(),
        candidate.change_ref.as_str(),
        candidate.commit_sha.as_str(),
        proof.evidence_digest.as_str(),
        proof.quorum_receipt_digest.as_str(),
    ] {
        let len = u64::try_from(field.len()).unwrap_or(u64::MAX);
        hasher.update(&len.to_le_bytes());
        hasher.update(field.as_bytes());
    }
    let mut sorted_paths: Vec<&str> = candidate.changed_paths.iter().map(String::as_str).collect();
    sorted_paths.sort_unstable();
    for path in sorted_paths {
        let len = u64::try_from(path.len()).unwrap_or(u64::MAX);
        hasher.update(&len.to_le_bytes());
        hasher.update(path.as_bytes());
    }

    let Ok(receipt_identity) = ContentId::from_blake3_hex(hasher.finalize().to_hex().to_string())
    else {
        return reject("tangled_receipt_encoding_failed");
    };

    TangledMergeTrainVerdict::Admitted {
        schema: TANGLED_MERGE_TRAIN_GATE_SCHEMA.to_owned(),
        repo_did: candidate.repo_did.clone(),
        knot_host: candidate.knot_host.clone(),
        change_ref: candidate.change_ref.clone(),
        receipt_identity,
        cdevents_subject_detail: "tangled-knot-verified".to_owned(),
    }
}

fn reject(code: &'static str) -> TangledMergeTrainVerdict {
    TangledMergeTrainVerdict::Rejected {
        failure_code: code.to_owned(),
        trunk_mutated: false,
        cdevents_subject_detail: format!("tangled-knot-{code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_candidate() -> TangledMergeTrainCandidate {
        TangledMergeTrainCandidate {
            event_nsid: nsid::PULL_REQUEST.to_owned(),
            repo_did: "did:plc:onixresearchkiln12345".to_owned(),
            knot_host: "knot.aspen.internal".to_owned(),
            repo_name: "kiln".to_owned(),
            change_ref: "pr/77".to_owned(),
            commit_sha: GitRevision::new("deadbeef0123456789abcdef0123456789abcdef")
                .unwrap_or_else(|_| unreachable!()),
            summary: "Wave 8 Tangled knot zero-drift candidate".to_owned(),
            changed_paths: vec!["crates/kiln-adapter-tangled/src/factory_gate.rs".to_owned()],
            proof: TangledMergeTrainProof {
                vein_equiv_ok: true,
                octet_seams_ok: true,
                kamacite_valid: true,
                cairn_drift_clean: true,
                quorum_verified_bit_for_bit: true,
                distinct_builders: 2,
                evidence_digest: ContentId::from_blake3_hex("c".repeat(64))
                    .unwrap_or_else(|_| unreachable!()),
                quorum_receipt_digest: ContentId::from_blake3_hex("d".repeat(64))
                    .unwrap_or_else(|_| unreachable!()),
            },
        }
    }

    // r[verify derive.w8.multiforge_gate]
    #[test]
    fn admits_verified_tangled_pr_and_rejects_secret_leak_bad_nsid_or_drift() {
        let ok = evaluate_tangled_merge_train_gate(&sample_candidate());
        assert!(ok.is_admitted());

        // Secret leak in summary fails closed without echoing secret.
        let mut leaked = sample_candidate();
        leaked.summary = "Bearer eyJhbGciOiJIUzI1NiJ9.secret".to_owned();
        let leak_verdict = evaluate_tangled_merge_train_gate(&leaked);
        assert!(!leak_verdict.is_admitted());
        match leak_verdict {
            TangledMergeTrainVerdict::Rejected {
                failure_code,
                trunk_mutated,
                cdevents_subject_detail,
            } => {
                assert_eq!(failure_code, "tangled_secret_leak");
                assert!(!trunk_mutated);
                assert!(!cdevents_subject_detail.contains("Bearer"));
            }
            TangledMergeTrainVerdict::Admitted { .. } => unreachable!(),
        }

        // Unsupported NSID fails closed.
        let mut bad_nsid = sample_candidate();
        bad_nsid.event_nsid = nsid::MANUAL.to_owned();
        assert!(matches!(
            evaluate_tangled_merge_train_gate(&bad_nsid),
            TangledMergeTrainVerdict::Rejected { ref failure_code, .. }
                if failure_code == "tangled_unsupported_event_nsid"
        ));

        // Failed Cairn drift gate fails closed.
        let mut bad_cairn = sample_candidate();
        bad_cairn.proof.cairn_drift_clean = false;
        assert!(matches!(
            evaluate_tangled_merge_train_gate(&bad_cairn),
            TangledMergeTrainVerdict::Rejected { ref failure_code, .. }
                if failure_code == "tangled_cairn_drift"
        ));
    }
}
