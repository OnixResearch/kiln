// r[impl kiln.admission.host_owner]
// r[impl kiln.admission.host_owner_profile]
//! One explicitly registered host-local resource owner.
//!
//! An operator-reviewed profile (typed Nickel exported to JSON) declares one
//! host's capacity, the repositories and work classes it admits and the finite
//! campaign budget. These pure functions derive the existing fair-admission
//! records from it and decide the owner's reply; the shell persists them through
//! the same ledger transitions every other owner uses. There is no second queue
//! or scheduler.
//!
//! The only capacity this owner can grant is its declared registration, and its
//! only occupancy is the set of reservations the ledger retains for it. It never
//! reports remote, provider or serving capacity. A slot is released only when the
//! attempt ledger shows the holding attempt terminal and resolved and, while
//! its transport facts (a transport start or workflow) say the worker may run,
//! its worker observed stopped (a reconciled termination, a retained candidate
//! or the worker observation recorded from Lattice's complete native result).
//! Supersession, elapsed time, restart and replay never free a slot or refund
//! budget; a reservation with neither dispatch intent nor transport is returned
//! without consumption.

mod intake;
mod queue;
mod reply;
mod schema;
mod settle;
#[cfg(test)]
mod spec;

pub use schema::{
    HostOwnerDecision, HostOwnerLimits, HostOwnerProfile, HostOwnerRegistration,
    HostOwnerRepository, HostOwnerWorkClass, HostReleasePlan, HostReservationPlan,
    MAX_HOST_OWNER_PROJECT_BYTES, MAX_HOST_OWNER_REPOSITORY_BYTES,
};
pub use settle::{host_owner_account_identity, host_owner_governed, is_host_owner_account};
