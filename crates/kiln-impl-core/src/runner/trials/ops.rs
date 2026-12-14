mod facts;
mod fence;
mod intake;
mod lease;
mod release;
mod stage;
mod wire;

#[cfg(test)]
pub(super) fn attempt_identity(
    canonical_key: &crate::types::ContentId,
    ordinal: u8,
    fence: u64,
) -> crate::types::CoreResult<crate::types::ContentId> {
    lease::derive_identity(canonical_key, ordinal, fence)
}

pub(super) use lease::push;

pub(super) fn bounded_cause(cause: &str) -> crate::types::CoreResult<alloc::string::String> {
    lease::bounded_cause(cause)
}

pub(super) use crate::refusal;
