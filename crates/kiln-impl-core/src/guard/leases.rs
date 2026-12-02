//! Attempt grant lineage: the pure attenuation core for delegated attempt
//! authority (`kiln.attempt-authority-binding.v1`, Kiln #70).
//!
//! A root binding ties one admitted standing-policy ceiling to the exact
//! campaign selection, work version, attempt, fence, holder and #61 budget
//! reservation. An admitted parent binding derives a child only when the
//! verified delegator holds the parent, holds explicit delegation permission
//! and requests a ceiling no broader than the parent's in resource, operation,
//! audience, lifetime, disclosure route and remaining delegation depth. A child
//! never crosses from coding authority into verification or publication
//! authority.
//!
//! Currentness walks the whole lineage: a revoked or expired ancestor, a moved
//! authority generation, a stale revocation view or a replaced fence
//! invalidates every descendant.
//!
//! This module decides over explicit facts. It never mints, signs, stores,
//! revokes or resolves a token, and a binding holds proof references only, never
//! token bytes. The shell persists an [`AdmittedGrant`] as the issuance intent
//! with its #61 reservation, mints the UCAN, and records the proof reference
//! with [`AdmittedGrant::issue`].

mod cap;
mod policy;
mod record;
mod shape;
mod slots;
#[cfg(test)]
mod spec;
mod vocab;

pub use kiln_ci_core::authority_types::{
    GRANT_ISSUANCE_EXPLANATION_SCHEMA, GRANT_REF_HEX_CHARS, GrantLifecyclePhase, GrantRole,
    MAX_CONCURRENT_CHILDREN_PER_PARENT, MAX_GRANT_DEPTH, MAX_REDACTED_DENIAL_BYTES,
    RedactedGrantExplanation, format_grant_ref_digest, is_redacted_token,
    sanitize_redacted_denial_code,
};

pub use cap::{AuthorityCeiling, CeilingTerms};
pub use policy::{
    ChildGrantRequest, CurrentFacts, DelegationFacts, RootFacts, RootGrantRequest, admit_child,
    admit_root, check_current,
};
pub use record::{AdmittedGrant, AttemptAuthorityBinding, AttemptLineage, GrantBudget};
pub use slots::{
    ChildConcurrencyLimit, ChildConcurrencyState, ChildGrantError, admit_child_with_concurrency,
};
pub use vocab::{
    ATTEMPT_AUTHORITY_BINDING_SCHEMA, LineageError, LineageRefusal, MAX_DISCLOSURE_ROUTES,
    MAX_GRANT_LINEAGE,
};
