use std::net::SocketAddr;
use std::path::PathBuf;

use kiln_adapter_lattice::{LatticeAdapterLimits, LatticeProfile, lower_request};
pub use kiln_ci_core::forge_adapter::{AdapterLimits, ConfigEdge};
use kiln_ci_core::workflow::{WorkflowBounds, WorkflowControls, WorkflowEffectClass};
use kiln_forge_shell::profile::{
    CommonProfileFields, ProfileSchema, admit_common_profile, admit_deny_untrusted,
    load_bounded_json_profile,
};
pub use kiln_forge_shell::profile::{
    DATABASE_BUSY_TIMEOUT_MS, MAXIMUM_ACKNOWLEDGEMENT_MS, MAXIMUM_BODY_BYTES, MAXIMUM_HEADER_BYTES,
    MAXIMUM_HTTP_CONNECTIONS, MAXIMUM_PROFILE_BYTES,
};
use kiln_provider_api::PortResult;
use kiln_types::{Alias, ContentId, PolicyId, ProviderProfileId};
use lattice_workflow_transport::{
    PeerPolicy, REQUIRED_NON_CLAIMS as TRANSPORT_NON_CLAIMS, TRANSPORT_PROFILE_SCHEMA,
    TransportLimits, TransportProfile, validate_transport_profile,
};
use serde::{Deserialize, Serialize};

use crate::events::{EventPolicy, admit_event_policy};
use crate::secret::{SecretReference, admit_secret_reference};
use crate::status::{StatusConfig, admit_status_config};

pub const GITEA_PROFILE_SCHEMA: &str = "kiln.gitea-ci.v1";
pub const REQUIRED_NON_CLAIMS: [&str; 6] = [
    "webhook authentication does not prove delivery freshness",
    "replay admission does not prove distributed exactly-once execution",
    "source identity does not prove source trust or workflow correctness",
    "bounded jobs and temporary checkouts do not provide host confinement",
    "Gitea status publication does not replace canonical Kiln CI state",
    "local checks do not prove deployment or release eligibility",
];

const PROFILE_SCHEMA: ProfileSchema = kiln_forge_shell::profile_schema!(
    prefix: "gitea",
    display_name: "Gitea",
    profile_schema: GITEA_PROFILE_SCHEMA,
    required_non_claims: REQUIRED_NON_CLAIMS,
);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigEffectClass {
    Build,
    Test,
}

