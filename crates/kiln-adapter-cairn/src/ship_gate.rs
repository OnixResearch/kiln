use serde::{Deserialize, Serialize};

/// Exact lowercase hexadecimal length of a BLAKE3-256 digest.
pub const BLAKE3_HEX_LEN: usize = 64;

/// Domain separation prefix for deterministic Cairn ship-gate digests.
pub const CAIRN_SHIP_GATE_DOMAIN: &str = "kiln.cairn.ship_gate.v1";

/// Pure functional input binding a Cairn specification receipt, compiled bundle
/// binary digest, Chaos/KVM proof digest, and exact candidate revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CairnShipGateInput {
    pub change_id: String,
    pub spec_receipt_blake3: String,
    pub bundle_binary_blake3: String,
    pub chaos_kvm_proof_blake3: String,
    pub candidate_revision: String,
    pub verified_revision: String,
    pub cairn_gates_passed: bool,
}

/// Exhaustive verdict produced by [`evaluate_cairn_ship_gate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CairnShipVerdict {
    Admitted { gate_digest: String },
    UnverifiedCairnSpec,
    StaleCandidateRevision,
    InvalidSpecDigest,
    InvalidBundleDigest,
    MissingOrInvalidChaosProof,
    EmptyChangeId,
}

impl CairnShipVerdict {
    /// Returns `true` only when the candidate passed every Cairn ship gate.
    #[must_use]
    pub fn is_admitted(&self) -> bool {
        match self {
            Self::Admitted { .. } => true,
            Self::UnverifiedCairnSpec
            | Self::StaleCandidateRevision
            | Self::InvalidSpecDigest
            | Self::InvalidBundleDigest
            | Self::MissingOrInvalidChaosProof
            | Self::EmptyChangeId => false,
        }
    }
}

/// Evaluates whether a Cairn-specified change is admitted to ship.
///
/// This function is pure and deterministic: it performs no I/O, reads no clock
/// or environment, and binds the admitted verdict to a domain-separated BLAKE3
/// `gate_digest` over all verified inputs.
#[must_use]
pub fn evaluate_cairn_ship_gate(input: &CairnShipGateInput) -> CairnShipVerdict {
    if input.change_id.trim().is_empty() {
        return CairnShipVerdict::EmptyChangeId;
    }

    if !input.cairn_gates_passed {
        return CairnShipVerdict::UnverifiedCairnSpec;
    }

    if input.candidate_revision.trim().is_empty()
        || input.verified_revision.trim().is_empty()
        || input.candidate_revision != input.verified_revision
    {
        return CairnShipVerdict::StaleCandidateRevision;
    }

    if !is_valid_blake3_hex(&input.spec_receipt_blake3) {
        return CairnShipVerdict::InvalidSpecDigest;
    }

    if !is_valid_blake3_hex(&input.bundle_binary_blake3) {
        return CairnShipVerdict::InvalidBundleDigest;
    }

    if !is_valid_blake3_hex(&input.chaos_kvm_proof_blake3) {
        return CairnShipVerdict::MissingOrInvalidChaosProof;
    }

    let gate_digest = compute_gate_digest(input);
    CairnShipVerdict::Admitted { gate_digest }
}

