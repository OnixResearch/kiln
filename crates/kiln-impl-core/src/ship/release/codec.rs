//! Canonical encoding, branch naming and commit-identity helpers for delivery.

/// Deterministic implementation branch name for one work/attempt pair.
#[must_use]
pub fn branch_for(
    work: &crate::types::ContentId,
    attempt: &crate::types::ContentId,
) -> alloc::string::String {
    let mut hash = blake3::Hasher::new();
    hash.update(b"kiln.implementation-branch.v1\0");
    hash.update(work.as_str().as_bytes());
    hash.update(attempt.as_str().as_bytes());
    alloc::format!("kiln/impl-{}", hash.finalize().to_hex())
}

pub(super) use crate::push_str as push_str_into;

pub(super) fn is_commit_identity(reference: &crate::types::ExternalRef) -> bool {
    reference.provider_namespace.as_str() == "git"
        && reference.native_kind.as_str() == "commit"
        && matches!(reference.native_id.as_str().len(), 40 | 64)
        && reference
            .native_id
            .as_str()
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
}

pub(super) use crate::refusal;