impl From<ConfigEffectClass> for WorkflowEffectClass {
    fn from(value: ConfigEffectClass) -> Self {
        match value {
            ConfigEffectClass::Build => Self::Build,
            ConfigEffectClass::Test => Self::Test,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigNode {
    pub id: String,
    pub kind: String,
    pub effect_class: ConfigEffectClass,
    pub adapter_kind: String,
    pub operation_identity: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowConfig {
    pub socket_path: PathBuf,
    pub allowed_user_ids: Vec<u32>,
    pub transport_limits: TransportLimits,
    pub adapter_limits: AdapterLimits,
    pub policy_id: String,
    pub provider_profile_id: String,
    pub platform: String,
    pub nodes: Vec<ConfigNode>,
    pub edges: Vec<ConfigEdge>,
    pub controls: WorkflowControls,
    pub bounds: WorkflowBounds,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GiteaConfig {
    pub schema: String,
    pub event_policy: EventPolicy,
    pub listen_address: SocketAddr,
    pub webhook_path: String,
    pub replay_database_path: PathBuf,
    pub maximum_run_records: usize,
    pub maximum_delivery_records: usize,
    pub maximum_record_bytes: usize,
    pub maximum_body_bytes: usize,
    pub maximum_header_bytes: usize,
    pub read_timeout_ms: u64,
    pub write_timeout_ms: u64,
    pub maximum_connections: usize,
    pub worker_poll_interval_ms: u64,
    pub maximum_workflow_polls: usize,
    pub maximum_active_runs: usize,
    pub webhook_secret: SecretReference,
    pub status_secret: SecretReference,
    pub status: StatusConfig,
    pub workflow: WorkflowConfig,
    pub non_claims: Vec<String>,
}

/// A Gitea service configuration that passed reviewed admission.
///
/// Only `admit_config` constructs one; every field is crate-private.
///
/// ```compile_fail
/// # use kiln_adapter_gitea::profile::AdmittedGiteaConfig;
/// let _ = AdmittedGiteaConfig {
///     config: unreachable!(),
///     identity: unreachable!(),
///     pipeline_identity: unreachable!(),
///     lattice: unreachable!(),
///     transport: unreachable!(),
/// };
/// ```
#[derive(Debug)]
pub struct AdmittedGiteaConfig {
    pub(crate) config: GiteaConfig,
    pub(crate) identity: ContentId,
    pub(crate) pipeline_identity: ContentId,
    pub(crate) lattice: LatticeProfile,
    pub(crate) transport: TransportProfile,
}

impl AdmittedGiteaConfig {
    /// Reviewed service configuration.
    pub fn config(&self) -> &GiteaConfig {
        &self.config
    }

    /// Effective adapter identity.
    pub fn identity(&self) -> &ContentId {
        &self.identity
    }

    /// Pipeline identity.
    pub fn pipeline_identity(&self) -> &ContentId {
        &self.pipeline_identity
    }

    /// Reviewed Lattice profile.
    pub fn lattice(&self) -> &LatticeProfile {
        &self.lattice
    }

    /// Reviewed transport profile.
    pub fn transport(&self) -> &TransportProfile {
        &self.transport
    }
}

// r[impl kiln.gitea.profile]
// r[impl kiln.gitea.nonclaims]
pub fn admit_config(config: GiteaConfig) -> PortResult<AdmittedGiteaConfig> {
    admit_event_policy(&config.event_policy)?;
    // r[impl kiln.untrusted.policy]
    // This service has no durable approval surface; untrusted pull requests
    // are refused here exactly as before. Web automation owns `approve`.
    admit_deny_untrusted(
        &PROFILE_SCHEMA,
        config.event_policy.untrusted_pull_requests.is_deny(),
    )?;
    admit_status_config(&config.status)?;
    admit_secret_reference(&config.webhook_secret)?;
    admit_secret_reference(&config.status_secret)?;
    let (identity, pipeline_identity) = admit_common_profile(
        &PROFILE_SCHEMA,
        &CommonProfileFields {
            schema: &config.schema,
            event_owner: &config.event_policy.owner,
            event_repository: &config.event_policy.repository,
            status_owner: &config.status.owner,
            status_repository: &config.status.repository,
            listen_address: config.listen_address,
            webhook_path: &config.webhook_path,
            replay_database_path: &config.replay_database_path,
            workflow_socket_path: &config.workflow.socket_path,
            maximum_run_records: config.maximum_run_records,
            maximum_delivery_records: config.maximum_delivery_records,
            maximum_record_bytes: config.maximum_record_bytes,
            maximum_body_bytes: config.maximum_body_bytes,
            maximum_header_bytes: config.maximum_header_bytes,
            read_timeout_ms: config.read_timeout_ms,
            write_timeout_ms: config.write_timeout_ms,
            maximum_connections: config.maximum_connections,
            worker_poll_interval_ms: config.worker_poll_interval_ms,
            maximum_workflow_polls: config.maximum_workflow_polls,
            maximum_active_runs: config.maximum_active_runs,
            workflow_pause: config.workflow.controls.pause,
            workflow_resume: config.workflow.controls.resume,
            non_claims: &config.non_claims,
        },
        false,
        &config,
        &config.workflow,
    )?;
    let lattice = LatticeProfile::pinned(
        ProviderProfileId::new(config.workflow.provider_profile_id.clone())?,
        LatticeAdapterLimits {
            workflow: config.workflow.bounds,
            max_request_bytes: config.workflow.adapter_limits.maximum_request_bytes,
            max_response_bytes: config.workflow.adapter_limits.maximum_response_bytes,
            max_in_flight: config.maximum_run_records,
        },
    )?;
    let transport = TransportProfile {
        schema: TRANSPORT_PROFILE_SCHEMA.to_string(),
        limits: config.workflow.transport_limits,
        peers: PeerPolicy {
            allowed_user_ids: config.workflow.allowed_user_ids.clone(),
        },
        non_claims: TRANSPORT_NON_CLAIMS.map(str::to_string).to_vec(),
    };
    validate_transport_profile(&transport).map_err(|_| PROFILE_SCHEMA.transport_profile_error())?;
    PolicyId::new(config.workflow.policy_id.clone())?;
    Alias::new(config.workflow.platform.clone())?;
    let validation_plan = crate::service::workflow_plan(
        &config.workflow,
        &identity,
        &pipeline_identity,
        &identity,
        None,
    )?;
    lower_request(&lattice, &validation_plan)?;
    Ok(AdmittedGiteaConfig {
        config,
        identity,
        pipeline_identity,
        lattice,
        transport,
    })
}

pub fn load_config(path: &std::path::Path) -> PortResult<AdmittedGiteaConfig> {
    admit_config(load_bounded_json_profile(&PROFILE_SCHEMA, path)?)
}
