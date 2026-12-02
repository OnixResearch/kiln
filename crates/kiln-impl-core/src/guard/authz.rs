//! Closed protected-operation authority coverage.
//!
//! Every protected path in the selected implementation profile maps to exactly one
//! reviewed Basalt operation, one enforcement owner, one effect class and the
//! candidate rule. This module admits and reports that mapping; it never verifies
//! authority, resolves credentials, executes work or performs an effect.
//!
//! An unmapped path or operation denies. No operation implies another: claim,
//! dispatch and submission authority never stand in for verification, publication,
//! integration or lifecycle authority.

mod catalog;
mod compat;
mod envelope;
mod matrix;
mod routes;
#[cfg(test)]
mod spec;
mod verdict;

pub use kiln_ci_core::authority_types::{
    AUTHORITY_DIGEST_BYTES, AUTHORITY_NONCE_BYTES, AUTHORITY_SIGNATURE_BYTES, AttemptCurrentness,
    AuthorityCredential, AuthorityProfile, AuthorityProvenance, AuthoritySessionId,
    MAX_AUTHORITY_FIELD_BYTES, MAX_AUTHORITY_REFERENCE_BYTES, MAX_AUTHORITY_TOKEN_BYTES,
    ProtectedOperation, valid_authority_text,
};

pub use catalog::{
    EntryClass, EntryPoint, MAX_ENTRY_ITEM_BYTES, MAX_ENTRY_POINTS, entry_point_roles,
    validate_entry_points,
};
pub use compat::{LocalOperatorAuthority, MAX_AUTHORITY_SESSIONS};
pub use envelope::{
    AuthorityRequest, AuthoritySelection, HolderInvocationSigner,
    IMPLEMENTATION_AUTHORITY_DECISION_SCHEMA, IMPLEMENTATION_AUTHORITY_PAYLOAD_SCHEMA,
    INCARNATION_SCHEMA, MAX_AUTHORITY_DECISIONS, NO_EXPECTED_TARGET, PRE_LAUNCH_INCARNATION,
    incarnation_identity, payload_digest_v2,
};
pub use matrix::{
    AuthorityEffect, COVERAGE, CoverageEntry, EnforcementBoundary, IMPLEMENTATION_AUTHORITY_SCHEMA,
    MAX_OWNER_PATH_BYTES, coverage, coverage_for_path, validate_coverage,
};
pub use routes::{ENTRY_POINTS, FLEET_API, IMPLEMENTER_CLI};
pub use verdict::{
    AllowedDecisionInput, AuthorityDecision, AuthorityDenialReason, ProtectedAuthority,
};
