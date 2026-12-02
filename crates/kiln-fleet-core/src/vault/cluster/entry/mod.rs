//! Bounded delegation and claim admission for swarm workers.
//!
//! Enforces every authority invariant fail-closed:
//! - parent `SwarmEnvelope` containment (zero scope widening),
//! - `max_concurrency` cap over active members,
//! - remaining budget > 0,
//! - `Verifier` read-only invariant (forbidden from holding write scopes or claims),
//! - non-overlapping `Author` write scopes against active swarm authors and the
//!   live `FleetClaimRegistry`.

mod alpha;
mod beta;

pub use alpha::SpawnMemberRequest;
pub use beta::admit_spawn;
