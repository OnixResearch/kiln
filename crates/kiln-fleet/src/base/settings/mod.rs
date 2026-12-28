//! `kiln.fleet.v1` service configuration.
//!
//! The JSON is an export of typed Nickel `config/fleet.ncl`. Every object
//! refuses unknown fields. [`FleetConfig::validate`] checks the document
//! alone, without touching the paths it names, so `check-config` can run on
//! a build machine; `run` additionally loads the referenced files.

mod checks;
mod hooks;
mod inspect;
mod rules;
mod sections;
#[cfg(test)]
mod tests;
mod validate;

pub const FLEET_CONFIG_SCHEMA: &str = "kiln.fleet.v1";
pub const DEFAULT_DECISION_GROUP: &str = "bots.general";
/// Domain of the per-machine swarm addresses (`<machine>@swarm.local`).
pub const SWARM_LOCAL_DOMAIN: &str = "swarm.local";
pub const MAX_CONFIG_BYTES: u64 = 256 * 1_024;
pub const MAX_LISTEN_ADDRESSES: usize = 8;
pub const MAX_PEERS: usize = 64;
pub const MAX_OPERATORS: usize = 64;
pub const MAX_MACHINE_LABEL_BYTES: usize = 63;
pub const MAX_NODE_NAME_BYTES: usize = 253;
pub const MAX_PATH_BYTES: usize = 4_096;
pub const MAX_CAPTURE_REPOSITORIES: usize = 256;
pub const MAX_REPOSITORY_BYTES: usize = 128;
pub const MAX_ARGV: usize = 64;
pub const MAX_ARG_BYTES: usize = 4_096;
pub const MAX_GROUP_BYTES: usize = 64;
pub const MAX_CONSOLE_URL_BYTES: usize = 2_048;
pub const MAX_REPOSITORY_SCAN_ROOTS: usize = 32;
pub const MAX_DISRUPTION_BUDGETS: usize = 32;
pub const MAX_TAINTS_PER_MACHINE: usize = 32;
pub const MAX_SCHEDULING_NAME_BYTES: usize = 128;
pub const MAX_SLURM_CLUSTER_BYTES: usize = 64;
pub const MAX_SLURM_PARTITION_BYTES: usize = 64;
pub const MAX_SLURM_PARTITIONS: usize = 32;
pub const MAX_SLURM_ACCOUNT_BYTES: usize = 64;
pub const MAX_SLURM_QOS_BYTES: usize = 64;
pub const MAX_SLURM_GRES_PREFIX_BYTES: usize = 64;
pub const MAX_SLURM_CPUS_LIMIT: u32 = 4_096;
pub const MIN_SLURM_MEMORY_MB: u64 = 128;
pub const MAX_SLURM_MEMORY_MB_LIMIT: u64 = 16 * 1_024 * 1_024;
pub const MAX_SLURM_GPUS_LIMIT: u32 = 128;
pub const MAX_SLURM_TIME_LIMIT_MINUTES: u32 = 30 * 24 * 60;
pub const MAX_SLURM_IN_FLIGHT_LIMIT: usize = 1_024;
pub const MAX_USER_HC_CONNECTIONS: usize = 64;
pub const MAX_HC_CONNECTION_LABEL_BYTES: usize = 128;
pub const MAX_HC_CONNECTION_ENV_VARS: usize = 16;
pub const MAX_HC_CONNECTION_ENV_KEY_BYTES: usize = 64;
pub const MAX_HC_CONNECTION_ENV_VALUE_BYTES: usize = 1_024;
pub const MAX_HERDR_MACHINE_ALIAS_BYTES: usize = 128;
pub const MAX_MERGE_TRAIN_HOOKS: usize = 16;
pub const MAX_MERGE_TRAIN_HOOK_ID_BYTES: usize = 64;
pub const MAX_MERGE_TRAIN_HOOK_ARGS: usize = 32;
pub const DEFAULT_MERGE_TRAIN_HOOK_TIMEOUT_MS: u64 = 10_000;
pub const MAX_MERGE_TRAIN_HOOK_TIMEOUT_MS: u64 = 60_000;
/// Default interval (milliseconds) between periodic Cairn auto-import sweeps.
pub const DEFAULT_CAIRN_AUTO_IMPORT_INTERVAL_MS: u64 = 60_000;
/// Minimum allowed interval (milliseconds) between periodic Cairn auto-import sweeps.
pub const MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS: u64 = 5_000;
/// Environment variable naming the unified `kiln-web-service` Factory Control Plane base URL.
pub const CONSOLE_URL_ENVIRONMENT: &str = "KILN_CONSOLE_URL";
/// Maximum ASCII digit count accepted for the patch component of a `0.1.<patch>` Core version.
pub const MAX_HERDR_CORE_PATCH_DIGITS: usize = 6;
/// Placeholders substituted as whole arguments in `verify_argv`/`publish_argv`.
pub const PLACEHOLDERS: [&str; 8] = [
    "{attempt}",
    "{fence}",
    "{database}",
    "{enrollment}",
    "{verification_profile}",
    "{authority}",
    "{handoff}",
    "{repository}",
];

