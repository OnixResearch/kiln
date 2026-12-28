//! Wave 8 Radicle COB multi-forge merge-train gate (`r[derive.w8.multiforge_gate]`).
//!
//! Screens Radicle COB patch triggers (`rad:` repo, `did:key:` actor, patch ID,
//! revision, summary, and changed paths) via `kiln_types::contains_secret_pattern`,
//! enforces 4-way zero-drift (`vein` + `octet` + `kamacite` + `cairn`) and
//! `VerifiedBitForBit` multi-builder quorum, and emits structured CDEvent
//! routing tokens without echoing secrets.

use kiln_types::{ContentId, contains_secret_pattern};
use serde::{Deserialize, Serialize};

use crate::{BrokerEventKind, BrokerTrigger};

/// Canonical schema version for Radicle COB merge-train gate verdicts.
pub const RADICLE_MERGE_TRAIN_GATE_SCHEMA: &str = "kiln.radicle.merge-train-gate.v1";

/// Domain separator for sealed Radicle COB merge-train receipts.
const RADICLE_GATE_RECEIPT_DOMAIN: &[u8] = b"kiln.radicle.merge-train-gate.v1\0";

/// Minimum distinct builders required for `VerifiedBitForBit` quorum.
pub const RADICLE_MIN_QUORUM_BUILDERS: u8 = 2;

/// Combined zero-drift and `VerifiedBitForBit` quorum proof for a Radicle COB patch.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RadicleMergeTrainProof {
    pub vein_equiv_ok: bool,
    pub octet_seams_ok: bool,
    pub kamacite_valid: bool,
    pub cairn_drift_clean: bool,
    pub quorum_verified_bit_for_bit: bool,
    pub distinct_builders: u8,
    pub evidence_digest: ContentId,
    pub quorum_receipt_digest: ContentId,
}

/// Incoming Radicle COB patch candidate evaluated by Kiln's merge train.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RadicleMergeTrainCandidate {
    pub trigger: BrokerTrigger,
    pub summary: String,
    pub changed_paths: Vec<String>,
    pub proof: RadicleMergeTrainProof,
}

/// Fail-closed verdict for a Radicle COB merge-train candidate.
// r[impl derive.w8.multiforge_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RadicleMergeTrainVerdict {
    Admitted {
        schema: String,
        repository: String,
        patch_id: String,
        revision: String,
        receipt_identity: ContentId,
        cdevents_subject_detail: String,
    },
    Rejected {
        failure_code: String,
        trunk_mutated: bool,
        cdevents_subject_detail: String,
    },
}

impl RadicleMergeTrainVerdict {
    /// Returns `true` iff the Radicle COB patch passed all merge-train gates.
    #[must_use]
    pub const fn is_admitted(&self) -> bool {
        matches!(self, Self::Admitted { .. })
    }
}

/// Evaluate a Radicle COB patch candidate fail-closed against secret screening,
/// 4-way zero-drift proofs, and `VerifiedBitForBit` multi-builder quorum.
// r[impl derive.w8.multiforge_gate]
#[must_use]
pub fn evaluate_radicle_cob_merge_train_gate(
    candidate: &RadicleMergeTrainCandidate,
) -> RadicleMergeTrainVerdict {
    if candidate.trigger.event != BrokerEventKind::Patch {
        return reject("radicle_not_cob_patch");
    }
    if !candidate.trigger.repository.starts_with("rad:") {
        return reject("radicle_invalid_rid");
    }
    let Some(patch_id) = candidate.trigger.patch.as_deref() else {
        return reject("radicle_missing_patch_id");
    };
    if patch_id.is_empty()
        || candidate.trigger.after.is_empty()
        || candidate.changed_paths.is_empty()
    {
        return reject("radicle_incomplete_candidate");
    }

    // 1. Fail-closed secret screening (never echoing secret text).
    if contains_secret_pattern(&candidate.trigger.repository)
        || contains_secret_pattern(&candidate.trigger.actor)
        || contains_secret_pattern(&candidate.trigger.after)
        || contains_secret_pattern(patch_id)
        || contains_secret_pattern(&candidate.summary)
        || candidate
            .changed_paths
            .iter()
            .any(|path| contains_secret_pattern(path))
    {
        return reject("radicle_secret_leak");
    }

    // 2. 4-way zero-drift + VerifiedBitForBit quorum proof checks.
    let proof = &candidate.proof;
    if !proof.vein_equiv_ok {
        return reject("radicle_vein_drift");
    }
    if !proof.octet_seams_ok {
        return reject("radicle_octet_seam_drift");
    }
    if !proof.kamacite_valid {
        return reject("radicle_kamacite_invalid");
    }
    if !proof.cairn_drift_clean {
        return reject("radicle_cairn_drift");
    }
    if !proof.quorum_verified_bit_for_bit || proof.distinct_builders < RADICLE_MIN_QUORUM_BUILDERS {
        return reject("radicle_quorum_failed");
    }
    if proof.evidence_digest.validate().is_err() || proof.quorum_receipt_digest.validate().is_err()
    {
        return reject("radicle_invalid_proof_digest");
    }

    // 3. Deterministic canonical receipt digest.
    let mut hasher = blake3::Hasher::new();
    hasher.update(RADICLE_GATE_RECEIPT_DOMAIN);
    for field in [
        candidate.trigger.repository.as_str(),
        candidate.trigger.actor.as_str(),
        patch_id,
        candidate.trigger.after.as_str(),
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
        return reject("radicle_receipt_encoding_failed");
    };

    RadicleMergeTrainVerdict::Admitted {
        schema: RADICLE_MERGE_TRAIN_GATE_SCHEMA.to_owned(),
        repository: candidate.trigger.repository.clone(),
        patch_id: patch_id.to_owned(),
        revision: candidate.trigger.after.clone(),
        receipt_identity,
        cdevents_subject_detail: "radicle-cob-verified".to_owned(),
    }
}

