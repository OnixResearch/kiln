//! Versioned implementation-work admission and backlog ledger.

mod check;
mod encode;
mod model;
mod query;
mod store;
#[cfg(test)]
mod suite;

pub use model::{
    AcceptanceObligation, AdmissionDecision, BlockReason, Eligibility, Enrollment,
    IMPLEMENTATION_WORK_SCHEMA, ImplementationWork, MAX_ACCEPTANCE, MAX_ACTOR_BYTES, MAX_ALIASES,
    MAX_ATTEMPTS_BOUND, MAX_DEPENDENCIES, MAX_EFFECTS, MAX_MINUTES_PER_ATTEMPT,
    MAX_OBLIGATION_BYTES, MAX_OUTCOME_BYTES, MAX_PATH_BYTES, MAX_PATHS, MAX_REPOSITORY_BYTES,
    MAX_TITLE_BYTES, RankedWork, SourceMapping, SourceRef, TerminalPolicy, WorkBudget,
    WorkSourceKind,
};
pub use store::WorkLedger;

pub(crate) fn refusal(code: &str, field: &str, message: &str) -> crate::types::Diagnostic {
    crate::types::Diagnostic::new(code, field, message)
}

pub(crate) fn push_str(
    bytes: &mut impl core::iter::Extend<u8>,
    value: &str,
) -> crate::types::CoreResult<()> {
    encode::push_str(bytes, value)
}

pub(crate) fn content_identity(bytes: &[u8]) -> crate::types::CoreResult<crate::types::ContentId> {
    encode::content_identity(bytes)
}