pub use self::hooks::{SlurmFleetConfig, UserHcConnectionConfig};
pub use self::inspect::{
    ConfigCheckReport, MAX_CONFIG_DIAGNOSTICS, MAX_CONFIG_JSON_DEPTH, admit_bounded_config_json,
    build_fleet_export_manifest, check_config_files, read_bounded, validate_config_bundle,
    validate_enrollment_json, verify_fleet_export_freshness,
};
pub use self::rules::{
    fleet_console_target, machine_label, tailnet, valid_herdr_core_version,
    valid_herdr_machine_alias, validate_console_url,
};
pub use self::sections::{
    CaptureConfig, CaptureRepository, DispatchConfig, HerdrCoreConfig, ImplementerPaths,
    MergeTrainHookConfig, PolicyConfig, render_default_verification_profile,
    render_proof_carrying_verification_profile,
};

#[cfg(test)]
pub(crate) fn tests_fixture_for_cli() -> serde_json::Value {
    self::tests::document()
}

fn default_decision_group() -> String {
    DEFAULT_DECISION_GROUP.to_owned()
}

const fn default_policy() -> PolicyConfig {
    PolicyConfig::default_const()
}

const fn default_transport_policy() -> kiln_fleet_core::iroh_peer::TransportPolicy {
    kiln_fleet_core::iroh_peer::TransportPolicy::DualStack
}

const fn is_true(value: &bool) -> bool {
    *value
}

fn is_default_transport_policy(policy: &kiln_fleet_core::iroh_peer::TransportPolicy) -> bool {
    *policy == kiln_fleet_core::iroh_peer::TransportPolicy::DualStack
}

