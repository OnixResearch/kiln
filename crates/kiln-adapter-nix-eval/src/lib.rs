#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

mod adapter;
mod mapping;
mod onix;
mod onix_pins;
mod profile;
mod runtime;
mod stream;
mod wire;

pub use adapter::NixEvalAdapter;
pub use mapping::{CohortManifest, admit_cohort_manifest, admit_plan, gc_root_directory};
pub use stream::{
    StreamProcessExit, StreamRunMetrics, StreamingDecoderConfig, StreamingDiscoveryOutcome,
    StreamingNixEvalDecoder, stream_nix_eval_bytes,
};
pub use onix::{
    ONIX_API_PATCH_BLAKE3, ONIX_DERIVATIONS_PATCH_BLAKE3, ONIX_EVALUATOR_KIND,
    ONIX_EVALUATOR_NAR_HASH, ONIX_EVALUATOR_REVISION, ONIX_EXECUTABLE_BLAKE3, ONIX_EXECUTABLE_PATH,
    ONIX_FORK_NAR_HASH, ONIX_FORK_REVISION, ONIX_HOST_ABI_SOURCE_SYMBOL, ONIX_LINKED_COMPONENTS,
    ONIX_PLUGIN_BLAKE3, ONIX_PLUGIN_PATH, ONIX_PROFILE, ONIX_REQUIRED_FEATURES, ONIX_ROOT_SELECTOR,
    OnixProvenance, OnixSourceBinding, onix_cohort, onix_provenance,
};
pub use onix_pins::{
    ONIX_FIXTURE_REVISION, ONIX_MANIFEST_BLAKE3, ONIX_MANIFEST_PATH, ONIX_SOURCE_BLAKE3,
    ONIX_SOURCE_PATH,
};
// r[impl kiln.nix_eval_jobs.nonclaims]
pub use profile::{
    COHORT_MANIFEST_SCHEMA, NixEvalLimits, NixEvalPolicy, NixEvalProfile, NixEvalRuntimeBinding,
    ONIX_REQUIRED_NON_CLAIMS, PINNED_ADAPTER_VERSION, PINNED_BOUNDED_EXEC_LICENSE,
    PINNED_BOUNDED_EXEC_REVISION, PINNED_BOUNDED_EXEC_SOURCE, PINNED_COHORT_MANIFEST_BLAKE3,
    PINNED_COHORT_MANIFEST_PATH, PINNED_EXECUTABLE_BLAKE3, PINNED_EXECUTABLE_PATH,
    PINNED_NIX_REVISION, PINNED_NIX_SOURCE, PINNED_NIX_VERSION, PINNED_NIXPKGS_REVISION,
    PINNED_PLATFORM, PINNED_SOURCE_VERSION, PINNED_UPSTREAM_LICENSE, PINNED_UPSTREAM_REVISION,
    PINNED_UPSTREAM_SOURCE, REQUIRED_NON_CLAIMS, admit_profile,
};
pub use runtime::{BoundedNixEvalRuntime, NixEvalProcessOutput, NixEvalRuntime, ProcessInvocation};
pub use wire::{IncrementalDecoder, StreamAdmission};

#[cfg(test)]
mod tests;
