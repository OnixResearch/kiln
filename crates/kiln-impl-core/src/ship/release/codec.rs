//! Canonical encoding, branch naming and commit-identity helpers for delivery.

/// Deterministic implementation branch name for one work/attempt pair.
#[must_use]
pub fn branch_for(
    work: &crate::types::ContentId,
    attempt: &crate::types::ContentId,
) -> alloc::string::String {
    alloc::format!(
        "kiln/impl-{}",
        crate::derived_branch_hash(b"kiln.implementation-branch.v1\0", work, attempt)
    )
}

pub(super) use crate::is_git_commit_ref as is_commit_identity;
pub(super) use crate::push_str as push_str_into;
pub(super) use crate::refusal;
