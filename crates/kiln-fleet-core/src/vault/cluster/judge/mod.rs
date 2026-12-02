//! Separated `@verifier` repair loop bound to exact candidate commits.

mod alpha;
mod beta;

pub use alpha::{SubmitVerdictInput, VerdictDecision, VerdictOutcome, VerifierVerdict};
pub use beta::submit_verdict;
