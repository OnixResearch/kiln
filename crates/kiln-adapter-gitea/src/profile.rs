use std::net::SocketAddr;
use std::path::PathBuf;

pub use kiln_ci_core::forge_adapter::{AdapterLimits, ConfigEdge};
use kiln_ci_core::workflow::WorkflowEffectClass;
use kiln_forge_shell::profile::ProfileSchema;
pub use kiln_forge_shell::profile::{
    DATABASE_BUSY_TIMEOUT_MS, MAXIMUM_ACKNOWLEDGEMENT_MS, MAXIMUM_BODY_BYTES, MAXIMUM_HEADER_BYTES,
    MAXIMUM_HTTP_CONNECTIONS, MAXIMUM_PROFILE_BYTES,
};
use serde::{Deserialize, Serialize};

use crate::events::EventPolicy;
use crate::secret::SecretReference;
use crate::status::StatusConfig;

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

// r[impl kiln.gitea.profile]
// r[impl kiln.gitea.nonclaims]
// r[impl kiln.untrusted.policy]
kiln_forge_shell::define_forge_profile_support!(
    schema: PROFILE_SCHEMA,
    config_ty: GiteaConfig,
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
    admitted_ty: AdmittedGiteaConfig,
    admit_event_policy: crate::events::admit_event_policy,
    admit_status_config: crate::status::admit_status_config,
    admit_secret_reference: crate::secret::admit_secret_reference,
    workflow_plan: crate::service::workflow_plan,
    extra_rejected: |_config| false,
);