fn is_valid_blake3_hex(value: &str) -> bool {
    value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn update_length_prefixed(hasher: &mut blake3::Hasher, field: &str) {
    let bytes = field.as_bytes();
    let len = bytes.len() as u64;
    hasher.update(&len.to_le_bytes());
    hasher.update(bytes);
}

fn compute_gate_digest(input: &CairnShipGateInput) -> String {
    let mut hasher = blake3::Hasher::new();
    update_length_prefixed(&mut hasher, CAIRN_SHIP_GATE_DOMAIN);
    update_length_prefixed(&mut hasher, &input.change_id);
    update_length_prefixed(&mut hasher, &input.spec_receipt_blake3);
    update_length_prefixed(&mut hasher, &input.bundle_binary_blake3);
    update_length_prefixed(&mut hasher, &input.chaos_kvm_proof_blake3);
    update_length_prefixed(&mut hasher, &input.candidate_revision);
    update_length_prefixed(&mut hasher, &input.verified_revision);
    hasher.update(&[u8::from(input.cairn_gates_passed)]);
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex_digest(ch: char) -> String {
        std::iter::repeat_n(ch, BLAKE3_HEX_LEN).collect()
    }

    fn valid_input() -> CairnShipGateInput {
        CairnShipGateInput {
            change_id: "cairn-p4-ship-gate".to_string(),
            spec_receipt_blake3: hex_digest('a'),
            bundle_binary_blake3: hex_digest('b'),
            chaos_kvm_proof_blake3: hex_digest('c'),
            candidate_revision: "rev-0123456789abcdef".to_string(),
            verified_revision: "rev-0123456789abcdef".to_string(),
            cairn_gates_passed: true,
        }
    }

    #[test]
    fn admitted_produces_deterministic_blake3_digest() {
        let input = valid_input();
        let first = evaluate_cairn_ship_gate(&input);
        let second = evaluate_cairn_ship_gate(&input);

        assert_eq!(first, second);
        assert!(first.is_admitted());

        match first {
            CairnShipVerdict::Admitted { gate_digest } => {
                assert_eq!(gate_digest.len(), BLAKE3_HEX_LEN);
                assert!(is_valid_blake3_hex(&gate_digest));
            }
            other => {
                assert!(other.is_admitted(), "expected Admitted, got {other:?}");
            }
        }
    }

    #[test]
    fn admitted_digest_changes_when_any_bound_field_changes() {
        let base = valid_input();
        let mut modified = valid_input();
        modified.bundle_binary_blake3 = hex_digest('d');

        let base_verdict = evaluate_cairn_ship_gate(&base);
        let modified_verdict = evaluate_cairn_ship_gate(&modified);

        assert!(base_verdict.is_admitted());
        assert!(modified_verdict.is_admitted());
        assert_ne!(base_verdict, modified_verdict);
    }

    #[test]
    fn rejects_empty_or_whitespace_change_id() {
        let mut empty = valid_input();
        empty.change_id = String::new();
        assert_eq!(
            evaluate_cairn_ship_gate(&empty),
            CairnShipVerdict::EmptyChangeId
        );

        let mut spaces = valid_input();
        spaces.change_id = "   \t\n ".to_string();
        assert_eq!(
            evaluate_cairn_ship_gate(&spaces),
            CairnShipVerdict::EmptyChangeId
        );
    }

    #[test]
    fn rejects_unverified_cairn_spec() {
        let mut input = valid_input();
        input.cairn_gates_passed = false;
        let verdict = evaluate_cairn_ship_gate(&input);
        assert_eq!(verdict, CairnShipVerdict::UnverifiedCairnSpec);
        assert!(!verdict.is_admitted());
    }

    #[test]
    fn rejects_stale_or_empty_candidate_revision() {
        let mut mismatched = valid_input();
        mismatched.verified_revision = "rev-older".to_string();
        assert_eq!(
            evaluate_cairn_ship_gate(&mismatched),
            CairnShipVerdict::StaleCandidateRevision
        );

        let mut empty_rev = valid_input();
        empty_rev.candidate_revision = String::new();
        empty_rev.verified_revision = String::new();
        assert_eq!(
            evaluate_cairn_ship_gate(&empty_rev),
            CairnShipVerdict::StaleCandidateRevision
        );
    }

    #[test]
    fn rejects_invalid_spec_digest() {
        let mut short = valid_input();
        short.spec_receipt_blake3 = "abc123".to_string();
        assert_eq!(
            evaluate_cairn_ship_gate(&short),
            CairnShipVerdict::InvalidSpecDigest
        );

        let mut uppercase = valid_input();
        uppercase.spec_receipt_blake3 = hex_digest('A');
        assert_eq!(
            evaluate_cairn_ship_gate(&uppercase),
            CairnShipVerdict::InvalidSpecDigest
        );
    }

    #[test]
    fn rejects_invalid_bundle_digest() {
        let mut non_hex = valid_input();
        non_hex.bundle_binary_blake3 = hex_digest('g');
        assert_eq!(
            evaluate_cairn_ship_gate(&non_hex),
            CairnShipVerdict::InvalidBundleDigest
        );
    }

    #[test]
    fn rejects_missing_or_invalid_chaos_proof() {
        let mut missing = valid_input();
        missing.chaos_kvm_proof_blake3 = String::new();
        assert_eq!(
            evaluate_cairn_ship_gate(&missing),
            CairnShipVerdict::MissingOrInvalidChaosProof
        );

        let mut uppercase = valid_input();
        uppercase.chaos_kvm_proof_blake3 = hex_digest('F');
        assert_eq!(
            evaluate_cairn_ship_gate(&uppercase),
            CairnShipVerdict::MissingOrInvalidChaosProof
        );
    }
}
