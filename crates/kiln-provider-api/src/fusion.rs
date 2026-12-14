//! Semantic merge checker producer port.
//!
//! Language-owned checkers (for example the Octet Rust producer or the Noble checker) implement
//! this port in their own shells. This repository admits only a fixture producer; no production
//! producer, receipt profile, or required production gate is claimed.

// r[impl kiln.semantic_merge.dispatch]
pub trait SemanticCheckerPort {
    /// Exact producer, checker and toolchain identity this port runs.
    fn producer(&self) -> &kiln_review_core::semantic_merge::CheckerIdentity;

    /// Runs one bounded, cancellable check for exactly one attempt.
    fn check(
        &mut self,
        request: &kiln_review_core::semantic_merge::CheckerRequest,
        cancellation: &core::sync::atomic::AtomicBool,
    ) -> crate::PortResult<kiln_review_core::semantic_merge::CheckerObservation>;
}

/// Dispatches one attempt after refusing a producer substitution, before any external effect.
// r[impl kiln.semantic_merge.dispatch]
pub fn dispatch_semantic_check<P: SemanticCheckerPort>(
    port: &mut P,
    request: &kiln_review_core::semantic_merge::CheckerRequest,
    cancellation: &core::sync::atomic::AtomicBool,
) -> crate::PortResult<kiln_review_core::semantic_merge::CheckerObservation> {
    if port.producer() != &request.request.request().checker {
        return Err(crate::PortFailure::Domain(kiln_types::Diagnostic::new(
            "semantic_checker_substitution",
            "semantic_merge.binding.checker",
            "checker port runs a producer other than the admitted checker",
        )));
    }
    port.check(request, cancellation)
}

/// Classifies a producer-port failure into the outcome Kiln records for the attempt.
#[must_use]
pub const fn producer_failure(
    failure: &crate::PortFailure,
) -> kiln_review_core::semantic_merge::ProducerFailure {
    match failure {
        crate::PortFailure::TimedOut(_) => {
            kiln_review_core::semantic_merge::ProducerFailure::TimedOut
        }
        crate::PortFailure::Cancelled(_) => {
            kiln_review_core::semantic_merge::ProducerFailure::Cancelled
        }
        crate::PortFailure::Domain(_)
        | crate::PortFailure::Infrastructure(_)
        | crate::PortFailure::Retryable(_)
        | crate::PortFailure::Unknown(_) => {
            kiln_review_core::semantic_merge::ProducerFailure::ToolError
        }
    }
}
