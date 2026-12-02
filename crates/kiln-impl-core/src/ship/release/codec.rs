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

pub(super) fn push_str_into(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
) -> crate::types::CoreResult<()> {
    let length = u32::try_from(value.len()).map_err(|_| {
        refusal(
            "implementation_encoding",
            "work.identity",
            "work field exceeds the encoding bound",
        )
    })?;
    bytes.extend(length.to_be_bytes());
    bytes.extend(value.as_bytes().iter().copied());
    Ok(())
}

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

pub(super) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}
