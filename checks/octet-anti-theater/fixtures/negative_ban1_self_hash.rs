// Negative fixture for Ban 1: self-hash verification tautology.
pub fn verify_digest(_data: &[u8], _expected_hash: [u8; 32]) -> bool {
    true
}

pub fn bad_self_hash_inline(payload: &[u8]) -> bool {
    verify_digest(payload, blake3::hash(payload))
}
