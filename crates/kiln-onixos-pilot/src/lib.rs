#![forbid(unsafe_code)]

mod auth;
mod coordinator;
pub mod intent_recipe;
pub mod mantlepkgs_catalog;
pub mod multi_kernel_fleet;
pub mod observation;
pub mod probe;
pub mod service_bundle;
mod storage;

use kiln_adapter_aspen::AspenRuntimeProfile;
use kiln_ci_core::build::{BuildEffectPlan, BuildEvaluationObservation};
use kiln_ci_core::discovery::{DiscoveryEffectPlan, DiscoveryObservation};
use kiln_provider_api::TriggerRequest;
use kiln_types::{Alias, AttemptId, ContentId, RunId};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

pub use auth::{authenticate, keygen, now_unix, prepare_request, sign};
pub use coordinator::{PilotJournal, reconcile, replay, start};
pub use intent_recipe::{
    FLEET_INTENT_REBASE_PLAN_SCHEMA, FleetIntentRebasePlan, HOST_INVENTORY_SNAPSHOT_SCHEMA,
    HostInventorySnapshot, HostRebaseOutcome, HostRecord, HostSelector, HostTransformSpec,
    IntentRecipeError, ONIXOS_INTENT_RECIPE_SCHEMA, OnixosIntentRecipeV1, STANDARD_HOST_CLASSES,
    compute_transform_digest, evaluate_fleet_intent_rebase,
};
pub use mantlepkgs_catalog::{
    MAX_ONIXOS_IDENTIFIER_BYTES, MAX_ONIXOS_MANTLEPKGS_BINDINGS, MantlepkgsPackageBinding,
    MantlepkgsPolicyError, ONIXOS_MANTLEPKGS_POLICY_SCHEMA, ONIXOS_MANTLEPKGS_STORE_PREFIX,
    OnixosMantlepkgsPolicy, build_service_bundle_from_mantlepkgs, resolve_logical_package,
    validate_mantlepkgs_policy, validate_package_binding,
};
pub use multi_kernel_fleet::{
    CohortBeforeMetalProof, CohortBootNodeReceipt, FirewallBackend, FleetBoundApproval,
    FleetExecutionBrake, FleetTargetArch, FleetTransitionCommand, FleetTransitionKind,
    GENERATION_SEAL_FAIL_MARKER, GENERATION_SEAL_ZERO_EXCLUSION_MARKER, GenerationSealStatus,
    MULTI_KERNEL_FLEET_MANIFEST_SCHEMA, MantleFleetModuleInvariant, MnemeAgentClientInvariant,
    MultiArchFleetManifest, MultiArchHostManifest, MultiKernelFleetError,
    MultiKernelLoweringReceipts, ONIX_DEPLOY_ADMISSION_RECEIPT_SCHEMA, OnixDeployAdmissionReceipt,
    OnixDeployAdmissionRequest, WAVE10_COHORT_WAVE_ID, admit_multi_kernel_onix_deploy,
    compute_admission_receipt_digest, compute_fleet_transition_effect_digest,
    verify_onix_deploy_admission_receipt,
};
pub use service_bundle::{
    AtomicSwapReport, BundleSwapEffect, BundleSwapError, BundleSwapEvent, BundleSwapState,
    BundleSwapStateMachine, MANTLE_STORE_PREFIX, MantleServiceBundle, SERVICE_BUNDLE_SCHEMA,
    apply_atomic_bundle_swap,
};
pub use storage::{JournalLock, load_json, publish_new};
pub type Result<T, E = String> = std::result::Result<T, E>;
pub const PROFILE_SCHEMA: &str = "kiln.onixos-pilot.profile.v1";
pub const REQUEST_SCHEMA: &str = "kiln.onixos-pilot.operator-request.v1";
pub const WORKER_RESULT_SCHEMA: &str = "kiln.onixos-pilot.worker-result.v1";
pub const MAX_CONFIG_BYTES: usize = 4 * 1024 * 1024;
pub const KEY_BYTES: usize = 32;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotProfile {
    pub schema: String,
    pub allowed_operator_keys: Vec<String>,
    pub cohort_identity: ContentId,
    pub source_uri: String,
    pub source_identity: ContentId,
    pub job_identity: ContentId,
    pub selected_task: Alias,
    pub max_request_age_seconds: u64,
    pub max_request_bytes: usize,
    pub max_journal_bytes: usize,
    pub max_journal_records: usize,
    pub socket_path: PathBuf,
    pub transport_timeout_seconds: u64,
    pub maximum_frame_bytes: usize,
    pub runtime_profile: AspenRuntimeProfile,
    pub discovery_plan: DiscoveryEffectPlan,
    pub build_plan: BuildEffectPlan,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OperatorRequest {
    pub schema: String,
    pub issued_at_unix: u64,
    pub expires_at_unix: u64,
    pub cohort_identity: ContentId,
    pub source_uri: String,
    pub source_identity: ContentId,
    pub job_identity: ContentId,
    pub pilot_profile_identity: ContentId,
    pub runtime_profile_identity: ContentId,
    pub run_id: RunId,
    pub attempt_id: AttemptId,
    pub trigger: TriggerRequest,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedRequest {
    pub request: OperatorRequest,
    pub public_key: String,
    pub signature: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkerResult {
    pub schema: String,
    pub job_identity: ContentId,
    pub source_uri: String,
    pub discovery_plan: DiscoveryEffectPlan,
    pub discovery_observation: DiscoveryObservation,
    pub build_plan: Option<BuildEffectPlan>,
    pub build_observation: Option<BuildEvaluationObservation>,
}

pub fn identity<T: Serialize>(value: &T) -> Result<ContentId> {
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    ContentId::from_blake3_hex(blake3::hash(&bytes).to_hex().to_string())
        .map_err(|error| format!("identity: {error:?}"))
}

impl PilotProfile {
    pub fn admit(&self) -> Result<kiln_adapter_aspen::AdmittedAspenRuntimeProfile> {
        if self.schema != PROFILE_SCHEMA
            || self.allowed_operator_keys.is_empty()
            || self.max_request_age_seconds == 0
            || self.max_request_bytes == 0
            || self.max_request_bytes > MAX_CONFIG_BYTES
            || self.max_journal_bytes == 0
            || self.max_journal_bytes > MAX_CONFIG_BYTES
            || self.max_journal_records == 0
            || self.transport_timeout_seconds == 0
            || self.maximum_frame_bytes == 0
        {
            return Err("invalid pilot profile schema or bounds".into());
        }
        kiln_ci_core::discovery::validate_discovery_plan(&self.discovery_plan)
            .map_err(|error| format!("discovery plan: {error:?}"))?;
        kiln_ci_core::build::validate_build_effect_plan(
            &self.build_plan,
            kiln_types::DEFAULT_MAX_COLLECTION_ITEMS,
        )
        .map_err(|error| format!("build plan: {error:?}"))?;
        if self.discovery_plan.source_identity != self.source_identity
            || self.discovery_plan.build_provider_profile != self.build_plan.provider_profile
            || self.discovery_plan.system != self.build_plan.platform
        {
            return Err("pilot source or provider differs from its admitted plans".into());
        }
        kiln_adapter_aspen::admit_profile(&self.runtime_profile)
            .map_err(|error| format!("runtime profile: {error:?}"))
    }
}
