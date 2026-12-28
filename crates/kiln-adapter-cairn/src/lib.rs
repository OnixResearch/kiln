pub mod acceptance;
mod adapter;
pub mod campaign;
pub mod convergence;
pub mod governance_fabric;
pub mod implementation;
pub mod lifecycle_observation;
mod machine;
mod mapping;
mod profile;
pub mod recipe_gate;
mod runtime;
pub mod selected_work;
pub mod ship_gate;

pub use adapter::CairnAdapter;
pub use governance_fabric::{
    CairnGovernanceError, CommutativeSyncVerdict, FLOATING_SYNC_SCHEMA, FloatingSpecFragment,
    FloatingSyncCutoffVerdict, FloatingSyncDerivation, PinnedWasmCairnPackSpec,
    RepoPinnedWasmCairnLock, WASM_CAIRN_INTERFACE, WASM_CAIRN_PACK_SCHEMA,
    compute_commutative_floating_specs_digest, evaluate_cairn_replay_evidence_transfer,
    evaluate_floating_cairn_sync_with_cutoff, is_locked_b3_cairn_pack,
    resolve_repo_pinned_wasm_cairn_pack, validate_pinned_wasm_cairn_pack,
    verify_commutative_floating_cairn_sync,
};
pub use profile::*;
pub use recipe_gate::{
    CairnRecipeReadinessReport, admit_recipe_verification_receipt_json,
    evaluate_cairn_recipe_readiness, evaluate_cairn_recipe_receipts_json,
};
pub use runtime::{BoundedCairnRuntime, CairnProcessOutput, CairnRuntime, ProcessInvocation};
pub use ship_gate::{CairnShipGateInput, CairnShipVerdict, evaluate_cairn_ship_gate};

#[cfg(test)]
mod tests;
