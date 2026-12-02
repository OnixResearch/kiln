//! Deterministic Kiln-owned implementation-attempt state machine.
//!
//! Kiln owns the global claim, monotonic fence, attempt budget, supersession and
//! disposition. Execution, workflow-node cancellation and workspace lifecycle
//! belong to a provider (Lattice). This module is pure: callers persist the
//! serializable ledger through the existing journal/outbox boundary and deliver
//! provider observations back with the fence.
//!
//! Work identity, work version, attempt identity, workflow run and candidate
//! identity remain distinct. A stale fence is never admitted, even if the old
//! process still runs.

mod close;
mod model;
mod ops;
mod outbox;
#[cfg(test)]
mod tests;

pub use model::{
    ATTEMPT_SCHEMA, AttemptLedger, AttemptPhase, DEFAULT_LEASE_MS, DISPATCH_SCHEMA,
    DispatchReservation, FailureClass, ImplementationAttempt, MAX_LEASE_MS,
    PreparePublicationInput, RecordVerificationInput, SupersessionRule,
};
pub use outbox::{
    FrozenRequest, TransportLaunch, TransportLaunches, TransportRequests, TransportStart,
};
