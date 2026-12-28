// Positive clean fixture demonstrating compliant out-of-band expected digests,
// non-deserializable PinnedTrustRoot, typed register-table Result errors, and
// bounded-tree-cap / ArgvSafe callers.
use std::collections::BTreeMap;

pub struct PinnedTrustRoot([u8; 32]);

#[derive(Debug)]
pub enum RegAllocError {
    MissingSlot(u32),
}

pub fn verify_digest(actual: &[u8; 32], pinned_expected: &[u8; 32]) -> bool {
    actual == pinned_expected
}

pub fn verify_with_pinned_root(
    _trust_root: &PinnedTrustRoot,
    _body: &[u8],
    _sig: &[u8; 64],
) -> bool {
    true
}

pub fn clean_verify_digest(payload: &[u8], pinned_expected: &[u8; 32]) -> bool {
    let computed = blake3::hash(payload);
    verify_digest(computed.as_bytes(), pinned_expected)
}

pub fn clean_reg_lookup(
    reg_table: &BTreeMap<u32, u32>,
    vreg: u32,
) -> Result<u32, RegAllocError> {
    reg_table
        .get(&vreg)
        .copied()
        .ok_or(RegAllocError::MissingSlot(vreg))
}
