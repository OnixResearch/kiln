//! Kiln-owned adapter contracts for the Aspen runtime backend.
//!
//! Pure profile, identity, callback, state, durability, content, and effect
//! mappings stay separate from transport, storage, and callback process shells.
//! Kiln retains CI meaning. Aspen supplies only the exact admitted runtime
//! mechanisms represented by these ports.

#![forbid(unsafe_code)]

pub mod composition;
pub mod content;
pub mod durability;
pub mod effects;
pub mod fleet_replication;
pub mod identity;
pub mod job_dag_dataspace;
pub mod mantle_cas;
pub mod policy_rebase;
pub mod profile;
pub mod projected_manifests;
pub mod protocol;
pub mod provider;
pub mod raft_cluster;
pub mod service;
pub mod silicon_to_world;
pub mod transport;
pub mod world_replay_gate;

#[cfg(test)]
mod tests;

pub use composition::*;
pub use content::*;
pub use durability::*;
pub use effects::*;
pub use identity::*;
pub use mantle_cas::*;
pub use policy_rebase::*;
pub use profile::*;
pub use projected_manifests::*;
pub use protocol::*;
pub use provider::*;
pub use service::*;
pub use silicon_to_world::*;
pub use transport::*;
pub use world_replay_gate::*;