/// The whole service configuration.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetConfig {
    pub schema: String,
    /// Coordinator machine label.
    pub machine: String,
    /// `ip:port` listen addresses; loopback or tailnet only.
    pub listen: Vec<String>,
    /// Tailscale node name to machine label.
    pub peers: std::collections::BTreeMap<String, String>,
    /// Machines allowed to cancel attempts and answer decisions.
    pub operators: Vec<String>,
    /// Absolute path of the `tailscale` CLI used for `whois`.
    pub tailscale: std::path::PathBuf,
    pub implementer: ImplementerPaths,
    /// `kiln.fleet-inventory.v1` JSON for the herdr adapter.
    pub inventory: std::path::PathBuf,
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) herdr_core: Option<HerdrCoreConfig>,
    #[serde(default = "crate::runtime::default_none")]
    pub swarm: Option<kiln_adapter_swarm::SwarmConfig>,
    /// Opt-in Linear live claim mirror (`enabled: false` by default).
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub linear_mirror: Option<kiln_adapter_linear::mirror::LinearMirrorConfig>,
    #[serde(default = "default_decision_group")]
    pub decision_group: String,
    #[serde(default = "crate::runtime::default_none")]
    pub capture: Option<CaptureConfig>,
    #[serde(default = "default_policy")]
    pub policy: PolicyConfig,
    pub dispatch: DispatchConfig,
    /// Explicit local-operator profile for protected implementation effects.
    #[serde(default = "crate::runtime::default_none")]
    pub authority_operator: Option<String>,
    /// Exported `kiln.implementation-authority-config.v1`; exclusive with `authority_operator`.
    #[serde(default = "crate::runtime::default_none")]
    pub authority_config: Option<std::path::PathBuf>,
    /// Optional base URL of the unified `kiln-web-service` Factory Control Plane.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub console_url: Option<String>,
    /// Optional local directory roots scanned shallowly (`1..=2`) for checkout discovery.
    #[serde(
        default = "crate::runtime::default_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub repository_scan_roots: Vec<std::path::PathBuf>,
    /// Optional static Fleet Disruption Budgets seeded on startup when store has none.
    #[serde(
        default = "crate::runtime::default_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub disruption_budgets: Vec<kiln_fleet_core::scheduling::FleetDisruptionBudget>,
    /// Optional static machine taints seeded on startup for enrolled machines.
    #[serde(
        default = "crate::runtime::default_empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub taints: std::collections::BTreeMap<String, Vec<kiln_fleet_core::scheduling::MachineTaint>>,
    /// Optional absolute path for persisted Ed25519 workload identity keys.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub workload_identity_key_path: Option<std::path::PathBuf>,
    /// Optional OIDC/UCAN issuer URL override (defaults to `http://<machine>:8095`).
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub workload_identity_issuer: Option<String>,
    /// Optional allowed OIDC/UCAN audience allowlist override.
    #[serde(
        default = "crate::runtime::default_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub workload_identity_audiences: Vec<String>,
    /// Opt-in autonomous drift/finalizer reconciler execution during dispatch ticks.
    #[serde(
        default = "crate::runtime::default_false",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub autonomous_reconcile: bool,
    /// Opt-in closed-loop automatic remediation toggle.
    #[serde(
        default = "crate::runtime::default_false",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub auto_remediate: bool,
    /// Opt-in autonomous speculative-build and watchdog-probe rollout loop during dispatch ticks.
    #[serde(
        default = "crate::runtime::default_false",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub autonomous_rollout_enabled: bool,
    /// Optional local VCS checkout watched read-only when autonomous rollout is enabled.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub autonomous_rollout_checkout: Option<std::path::PathBuf>,
    /// Execution mode for speculative build work admission during autonomous rollout ticks.
    /// Defaults fail-closed to `dry_run_plan_only`.
    #[serde(
        default,
        skip_serializing_if = "kiln_fleet_core::live_policy::SpeculativeAdmissionMode::is_dry_run_default"
    )]
    pub speculative_admission_mode: kiln_fleet_core::live_policy::SpeculativeAdmissionMode,
    /// Explicit SQLite WAL mode override.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub wal_mode: Option<bool>,
    /// Optional local directory for live microVM compute autoscaler worker leases.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub autoscale_state_dir: Option<std::path::PathBuf>,
    /// Optional Cloud Hypervisor runtime endpoints for fleet machines.
    #[serde(
        default = "crate::runtime::default_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub cloud_hypervisor_endpoints: Vec<crate::guest_move::CloudHypervisorEndpoint>,
    /// Enable active running guest moves when Cloud Hypervisor + Raft + Lattice reconnect
    /// prerequisites are configured (defaults to `true`).
    #[serde(
        default = "crate::runtime::default_true",
        skip_serializing_if = "is_true"
    )]
    pub active_move: bool,
    /// Optional Aspen-native Lattice guest-reconnect endpoint
    /// (`http://<aspen-ip>:<port>` on loopback/RFC 1918 LAN/Aspen ULA IPv6, or `unix:///abs/path.sock`).
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub lattice_reconnect_endpoint: Option<String>,
    /// Optional explicit 3- or 5-voter Molten Raft voter labels for placement fencing.
    #[serde(
        default = "crate::runtime::default_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub aspen_placement_voters: Vec<String>,
    /// Optional explicit Cairn repository checkouts keyed by lowercase `owner/repo`.
    #[serde(
        default = "crate::runtime::default_empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub(crate) cairn_roots: std::collections::BTreeMap<String, std::path::PathBuf>,
    /// Optional absolute path to the `cairn` CLI executable.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) cairn_executable: Option<std::path::PathBuf>,
    /// Optional Slurm HPC cluster integration settings.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub slurm: Option<SlurmFleetConfig>,
    /// Optional static per-user `hc` terminal connections keyed by connection ID.
    #[serde(
        default = "crate::runtime::default_empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub user_hc_connections: std::collections::BTreeMap<String, UserHcConnectionConfig>,
    /// Optional provider-neutral merge-train event hooks invoked on state mutations.
    #[serde(
        default = "crate::runtime::default_empty_vec",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub merge_train_hooks: Vec<MergeTrainHookConfig>,
    /// Transport peer-authentication policy (`dual_stack` default, or `iroh_only`).
    #[serde(
        default = "default_transport_policy",
        skip_serializing_if = "is_default_transport_policy"
    )]
    pub transport_policy: kiln_fleet_core::iroh_peer::TransportPolicy,
    /// Allowlist mapping lowercase 64-hex Iroh `EndpointId`s to fleet machine labels.
    #[serde(
        default = "crate::runtime::default_empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub iroh_peers: std::collections::BTreeMap<String, String>,
    /// Opt-in real Iroh QUIC listener alongside (or instead of in `iroh_only` mode) TCP.
    #[serde(
        default = "crate::runtime::default_false",
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub iroh_listen: bool,
    /// Optional absolute path to a persisted 32-byte (or 64-hex) Iroh Ed25519 secret key.
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub iroh_secret_key_path: Option<std::path::PathBuf>,
    /// Optional explicit UDP `ip:port` bind address for the Iroh QUIC listener (e.g. `100.110.43.11:9421`).
    #[serde(
        default = "crate::runtime::default_none",
        skip_serializing_if = "Option::is_none"
    )]
    pub iroh_bind_addr: Option<String>,
    /// Source file path populated by [`FleetConfig::load`] for live disk reloads.
    #[serde(skip)]
    pub source_path: Option<std::path::PathBuf>,
}
