#![no_std]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

extern crate alloc;

pub mod build;
pub mod ci_scheduler;
pub mod commit_derivation;
pub mod convergence;
pub mod discovery;
pub mod domain;
pub mod evidence_transfer;
pub mod failure_triage;
pub mod fair_admission;
pub mod forge_adapter;
pub mod forge_projection;
pub mod gating;
pub mod interchange;
pub mod inventory;
pub mod mneme_preflight;
pub mod mneme_recall;
pub mod monorepo;
pub mod nix_ci;
pub mod operations;
pub mod parity_cutover;
pub mod paths;
pub mod preview;
pub mod provider;
pub mod remote;
pub mod replay_train;
pub mod repository_catalog;
pub mod semantic_cutoff;
pub mod source;
pub mod source_graph;
pub mod speculative_train;
pub mod task_ops;
pub mod trigger;
pub mod trigger_filter;
pub mod untrusted;
pub mod vein_ratchet;
pub mod workflow;

#[doc(hidden)]
pub mod authority_types;
#[doc(hidden)]
pub mod ci_facts;
#[doc(hidden)]
pub mod component_version;
#[doc(hidden)]
pub mod workspace_pin;

#[doc(hidden)]
pub use kiln_types as types;

#[cfg(test)]
pub(crate) fn test_content_id(seed: &str) -> crate::types::ContentId {
    use alloc::string::ToString;
    crate::types::ContentId::from_blake3_hex(blake3::hash(seed.as_bytes()).to_hex().to_string())
        .unwrap_or_else(|_| unreachable!())
}
