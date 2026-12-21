mod agent_guidance;
mod budget_gates;
mod developer_loop;
mod document_collaboration;
mod error;
mod fields;
mod function_address;
mod generated_agent_workflow;
mod lifecycle_store;
mod machine;
mod nominal_identity;
mod parser;
mod runtime_evidence;
mod schema_compatibility;
mod slices;
mod stack_provenance;
mod steel;
mod traceability;
mod types;

pub use budget_gates::{
    capability_payload_budget_policy, evaluate_capability_payload_budget,
    evaluate_evidence_size_budget, evidence_size_budget_policy,
    extract_capability_payload_change_input, nix_source_filter_allowlist, ArchiveEvidenceFileEntry,
    CapabilityPayloadBudgetCheckResult, CapabilityPayloadBudgetPolicy,
    CapabilityPayloadBudgetReport, CapabilityPayloadChangeInput, EvidenceSizeBudgetPolicy,
    EvidenceSizeBudgetReport, NixSourceFilterAllowlist, CAPABILITY_PAYLOAD_BUDGET_FIELD,
    CAPABILITY_PAYLOAD_NON_CLAIM, DEFAULT_MAX_ARCHIVE_BYTES, DEFAULT_MAX_ARCHIVE_FILES,
    DEFAULT_MAX_CROSS_REPO_TARGETS, DEFAULT_MAX_FILE_BYTES, EVIDENCE_SIZE_BUDGET_FIELD,
    NIX_SOURCE_FILTER_SCHEMA_V1,
};
pub use error::PolicyError;
pub use lifecycle_store::LIFECYCLE_STORE_POLICY_SCHEMA_V1;
pub use parser::{parse_policy_json, validate_policy_json};
pub use schema_compatibility::{
    classify_policy_schema_compatibility, cli_satisfies_min_cairn_version,
    default_policy_schema_metadata, evaluate_policy_compatibility, extract_min_cairn_version,
    inspect_policy_compatibility, policy_schema_compatibility_diagnostic, policy_schema_metadata,
    PolicyCompatibilityReport, PolicySchemaCompatibilityMetadata, PolicySchemaCompatibilityReport,
    CURRENT_CAIRN_VERSION, CURRENT_POLICY_FIELD_SET_DIGEST,
    CURRENT_POLICY_FIELD_SET_DIGEST_MATERIAL, CURRENT_POLICY_SCHEMA_VERSION,
    DEFAULT_CAIRN_UPGRADE_COMMAND, DEFAULT_POLICY_REFRESH_COMMAND, FIELD_MIN_CAIRN_VERSION,
    POLICY_SCHEMA_METADATA_FIELD,
};
pub use slices::{
    compute_policy_slice_digests, policy_field_domain, unknown_policy_top_level_fields,
    PolicyDomainSlice, PolicyDomainSliceDigests, POLICY_SLICE_ADVISORY, POLICY_SLICE_AGENT,
    POLICY_SLICE_COLLAB, POLICY_SLICE_CORE, POLICY_SLICE_DOMAINS, POLICY_SLICE_EVIDENCE,
    POLICY_SLICE_TRACEABILITY,
};
pub use types::{
    ArtifactSubstancePolicy, ExemptionMarkerPolicy, LifecycleStoreBounds,
    LifecycleStoreLocalStateSchema, LifecycleStoreOpenerProfile, LifecycleStorePolicy,
    LifecycleStoreProjectionPolicy, LifecycleStoreReceiptPolicy,
    LifecycleStoreRootResolutionPolicy, LifecycleStoreWorksetPolicy, Policy, ReceiptSchema,
    SteelOrchestrationPolicy, SteelOrchestrationProfile, TaskMarker, TraceabilityPolicy,
    SUPPORTED_POLICY_VERSION, TASK_IDENTITY_MARKER_ID, TASK_PREDECESSOR_MARKER_ID,
};

#[cfg(test)]
mod tests;
