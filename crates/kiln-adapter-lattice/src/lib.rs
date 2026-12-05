mod adapter;
pub mod coevolution_receipt;
pub mod compute_inventory;
mod implementation;
pub mod lineage;
mod mapping;
mod profile;
pub mod projected_workspace;
pub mod request_network;
#[cfg(target_os = "linux")]
mod unix;
#[cfg(target_os = "linux")]
pub mod worker;
pub mod worker_inventory;
pub mod workflow_intent;
pub mod workflow_revision_slots;

pub use adapter::LatticeAdapter;
pub use coevolution_receipt::{
    CoevolutionArmProof, CoevolutionReceiptVerdict, CoevolutionRepoKind,
    LatticeCoevolutionReceipt, verify_coevolution_receipt,
};
pub use implementation::{
    admit_implementation_request, dispatch_implementation_request, recover_implementation_request,
};
pub use mapping::{accepted_observation, admitted_observation, lower_request};
pub use profile::{
    LatticeAdapterLimits, LatticeProfile, PINNED_LATTICE_CONTRACT_LICENSE,
    PINNED_LATTICE_CONTRACT_SCHEMA, PINNED_LATTICE_GRAPH_SCHEMA, PINNED_LATTICE_OBSERVATION_SCHEMA,
    PINNED_LATTICE_PLATFORM, PINNED_LATTICE_REVISION, PINNED_LATTICE_SOURCE, admit_profile,
};
#[cfg(target_os = "linux")]
pub use unix::UnixWorkflowExchange;

#[cfg(test)]
mod tests;
