#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::wildcard_enum_match_arm,
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation
    )
)]

mod adapter;
pub mod cas_transfer;
pub mod causal_diff;
pub mod commit_derivation;
pub mod fleet_scheduler;
pub mod hyperstore_gate;
pub mod mantlepkgs;
mod mapping;
pub mod noble_proof_chain;
mod profile;
mod realize;
pub mod reproducibility;
mod runtime;
pub mod wasm_pack_commit;
pub mod wire;

pub use adapter::MantleAdapter;
pub use cas_transfer::{
    DEFAULT_MANTLE_CAS_IROH_PORT, DEFAULT_MANTLE_STORE_PREFIX, DirectLanIrohPeer,
    MANTLE_CAS_IROH_ALPN, MAX_CAS_JSON_OUTPUT_BYTES, MAX_CAS_STORE_PATHS, MAX_LOCAL_PATH_BYTES,
    MAX_PEER_URI_BYTES, MAX_STORE_NAME_BYTES, MAX_STORE_PATH_BYTES, MAX_TRUSTED_KEY_BYTES,
    MAX_TRUSTED_PUBLIC_KEYS, MantleCasPullStoreRequest, MantleCasPullStoreSummary,
    MantleCasPushStoreRequest, MantleCasPushStoreSummary, MantleCasStoreOptions,
    MantleCasTransferError, MantleStoreAddPathRequest, MantleStoreAddPathSummary,
    NIX_COMPAT_STORE_PREFIX, mantle_cas_pull_store, mantle_cas_pull_store_argv,
    mantle_cas_push_store, mantle_cas_push_store_argv, mantle_store_add_path,
    mantle_store_add_path_argv, parse_mantle_cas_pull_store_output,
    parse_mantle_cas_push_store_output, parse_mantle_store_add_path_output, validate_blake3_hex,
    validate_local_path, validate_store_name, validate_store_path, validate_store_prefix,
};
pub use causal_diff::{
    CacheMissCausalDiff, CausalDiffEntry, CausalDiffError, DerivationFingerprint, DiffSide,
    MAX_CAUSAL_DIFF_ENTRIES, MAX_FINGERPRINT_MAP_ENTRIES,
};
pub use commit_derivation::{
    BLAKE3_HEX_LEN, COMMIT_DERIVATION_DRV_DOMAIN, COMMIT_DERIVATION_RECEIPT_DOMAIN,
    COMMIT_DERIVATION_SCHEMA, CommitDerivationError, CommitDerivationIndex, CommitDerivationInput,
    CommitDerivationMode, CommitDerivationReceipt, CommitDerivationRecord, DerivationRebasePlan,
    FodInferenceProvenance, MAX_DERIVATION_PARENTS, MAX_KNOWN_TREE_INDEX_ENTRIES,
    MAX_REBASE_CHAIN_STEPS, MAX_SAMPLER_PARAMS_BYTES, RebasePolicy, RebaseReplayStep,
    RebaseStepDisposition, execute_derivation_rebase, is_canonical_blake3_hex,
    plan_derivation_rebase, verify_replayed_tree_id,
};
pub use fleet_scheduler::{
    BuildTargetTriple, BuilderHealth, CompileUnitKind, DEFAULT_CACHE_AFFINITY_WEIGHT,
    DEFAULT_DRF_HEADROOM_WEIGHT, DEFAULT_LIQUID_BAO_WARMTH_WEIGHT, DEFAULT_LIQUID_FALLBACK_COUNT,
    DEFAULT_LIQUID_HEADROOM_WEIGHT, DEFAULT_LIQUID_LINK_BANDWIDTH_WEIGHT,
    DerivationPlacementRequest, FleetBuilderCandidate, FleetMantleScheduler, FleetSchedulerPolicy,
    LINK_BANDWIDTH_CEILING_MBPS, LinkFabricTier, LiquidBuildDispatchPlan, LiquidBuildDispatcher,
    LiquidBuildPolicy, LiquidBuildUnitRequest, MAX_CROSS_TARGETS_PER_BUILDER,
    MAX_FALLBACK_CANDIDATES, MAX_FLEET_CANDIDATES, MAX_PLACEMENT_INPUTS,
    MAX_SUPPORTED_SYSTEMS_PER_BUILDER, MAX_WARM_INPUTS_PER_BUILDER, MOLTEN_COMPUTE_OFFER_SCHEMA,
    MoltenComputeOfferSnapshot, PlacementDecision, PlacementError, RankedBuilderAssignment,
};
pub use hyperstore_gate::{
    EvalDaemonBindingEvidence, HYPERSTORE_DELTA_ALPN, HYPERSTORE_GATE_DIGEST_DOMAIN,
    HYPERSTORE_MAX_QUIC_CONCURRENCY, HYPERSTORE_MIN_QUIC_CONCURRENCY,
    HYPERSTORE_PROMOTION_GATE_SCHEMA, HYPERSTORE_QUORUM_STATUS_ATTESTED,
    HYPERSTORE_QUORUM_STATUS_DIVERGED, HYPERSTORE_QUORUM_STATUS_INSUFFICIENT,
    HYPERSTORE_TRUST_KERNEL_SCHEMA, HyperstoreGateFailure, HyperstorePromotionGateDecision,
    HyperstorePromotionGateInput, HyperstorePromotionGatePolicy, HyperstoreReproDiffDiagnostic,
    HyperstoreTrustKernelReceipt, HyperstoreTrustKernelTarget, MAX_CANONICALIZED_FORMATS,
    MAX_TRUST_KERNEL_RECEIPTS, PERTURB_VERDICT_REPRODUCIBLE, PerturbGateEvidence,
    QuicDeltaSyncEvidence, REQUIRED_CROSS_ARCH_SYSTEMS, REQUIRED_NOSTD_TRUST_KERNEL_CRATES,
    REQUIRED_PERTURBATION_AXES, RmetaAbiAndCanonEvidence, SPACEWASM_MOLTEN_ABI_BUNDLE,
    TRUST_KERNEL_CONSUMPTION_SCHEMA, TrustKernelConsumptionBundle, TrustKernelConsumptionVerdict,
    TrustKernelPackagingBoundary, evaluate_hyperstore_promotion_gate,
    verify_nostd_trust_kernel_consumption,
};
pub use mantlepkgs::{
    MANTLEPKGS_CATALOG_LOCK_SCHEMA, MANTLEPKGS_CATALOG_SCHEMA, MANTLEPKGS_CONVERSION_MODE,
    MANTLEPKGS_MANIFEST_SCHEMA, MANTLEPKGS_SOURCE_POLICY_MODE, MANTLEPKGS_SYSTEM_X86_64_LINUX,
    MANTLEPKGS_TARGET_STORE_PREFIX, MAX_MANTLEPKGS_IDENTIFIER_BYTES, MAX_MANTLEPKGS_JSON_BYTES,
    MAX_MANTLEPKGS_PACKAGES, MAX_MANTLEPKGS_PATH_BYTES, MantlepkgsArtifactBinding,
    MantlepkgsBuildRequest, MantlepkgsCatalog, MantlepkgsCatalogBlocker, MantlepkgsCatalogLock,
    MantlepkgsCatalogLockCohort, MantlepkgsCliOptions, MantlepkgsCommandObservation,
    MantlepkgsError, MantlepkgsGenerateRequest, MantlepkgsLockPackageEntry,
    MantlepkgsPackageDisposition, MantlepkgsPlanRequest, MantlepkgsPlannedPackage,
    MantlepkgsPrepareSourcesRequest, MantlepkgsSourceLock, MantlepkgsValidateRequest,
    MantlepkgsVerifyRequest, ResolvedMantlepkgsPackage, build_build_invocation,
    build_generate_invocation, build_plan_invocation, build_prepare_sources_invocation,
    build_validate_invocation, build_verify_invocation, mantlepkgs_build, mantlepkgs_generate,
    mantlepkgs_plan, mantlepkgs_prepare_sources, mantlepkgs_validate, mantlepkgs_verify_catalog,
    parse_and_validate_catalog_json, parse_and_validate_catalog_lock_json,
    resolve_buildable_package, validate_catalog, validate_catalog_lock,
    validate_target_store_prefix,
};
pub use noble_proof_chain::{
    DEFAULT_LEANEXPORT_MAX_CHUNK_BYTES, LEANEXPORT_MANIFEST_ROOT_DOMAIN, LeanexportChunkManifest,
    LeanexportChunkStore, MAX_LEANEXPORT_CHUNKS, NOBLE_PROOF_CHAIN_LINK_DOMAIN,
    NOBLE_PROOF_CHAIN_SCHEMA, NobleProofChainError, NobleProofChainLinkInput,
    NobleProofCommitChainLink, TripleKernelAttestation, chunk_leanexport_newline_aligned,
    reassemble_leanexport_verified, record_noble_proof_chain_link,
    verify_floating_npkg_early_cutoff, verify_noble_proof_chain_link,
};
pub use profile::*;
pub use realize::*;
pub use reproducibility::{
    DualHostReproducibilityProof, ED25519_PUBLIC_KEY_BYTES, ED25519_PUBLIC_KEY_HEX_CHARS,
    ED25519_SIGNATURE_BYTES, ED25519_SIGNATURE_HEX_CHARS, HostBuildAttestation,
    MANTLE_ATTESTATION_SIGNATURE_DOMAIN, MANTLE_BUILDER_ATTESTATION_SCHEMA,
    MANTLE_QUORUM_RECEIPT_DOMAIN, MANTLE_QUORUM_RECEIPT_SCHEMA, MAX_MANTLE_ATTESTATIONS,
    MAX_MANTLE_QUORUM_BUILDERS, MAX_MANTLE_QUORUM_IDENTIFIER_BYTES,
    MAX_REPRODUCIBILITY_ATTESTATIONS, MIN_MANTLE_QUORUM_BUILDERS, MantleBuilderAttestation,
    MantleBuilderAttestationPayload, MantleQuorumFailure, MantleQuorumPolicy, MantleQuorumReceipt,
    MantleQuorumVerification, MantleTrustedBuilder, ProvenanceChainSummary, ReproducibilityError,
    ReproducibilityVerdict, canonical_mantle_attestation_signing_bytes,
    compute_mantle_quorum_receipt_digest, evaluate_mantle_quorum_attestations,
    sign_mantle_builder_attestation, to_host_build_attestations, verify_mantle_quorum_receipt,
};
pub use runtime::{BoundedMantleRuntime, MantleProcessOutput, MantleRuntime, ProcessInvocation};
pub use wasm_pack_commit::{
    CrossArchReplayVerdict, WASM_PACK_COMMIT_SCHEMA, WASM_PACK_OPERATION_INTERFACE, WasmPackArch,
    WasmPackCommitError, WasmPackCommitRecipeV1, WasmPackExecutionAttestation, WasmPackKind,
    is_locked_b3_ref, verify_wasm_pack_commit_replay,
};

#[cfg(test)]
mod fault_tests;
#[cfg(test)]
mod tests;
