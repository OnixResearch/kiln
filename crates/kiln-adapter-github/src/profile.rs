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

pub const GITHUB_PROFILE_SCHEMA: &str = "kiln.github-ci.v1";
pub const REQUIRED_NON_CLAIMS: [&str; 6] = [
    "webhook authentication does not prove delivery freshness",
    "replay admission does not prove distributed exactly-once execution",
    "source identity does not prove source trust or workflow correctness",
    "bounded jobs and temporary checkouts do not provide host confinement",
    "GitHub status publication does not replace canonical Kiln CI state",
    "local checks do not prove deployment or release eligibility",
];

const PROFILE_SCHEMA: ProfileSchema = kiln_forge_shell::profile_schema!(
    prefix: "github",
    display_name: "GitHub",
    profile_schema: GITHUB_PROFILE_SCHEMA,
    required_non_claims: REQUIRED_NON_CLAIMS,
);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigEffectClass {
    Build,
    Test,
    Custom,
}

impl From<ConfigEffectClass> for WorkflowEffectClass {
    fn from(value: ConfigEffectClass) -> Self {
        match value {
            ConfigEffectClass::Build => Self::Build,
            ConfigEffectClass::Test => Self::Test,
            ConfigEffectClass::Custom => Self::Custom,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementationQueueConfig {
    pub path: PathBuf,
    pub maximum_deliveries: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GithubConfig {
    pub schema: String,
    pub event_policy: EventPolicy,
    pub listen_address: SocketAddr,
    pub webhook_path: String,
    pub replay_database_path: PathBuf,
    /// Optional authenticated issue-delivery queue. Absence keeps all prior
    /// behavior; presence stores exact `issues` deliveries for a separate
    /// implementation scheduler.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub implementation_queue: Option<ImplementationQueueConfig>,
    /// Optional authenticated issue and `issue_comment` delivery queue for
    /// runbook routing. Absence keeps all prior behavior; presence must use a
    /// distinct SQLite path from `implementation_queue`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runbook_routing_queue: Option<ImplementationQueueConfig>,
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

// r[impl kiln.github.profile]
// r[impl kiln.github.nonclaims]
// r[impl kiln.untrusted.policy]
kiln_forge_shell::define_forge_profile_support!(
    schema: PROFILE_SCHEMA,
    config_ty: GithubConfig,
    /// A GitHub service configuration that passed reviewed admission.
    ///
    /// Only `admit_config` constructs one; every field is crate-private.
    ///
    /// ```compile_fail
    /// # use kiln_adapter_github::profile::AdmittedGithubConfig;
    /// let _ = AdmittedGithubConfig {
    ///     config: unreachable!(),
    ///     identity: unreachable!(),
    ///     pipeline_identity: unreachable!(),
    ///     lattice: unreachable!(),
    ///     transport: unreachable!(),
    /// };
    /// ```
    admitted_ty: AdmittedGithubConfig,
    admit_event_policy: crate::events::admit_event_policy,
    admit_status_config: crate::status::admit_status_config,
    admit_secret_reference: crate::secret::admit_secret_reference,
    workflow_plan: crate::service::workflow_plan,
    extra_rejected: |config| {
        config
            .implementation_queue
            .as_ref()
            .is_some_and(|queue| !valid_queue_config(queue))
            || config
                .runbook_routing_queue
                .as_ref()
                .is_some_and(|queue| !valid_queue_config(queue))
            || config
                .implementation_queue
                .as_ref()
                .zip(config.runbook_routing_queue.as_ref())
                .is_some_and(|(impl_q, rb_q)| {
                    impl_q.path == rb_q.path
                        || impl_q.path.components().eq(rb_q.path.components())
                })
    },
);

fn valid_queue_config(queue: &ImplementationQueueConfig) -> bool {
    let bytes = queue.path.as_os_str().as_encoded_bytes();
    let safe_utf8_chars = queue.path.to_str().is_none_or(|s| {
        !s.contains('\\')
            && !s.chars().any(|ch| {
                ch == '\0'
                    || ch.is_control()
                    || ch.is_whitespace()
                    || matches!(
                        ch,
                        '\u{00AD}'
                            | '\u{180E}'
                            | '\u{200B}'..='\u{200F}'
                            | '\u{202A}'..='\u{202E}'
                            | '\u{2060}'..='\u{206F}'
                            | '\u{FEFF}'
                    )
            })
    });
    queue.path.is_absolute()
        && queue.path.file_name().is_some()
        && !bytes.contains(&0)
        && safe_utf8_chars
        && !queue.path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
        && (1..=65_536).contains(&queue.maximum_deliveries)
}