fn reject(code: &'static str) -> RadicleMergeTrainVerdict {
    RadicleMergeTrainVerdict::Rejected {
        failure_code: code.to_owned(),
        trunk_mutated: false,
        cdevents_subject_detail: format!("radicle-cob-{code}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RADICLE_BROKER_PROTOCOL_VERSION;

    fn sample_candidate() -> RadicleMergeTrainCandidate {
        RadicleMergeTrainCandidate {
            trigger: BrokerTrigger {
                version: RADICLE_BROKER_PROTOCOL_VERSION,
                event: BrokerEventKind::Patch,
                repository: "rad:z3gqcJUoA1n9HaHKufZs5FCSGgv5".to_owned(),
                actor: "did:key:z6MknSLrJoTcukLrE435hVNQT4JUqqvWLX".to_owned(),
                before: None,
                after: "deadbeef0123456789abcdef0123456789abcdef".to_owned(),
                branch: Some("main".to_owned()),
                patch: Some("patch-42".to_owned()),
            },
            summary: "Wave 8 Radicle COB zero-drift patch".to_owned(),
            changed_paths: vec!["crates/kiln-adapter-radicle/src/factory_gate.rs".to_owned()],
            proof: RadicleMergeTrainProof {
                vein_equiv_ok: true,
                octet_seams_ok: true,
                kamacite_valid: true,
                cairn_drift_clean: true,
                quorum_verified_bit_for_bit: true,
                distinct_builders: 2,
                evidence_digest: ContentId::from_blake3_hex("a".repeat(64))
                    .unwrap_or_else(|_| unreachable!()),
                quorum_receipt_digest: ContentId::from_blake3_hex("b".repeat(64))
                    .unwrap_or_else(|_| unreachable!()),
            },
        }
    }

    // r[verify derive.w8.multiforge_gate]
    #[test]
    fn admits_verified_radicle_cob_patch_and_rejects_secret_leak_or_quorum_drift() {
        let ok = evaluate_radicle_cob_merge_train_gate(&sample_candidate());
        assert!(ok.is_admitted());

        // Secret leak in summary fails closed without echoing secret.
        let mut leaked = sample_candidate();
        leaked.summary = "token github_pat_1234567890secret".to_owned();
        let leak_verdict = evaluate_radicle_cob_merge_train_gate(&leaked);
        assert!(!leak_verdict.is_admitted());
        match leak_verdict {
            RadicleMergeTrainVerdict::Rejected {
                failure_code,
                trunk_mutated,
                cdevents_subject_detail,
            } => {
                assert_eq!(failure_code, "radicle_secret_leak");
                assert!(!trunk_mutated);
                assert!(!cdevents_subject_detail.contains("github_pat_"));
            }
            RadicleMergeTrainVerdict::Admitted { .. } => unreachable!(),
        }

        // Unverified quorum fails closed.
        let mut bad_quorum = sample_candidate();
        bad_quorum.proof.quorum_verified_bit_for_bit = false;
        assert!(matches!(
            evaluate_radicle_cob_merge_train_gate(&bad_quorum),
            RadicleMergeTrainVerdict::Rejected { ref failure_code, .. }
                if failure_code == "radicle_quorum_failed"
        ));

        // Octet seam drift fails closed.
        let mut bad_octet = sample_candidate();
        bad_octet.proof.octet_seams_ok = false;
        assert!(matches!(
            evaluate_radicle_cob_merge_train_gate(&bad_octet),
            RadicleMergeTrainVerdict::Rejected { ref failure_code, .. }
                if failure_code == "radicle_octet_seam_drift"
        ));
    }
}
