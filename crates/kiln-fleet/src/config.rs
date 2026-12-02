//! `kiln.fleet.v1` service configuration.
//!
//! The JSON is an export of typed Nickel `config/fleet.ncl`. Every object
//! refuses unknown fields. [`FleetConfig::validate`] checks the document
//! alone, without touching the paths it names, so `check-config` can run on
//! a build machine; `run` additionally loads the referenced files.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use kiln_adapter_herdr::{AgentKind, HerdrInventory};
use kiln_adapter_linear::mirror::LinearMirrorConfig;
use kiln_adapter_swarm::SwarmConfig;
use kiln_fleet_core::scheduling::{FleetDisruptionBudget, MachineTaint};
use kiln_fleet_core::wire_types::{HcConnectionId, TenantId};
use kiln_fleet_core::workload_identity::{
    MAX_AUDIENCE_ALLOWLIST, MAX_CLAIM_FIELD_BYTES, build_oidc_discovery,
};
use kiln_fleet_core::{
    DEFAULT_ATTEMPT_LEASE_MS, DEFAULT_BLOCKED_DECISION_AFTER_MS, DEFAULT_CLAIM_LEASE_MS,
    DEFAULT_MAX_NUDGES, DEFAULT_NUDGE_AFTER_MS, DEFAULT_RENEW_BEFORE_MS,
    DEFAULT_STALE_KEEP_WAITING_LEASES, DEFAULT_STALE_OBSERVATION_AFTER_MS, DEFAULT_TICK_MS,
    FleetPolicy, MAX_CLAIM_LEASE_MS, MIN_CLAIM_LEASE_MS,
};
use kiln_impl_core::swarm::from_address;
use kiln_impl_core::{Enrollment, MAX_ACTOR_BYTES};
use kiln_review_core::merge_train::MergeTrainEventKind;
use serde::{Deserialize, Serialize};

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

/// The whole service configuration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetConfig {
    pub schema: String,
    /// Coordinator machine label.
    pub machine: String,
    /// `ip:port` listen addresses; loopback or tailnet only.
    pub listen: Vec<String>,
    /// Tailscale node name to machine label.
    pub peers: BTreeMap<String, String>,
    /// Machines allowed to cancel attempts and answer decisions.
    pub operators: Vec<String>,
    /// Absolute path of the `tailscale` CLI used for `whois`.
    pub tailscale: PathBuf,
    pub implementer: ImplementerPaths,
    /// `kiln.fleet-inventory.v1` JSON for the herdr adapter.
    pub inventory: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) herdr_core: Option<HerdrCoreConfig>,
    #[serde(default)]
    pub swarm: Option<SwarmConfig>,
    /// Opt-in Linear live claim mirror (`enabled: false` by default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub linear_mirror: Option<LinearMirrorConfig>,
    #[serde(default = "default_decision_group")]
    pub decision_group: String,
    #[serde(default)]
    pub capture: Option<CaptureConfig>,
    #[serde(default)]
    pub policy: PolicyConfig,
    pub dispatch: DispatchConfig,
    /// Explicit local-operator profile for protected implementation effects.
    #[serde(default)]
    pub authority_operator: Option<String>,
    /// Exported `kiln.implementation-authority-config.v1`; exclusive with
    /// `authority_operator`.
    #[serde(default)]
    pub authority_config: Option<PathBuf>,
    /// Optional base URL of the unified `kiln-web-service` Factory Control Plane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console_url: Option<String>,
    /// Optional local directory roots scanned shallowly (`1..=2`) for checkout discovery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repository_scan_roots: Vec<PathBuf>,
    /// Optional static Fleet Disruption Budgets seeded on startup when store has none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
    /// Optional static machine taints seeded on startup for enrolled machines.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub taints: BTreeMap<String, Vec<MachineTaint>>,
    /// Optional absolute path for persisted Ed25519 workload identity keys.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_identity_key_path: Option<PathBuf>,
    /// Optional OIDC/UCAN issuer URL override (defaults to `http://<machine>:8095`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_identity_issuer: Option<String>,
    /// Optional allowed OIDC/UCAN audience allowlist override.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workload_identity_audiences: Vec<String>,
    /// Opt-in autonomous drift/finalizer reconciler execution during dispatch ticks.
    #[serde(default, skip_serializing_if = "is_false")]
    pub autonomous_reconcile: bool,
    /// Opt-in closed-loop automatic remediation toggle.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_remediate: bool,
    /// Explicit SQLite WAL mode override (`None` lets `serve` default to WAL and tests to rollback).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wal_mode: Option<bool>,
    /// Optional local directory for live microVM compute autoscaler worker leases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autoscale_state_dir: Option<PathBuf>,
    /// Optional Cloud Hypervisor runtime endpoints for fleet machines.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cloud_hypervisor_endpoints: Vec<crate::guest_move::CloudHypervisorEndpoint>,
    /// Optional explicit Cairn repository checkouts keyed by lowercase `owner/repo`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) cairn_roots: BTreeMap<String, PathBuf>,
    /// Optional absolute path to the `cairn` CLI executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cairn_executable: Option<PathBuf>,
    /// Optional Slurm HPC cluster integration settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slurm: Option<SlurmFleetConfig>,
    /// Optional static per-user `hc` terminal connections keyed by connection ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub user_hc_connections: BTreeMap<String, UserHcConnectionConfig>,
    /// Optional provider-neutral merge-train event hooks invoked on state mutations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merge_train_hooks: Vec<MergeTrainHookConfig>,
    /// Source file path populated by [`FleetConfig::load`] for live disk reloads.
    #[serde(skip)]
    pub source_path: Option<PathBuf>,
}

/// Declarative operator configuration for one provider-neutral merge-train event hook (`kiln.fleet.v1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeTrainHookConfig {
    pub id: String,
    /// Event kinds that trigger this hook; empty matches all merge-train events.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub events: BTreeSet<MergeTrainEventKind>,
    /// Clean absolute executable path invoked with explicit `argv` (never `sh -c`).
    pub executable: PathBuf,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default = "default_hook_timeout_ms")]
    pub timeout_ms: u64,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl MergeTrainHookConfig {
    /// Returns `true` when this hook is enabled and subscribes to `kind` (empty set = all events).
    #[must_use]
    pub fn matches(&self, kind: MergeTrainEventKind) -> bool {
        self.enabled && (self.events.is_empty() || self.events.contains(&kind))
    }

    /// Validate hook identifier, executable path, arguments, and timeout bounds.
    ///
    /// # Errors
    /// Returns the first violated constraint.
    pub fn validate(&self) -> Result<(), String> {
        if !valid_merge_train_hook_id(&self.id) {
            return Err(format!(
                "merge_train_hooks id {:?} must be 1..={MAX_MERGE_TRAIN_HOOK_ID_BYTES} ASCII [a-zA-Z0-9._-] characters",
                self.id
            ));
        }
        let exec_field = format!("merge_train_hooks.{}.executable", self.id);
        absolute(&self.executable, &exec_field)?;
        if self
            .executable
            .to_string_lossy()
            .chars()
            .any(char::is_control)
        {
            return Err(format!("{exec_field} must not contain control characters"));
        }
        if self.args.len() > MAX_MERGE_TRAIN_HOOK_ARGS {
            return Err(format!(
                "merge_train_hooks.{}.args must contain at most {MAX_MERGE_TRAIN_HOOK_ARGS} arguments",
                self.id
            ));
        }
        for argument in &self.args {
            if argument.len() > MAX_ARG_BYTES || argument.contains('\0') {
                return Err(format!(
                    "merge_train_hooks.{}.args contains an oversized or NUL-bearing argument",
                    self.id
                ));
            }
        }
        if !(1..=MAX_MERGE_TRAIN_HOOK_TIMEOUT_MS).contains(&self.timeout_ms) {
            return Err(format!(
                "merge_train_hooks.{}.timeout_ms must lie within 1..={MAX_MERGE_TRAIN_HOOK_TIMEOUT_MS}",
                self.id
            ));
        }
        Ok(())
    }
}

/// Static per-user `hc` terminal connection profile (`kiln.fleet.v1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserHcConnectionConfig {
    pub owner: String,
    pub label: String,
    pub executable: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub socket_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub herdr_machine: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub environment: BTreeMap<String, String>,
}

impl UserHcConnectionConfig {
    /// Validate one static per-user `hc` connection profile.
    ///
    /// # Errors
    /// Returns the first violated constraint.
    pub fn validate(&self, id: &str) -> Result<(), String> {
        let parsed_id =
            HcConnectionId::parse(id).map_err(|err| format!("user_hc_connections.{id}: {err}"))?;
        if parsed_id.is_all() {
            return Err("user_hc_connections cannot use reserved id `all`".to_owned());
        }
        TenantId::parse(&self.owner)
            .map_err(|err| format!("user_hc_connections.{id}.owner: {err}"))?;
        let trimmed_label = self.label.trim();
        if trimmed_label.is_empty()
            || trimmed_label.len() > MAX_HC_CONNECTION_LABEL_BYTES
            || self.label.chars().any(char::is_control)
        {
            return Err(format!(
                "user_hc_connections.{id}.label must be non-empty single-line text within {MAX_HC_CONNECTION_LABEL_BYTES} bytes"
            ));
        }
        absolute(
            &self.executable,
            &format!("user_hc_connections.{id}.executable"),
        )?;
        if self
            .executable
            .to_string_lossy()
            .chars()
            .any(char::is_control)
        {
            return Err(format!(
                "user_hc_connections.{id}.executable must not contain control characters"
            ));
        }
        if let Some(socket_path) = &self.socket_path {
            absolute(
                socket_path,
                &format!("user_hc_connections.{id}.socket_path"),
            )?;
            if socket_path.to_string_lossy().chars().any(char::is_control) {
                return Err(format!(
                    "user_hc_connections.{id}.socket_path must not contain control characters"
                ));
            }
        }
        if let Some(alias) = &self.herdr_machine
            && !valid_herdr_machine_alias(alias)
        {
            return Err(format!(
                "user_hc_connections.{id}.herdr_machine {alias:?} is invalid"
            ));
        }
        if let Some(machine) = &self.machine
            && !machine_label(machine)
        {
            return Err(format!(
                "user_hc_connections.{id}.machine {machine:?} is not a valid machine label"
            ));
        }
        if self.environment.len() > MAX_HC_CONNECTION_ENV_VARS {
            return Err(format!(
                "user_hc_connections.{id}.environment must define at most {MAX_HC_CONNECTION_ENV_VARS} variables"
            ));
        }
        for (key, value) in &self.environment {
            if !valid_env_key(key) {
                return Err(format!(
                    "user_hc_connections.{id}.environment key {key:?} is invalid"
                ));
            }
            if value.len() > MAX_HC_CONNECTION_ENV_VALUE_BYTES
                || value.chars().any(char::is_control)
            {
                return Err(format!(
                    "user_hc_connections.{id}.environment.{key} exceeds bounds or contains control characters"
                ));
            }
        }
        Ok(())
    }
}

/// Optional Slurm cluster integration configuration (`kiln.fleet.v1`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmFleetConfig {
    pub enabled: bool,
    pub cluster: String,
    pub default_partition: String,
    pub allowed_partitions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qos: Option<String>,
    pub sbatch: PathBuf,
    pub squeue: PathBuf,
    pub scancel: PathBuf,
    pub sacct: PathBuf,
    pub sinfo: PathBuf,
    pub work_dir: PathBuf,
    pub max_cpus: u32,
    pub max_memory_mb: u64,
    pub max_gpus: u32,
    pub max_time_limit_minutes: u32,
    pub max_in_flight: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gres_gpu_prefix: Option<String>,
}

impl SlurmFleetConfig {
    /// Validate Slurm cluster identifiers, executable paths, and resource bounds.
    ///
    /// # Errors
    /// Returns the first violated constraint.
    pub fn validate(&self) -> Result<(), String> {
        if !slurm_identifier(&self.cluster, MAX_SLURM_CLUSTER_BYTES) {
            return Err("slurm.cluster must be a valid Slurm identifier".to_owned());
        }
        if !slurm_identifier(&self.default_partition, MAX_SLURM_PARTITION_BYTES) {
            return Err("slurm.default_partition must be a valid Slurm partition name".to_owned());
        }
        if self.allowed_partitions.is_empty()
            || self.allowed_partitions.len() > MAX_SLURM_PARTITIONS
        {
            return Err(format!(
                "slurm.allowed_partitions must name 1..={MAX_SLURM_PARTITIONS} partitions"
            ));
        }
        let mut seen_partitions = BTreeSet::new();
        for partition in &self.allowed_partitions {
            if !slurm_identifier(partition, MAX_SLURM_PARTITION_BYTES)
                || !seen_partitions.insert(partition.as_str())
            {
                return Err(format!(
                    "slurm.allowed_partitions entry {partition:?} is invalid or duplicated"
                ));
            }
        }
        if !seen_partitions.contains(self.default_partition.as_str()) {
            return Err(format!(
                "slurm.default_partition {:?} must appear in slurm.allowed_partitions",
                self.default_partition
            ));
        }
        if let Some(account) = &self.account
            && !slurm_identifier(account, MAX_SLURM_ACCOUNT_BYTES)
        {
            return Err(format!("slurm.account {account:?} is invalid"));
        }
        if let Some(qos) = &self.qos
            && !slurm_identifier(qos, MAX_SLURM_QOS_BYTES)
        {
            return Err(format!("slurm.qos {qos:?} is invalid"));
        }
        if let Some(prefix) = &self.gres_gpu_prefix
            && !slurm_gres_prefix(prefix)
        {
            return Err(format!("slurm.gres_gpu_prefix {prefix:?} is invalid"));
        }
        for (path, field) in [
            (&self.sbatch, "slurm.sbatch"),
            (&self.squeue, "slurm.squeue"),
            (&self.scancel, "slurm.scancel"),
            (&self.sacct, "slurm.sacct"),
            (&self.sinfo, "slurm.sinfo"),
            (&self.work_dir, "slurm.work_dir"),
        ] {
            absolute(path, field)?;
        }
        if self.max_cpus == 0 || self.max_cpus > MAX_SLURM_CPUS_LIMIT {
            return Err(format!(
                "slurm.max_cpus must lie within 1..={MAX_SLURM_CPUS_LIMIT}"
            ));
        }
        if !(MIN_SLURM_MEMORY_MB..=MAX_SLURM_MEMORY_MB_LIMIT).contains(&self.max_memory_mb) {
            return Err(format!(
                "slurm.max_memory_mb must lie within {MIN_SLURM_MEMORY_MB}..={MAX_SLURM_MEMORY_MB_LIMIT}"
            ));
        }
        if self.max_gpus > MAX_SLURM_GPUS_LIMIT {
            return Err(format!(
                "slurm.max_gpus must not exceed {MAX_SLURM_GPUS_LIMIT}"
            ));
        }
        if self.max_time_limit_minutes == 0
            || self.max_time_limit_minutes > MAX_SLURM_TIME_LIMIT_MINUTES
        {
            return Err(format!(
                "slurm.max_time_limit_minutes must lie within 1..={MAX_SLURM_TIME_LIMIT_MINUTES}"
            ));
        }
        if self.max_in_flight == 0 || self.max_in_flight > MAX_SLURM_IN_FLIGHT_LIMIT {
            return Err(format!(
                "slurm.max_in_flight must lie within 1..={MAX_SLURM_IN_FLIGHT_LIMIT}"
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HerdrCoreConfig {
    pub(crate) socket: PathBuf,
    pub(crate) version: String,
    /// Fleet label to Core nickname; the empty nickname identifies the local core.
    pub(crate) hosts: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementerPaths {
    pub database: PathBuf,
    pub enrollment: PathBuf,
}

/// Capture of agent commits into the trusted repositories.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureConfig {
    pub git: PathBuf,
    pub tar: PathBuf,
    /// Directory holding one fresh export per captured attempt.
    pub export_root: PathBuf,
    /// Directory of `<profile content id>.json` verification profiles.
    pub verification_profiles: PathBuf,
    /// `owner/name` to its verifier authority.
    pub repositories: BTreeMap<String, CaptureRepository>,
    #[serde(default)]
    pub verify_argv: Option<Vec<String>>,
    #[serde(default)]
    pub publish_argv: Option<Vec<String>>,
    /// Preserve valid Git AI (`refs/notes/ai`, `authorship/3.0.0`) notes across
    /// handoff rematerialization. Off by default; observation-only.
    #[serde(default)]
    pub preserve_git_ai_notes: bool,
}

impl CaptureConfig {
    /// The authority of `repository`, compared ASCII-case-insensitively.
    #[must_use]
    pub fn repository(&self, repository: &str) -> Option<&CaptureRepository> {
        self.repositories
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(repository))
            .map(|(_, value)| value)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureRepository {
    /// `VerifierAuthority` JSON for this repository.
    pub authority: PathBuf,
}

/// Dispatch and claim limits; every field has a named default.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyConfig {
    #[serde(default = "default_tick_ms")]
    pub tick_ms: u64,
    #[serde(default = "default_attempt_lease_ms")]
    pub attempt_lease_ms: u64,
    #[serde(default = "default_renew_before_ms")]
    pub renew_before_ms: u64,
    #[serde(default = "default_blocked_decision_after_ms")]
    pub blocked_decision_after_ms: u64,
    #[serde(default = "default_nudge_after_ms")]
    pub nudge_after_ms: u64,
    #[serde(default = "default_max_nudges")]
    pub max_nudges: u32,
    #[serde(default = "default_claim_lease_ms")]
    pub claim_lease_ms: u64,
    #[serde(default = "default_max_claim_lease_ms")]
    pub max_claim_lease_ms: u64,
    #[serde(default = "default_stale_observation_after_ms")]
    pub stale_observation_after_ms: u64,
    #[serde(default = "default_stale_keep_waiting_leases")]
    pub stale_keep_waiting_leases: u32,
}

impl Default for PolicyConfig {
    fn default() -> Self {
        Self {
            tick_ms: DEFAULT_TICK_MS,
            attempt_lease_ms: DEFAULT_ATTEMPT_LEASE_MS,
            renew_before_ms: DEFAULT_RENEW_BEFORE_MS,
            blocked_decision_after_ms: DEFAULT_BLOCKED_DECISION_AFTER_MS,
            nudge_after_ms: DEFAULT_NUDGE_AFTER_MS,
            max_nudges: DEFAULT_MAX_NUDGES,
            claim_lease_ms: DEFAULT_CLAIM_LEASE_MS,
            max_claim_lease_ms: MAX_CLAIM_LEASE_MS,
            stale_observation_after_ms: DEFAULT_STALE_OBSERVATION_AFTER_MS,
            stale_keep_waiting_leases: DEFAULT_STALE_KEEP_WAITING_LEASES,
        }
    }
}

impl PolicyConfig {
    /// The core tick policy.
    #[must_use]
    pub const fn fleet(&self) -> FleetPolicy {
        FleetPolicy {
            tick_ms: self.tick_ms,
            renew_before_ms: self.renew_before_ms,
            blocked_decision_after_ms: self.blocked_decision_after_ms,
            nudge_after_ms: self.nudge_after_ms,
            max_nudges: self.max_nudges,
            attempt_lease_ms: self.attempt_lease_ms,
            stale_observation_after_ms: self.stale_observation_after_ms,
            stale_keep_waiting_leases: self.stale_keep_waiting_leases,
        }
    }
}

const fn default_tick_ms() -> u64 {
    DEFAULT_TICK_MS
}
const fn default_attempt_lease_ms() -> u64 {
    DEFAULT_ATTEMPT_LEASE_MS
}
const fn default_renew_before_ms() -> u64 {
    DEFAULT_RENEW_BEFORE_MS
}
const fn default_blocked_decision_after_ms() -> u64 {
    DEFAULT_BLOCKED_DECISION_AFTER_MS
}
const fn default_nudge_after_ms() -> u64 {
    DEFAULT_NUDGE_AFTER_MS
}
const fn default_max_nudges() -> u32 {
    DEFAULT_MAX_NUDGES
}
const fn default_claim_lease_ms() -> u64 {
    DEFAULT_CLAIM_LEASE_MS
}
const fn default_max_claim_lease_ms() -> u64 {
    MAX_CLAIM_LEASE_MS
}
const fn default_stale_observation_after_ms() -> u64 {
    DEFAULT_STALE_OBSERVATION_AFTER_MS
}
const fn default_stale_keep_waiting_leases() -> u32 {
    DEFAULT_STALE_KEEP_WAITING_LEASES
}
fn default_decision_group() -> String {
    DEFAULT_DECISION_GROUP.to_owned()
}
const fn default_hook_timeout_ms() -> u64 {
    DEFAULT_MERGE_TRAIN_HOOK_TIMEOUT_MS
}
const fn default_true() -> bool {
    true
}
const fn default_cairn_auto_import_interval_ms() -> u64 {
    DEFAULT_CAIRN_AUTO_IMPORT_INTERVAL_MS
}
#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchConfig {
    /// `false` runs the claim authority alone.
    pub enabled: bool,
    /// Agent kinds dispatch may start, in preference order.
    pub kinds: Vec<AgentKind>,
    /// Automatically import eligible Cairn changes from enrolled projects into the work ledger.
    #[serde(default = "default_true")]
    pub cairn_auto_import: bool,
    /// Interval (milliseconds) between periodic Cairn auto-import sweeps (`>= 5_000`).
    #[serde(default = "default_cairn_auto_import_interval_ms")]
    pub cairn_auto_import_interval_ms: u64,
}

impl FleetConfig {
    /// Read, parse and validate one configuration file.
    ///
    /// # Errors
    /// Returns a bounded diagnostic for an unreadable, oversized, malformed
    /// or invalid document.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = read_bounded(path, MAX_CONFIG_BYTES)?;
        let mut config = Self::from_json(&bytes)?;
        config.source_path = Some(path.to_path_buf());
        Ok(config)
    }

    /// Parse and validate one JSON document.
    ///
    /// # Errors
    /// Returns the parse or validation diagnostic.
    pub fn from_json(bytes: &[u8]) -> Result<Self, String> {
        let config: Self = serde_json::from_slice(bytes)
            .map_err(|error| format!("fleet configuration is malformed: {error}"))?;
        config.validate()?;
        Ok(config)
    }

    /// The configured swarm, when present and enabled.
    #[must_use]
    pub fn active_swarm(&self) -> Option<&SwarmConfig> {
        self.swarm.as_ref().filter(|swarm| swarm.enabled)
    }

    /// The configured Linear live claim mirror, when present and enabled.
    #[must_use]
    pub fn active_linear_mirror(&self) -> Option<&LinearMirrorConfig> {
        self.linear_mirror.as_ref().filter(|mirror| mirror.enabled)
    }

    /// The configured Slurm cluster integration, when present and enabled.
    #[must_use]
    pub fn active_slurm(&self) -> Option<&SlurmFleetConfig> {
        self.slurm.as_ref().filter(|slurm| slurm.enabled)
    }

    /// Parsed listen addresses.
    ///
    /// # Errors
    /// Returns a diagnostic for an address that does not parse.
    pub fn listen_addresses(&self) -> Result<Vec<SocketAddr>, String> {
        self.listen
            .iter()
            .map(|value| {
                value
                    .parse::<SocketAddr>()
                    .map_err(|_| format!("listen address {value:?} is not ip:port"))
            })
            .collect()
    }

    /// Every machine the service can authenticate: the coordinator and each
    /// peer machine.
    #[must_use]
    pub fn machines(&self) -> BTreeSet<&str> {
        std::iter::once(self.machine.as_str())
            .chain(self.peers.values().map(String::as_str))
            .collect()
    }

    #[must_use]
    pub fn is_operator(&self, machine: &str) -> bool {
        self.operators.iter().any(|operator| operator == machine)
    }

    /// Validate the document alone.
    ///
    /// # Errors
    /// Returns the first violated rule.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != FLEET_CONFIG_SCHEMA {
            return Err(format!(
                "fleet configuration schema must be {FLEET_CONFIG_SCHEMA}"
            ));
        }
        if !machine_label(&self.machine) {
            return Err("machine must be a label [a-z0-9][a-z0-9-]*".to_owned());
        }
        self.validate_listen()?;
        if self.peers.len() > MAX_PEERS {
            return Err("too many peers".to_owned());
        }
        for (node, machine) in &self.peers {
            if !node_name(node) {
                return Err(format!("peer node name {node:?} is invalid"));
            }
            if !machine_label(machine) {
                return Err(format!("peer machine {machine:?} is not a label"));
            }
        }
        if self.operators.len() > MAX_OPERATORS {
            return Err("too many operators".to_owned());
        }
        let machines = self.machines();
        let mut seen = BTreeSet::new();
        for operator in &self.operators {
            if !machines.contains(operator.as_str()) || !seen.insert(operator.as_str()) {
                return Err(format!(
                    "operator {operator:?} is duplicated or not the coordinator or a peer machine"
                ));
            }
        }
        for (path, field) in [
            (&self.tailscale, "tailscale"),
            (&self.implementer.database, "implementer.database"),
            (&self.implementer.enrollment, "implementer.enrollment"),
            (&self.inventory, "inventory"),
        ] {
            absolute(path, field)?;
        }
        if let Some(core) = &self.herdr_core {
            absolute(&core.socket, "herdr_core.socket")?;
            let mut aliases = BTreeSet::new();
            if !valid_herdr_core_version(&core.version)
                || core.hosts.is_empty()
                || core.hosts.iter().any(|(host, alias)| {
                    !machines.contains(host.as_str())
                        || (!alias.is_empty() && !machine_label(alias))
                        || !aliases.insert(alias)
                })
            {
                return Err(
                    "herdr_core requires a generation-1 0.1.<patch> version and unique aliases for enrolled hosts"
                        .to_owned(),
                );
            }
        }
        if let Some(swarm) = &self.swarm {
            swarm.validate()?;
            self.validate_from(swarm)?;
        }
        if !group_name(&self.decision_group) {
            return Err("decision_group is not a group name".to_owned());
        }
        if let Some(capture) = &self.capture {
            validate_capture(capture)?;
        }
        if let Some(console_url) = &self.console_url {
            validate_console_url(console_url)?;
        }
        if self.repository_scan_roots.len() > MAX_REPOSITORY_SCAN_ROOTS {
            return Err(format!(
                "repository_scan_roots must name at most {MAX_REPOSITORY_SCAN_ROOTS} directories"
            ));
        }
        for root in &self.repository_scan_roots {
            absolute(root, "repository_scan_roots")?;
        }
        if self.disruption_budgets.len() > MAX_DISRUPTION_BUDGETS {
            return Err(format!(
                "disruption_budgets must name at most {MAX_DISRUPTION_BUDGETS} entries"
            ));
        }
        let mut budget_names = BTreeSet::new();
        for budget in &self.disruption_budgets {
            if budget.name.is_empty()
                || budget.name.len() > MAX_SCHEDULING_NAME_BYTES
                || budget.name.chars().any(char::is_control)
            {
                return Err(format!(
                    "disruption budget name {:?} is invalid",
                    budget.name
                ));
            }
            if !budget_names.insert(budget.name.as_str()) {
                return Err(format!("disruption budget {:?} is duplicated", budget.name));
            }
            if budget.hosts.is_empty() {
                return Err(format!(
                    "disruption budget {:?} must name at least one host",
                    budget.name
                ));
            }
            for host in &budget.hosts {
                if !machines.contains(host.as_str()) {
                    return Err(format!(
                        "disruption budget {:?} names unknown host {host:?}",
                        budget.name
                    ));
                }
            }
        }
        for (host, taints) in &self.taints {
            if !machines.contains(host.as_str()) {
                return Err(format!("taints names unknown host {host:?}"));
            }
            if taints.len() > MAX_TAINTS_PER_MACHINE {
                return Err(format!(
                    "host {host:?} defines more than {MAX_TAINTS_PER_MACHINE} taints"
                ));
            }
            for taint in taints {
                if taint.key.is_empty()
                    || taint.key.len() > MAX_SCHEDULING_NAME_BYTES
                    || taint.key.chars().any(char::is_control)
                    || taint.value.len() > MAX_SCHEDULING_NAME_BYTES
                    || taint.value.chars().any(char::is_control)
                {
                    return Err(format!("taint on host {host:?} has invalid key or value"));
                }
            }
        }
        if let Some(key_path) = &self.workload_identity_key_path {
            absolute(key_path, "workload_identity_key_path")?;
        }
        if let Some(issuer) = &self.workload_identity_issuer {
            let _ = build_oidc_discovery(issuer)
                .map_err(|diag| format!("workload_identity_issuer: {}", diag.message))?;
        }
        if self.workload_identity_audiences.len() > MAX_AUDIENCE_ALLOWLIST {
            return Err(format!(
                "workload_identity_audiences must name at most {MAX_AUDIENCE_ALLOWLIST} audiences"
            ));
        }
        for audience in &self.workload_identity_audiences {
            if audience.is_empty()
                || audience.len() > MAX_CLAIM_FIELD_BYTES
                || audience.trim() != audience
                || audience.chars().any(char::is_control)
            {
                return Err(format!(
                    "workload_identity_audiences entry {audience:?} is invalid"
                ));
            }
        }
        if let Some(dir) = &self.autoscale_state_dir {
            absolute(dir, "autoscale_state_dir")?;
        }
        if self.cloud_hypervisor_endpoints.len() > crate::guest_move::MAX_CH_ENDPOINTS {
            return Err(format!(
                "cloud_hypervisor_endpoints must name at most {} entries",
                crate::guest_move::MAX_CH_ENDPOINTS
            ));
        }
        let mut seen_ch_machines = BTreeSet::new();
        for endpoint in &self.cloud_hypervisor_endpoints {
            if !machine_label(&endpoint.machine)
                || !seen_ch_machines.insert(endpoint.machine.as_str())
            {
                return Err(format!(
                    "cloud_hypervisor_endpoints machine {:?} is invalid or duplicated",
                    endpoint.machine
                ));
            }
            absolute(
                &endpoint.api_socket,
                "cloud_hypervisor_endpoints.api_socket",
            )?;
            absolute(
                &endpoint.snapshot_dir,
                "cloud_hypervisor_endpoints.snapshot_dir",
            )?;
            if endpoint.max_slots > kiln_fleet_core::live_policy::MAX_MACHINE_SLOT_CAP {
                return Err(format!(
                    "cloud_hypervisor_endpoints machine {:?} max_slots exceeds {}",
                    endpoint.machine,
                    kiln_fleet_core::live_policy::MAX_MACHINE_SLOT_CAP
                ));
            }
        }
        if self.cairn_roots.len() > MAX_CAPTURE_REPOSITORIES {
            return Err(format!(
                "cairn_roots must name at most {MAX_CAPTURE_REPOSITORIES} repositories"
            ));
        }
        for (repo, root) in &self.cairn_roots {
            if repo != &repo.to_ascii_lowercase() || !repository_name(repo) || repo.contains("..") {
                return Err(format!(
                    "cairn_roots repository {repo:?} must be canonical lowercase owner/repo"
                ));
            }
            absolute(root, "cairn_roots")?;
        }
        if let Some(cairn_bin) = &self.cairn_executable {
            absolute(cairn_bin, "cairn_executable")?;
        }
        if let Some(slurm) = &self.slurm {
            slurm.validate()?;
        }
        if self.user_hc_connections.len() > MAX_USER_HC_CONNECTIONS {
            return Err(format!(
                "user_hc_connections must name at most {MAX_USER_HC_CONNECTIONS} entries"
            ));
        }
        let mut seen_hc_ids = BTreeSet::new();
        for (id, conn) in &self.user_hc_connections {
            conn.validate(id)?;
            let canonical = HcConnectionId::parse(id)?.into_inner();
            if !seen_hc_ids.insert(canonical.clone()) {
                return Err(format!(
                    "user_hc_connections id `{canonical}` is duplicated"
                ));
            }
        }
        if self.merge_train_hooks.len() > MAX_MERGE_TRAIN_HOOKS {
            return Err(format!(
                "merge_train_hooks must name at most {MAX_MERGE_TRAIN_HOOKS} entries"
            ));
        }
        let mut seen_hook_ids = BTreeSet::new();
        for hook in &self.merge_train_hooks {
            hook.validate()?;
            if !seen_hook_ids.insert(hook.id.as_str()) {
                return Err(format!("merge_train_hooks id {:?} is duplicated", hook.id));
            }
        }
        if let Some(linear_mirror) = &self.linear_mirror {
            linear_mirror
                .validate()
                .map_err(|error| format!("linear_mirror is invalid: {error:?}"))?;
        }
        self.validate_policy()?;
        self.validate_dispatch()
    }

    fn validate_listen(&self) -> Result<(), String> {
        if self.listen.is_empty() || self.listen.len() > MAX_LISTEN_ADDRESSES {
            return Err(format!(
                "listen must name 1 to {MAX_LISTEN_ADDRESSES} addresses"
            ));
        }
        let addresses = self.listen_addresses()?;
        let mut seen = BTreeSet::new();
        for address in addresses {
            if !seen.insert(address) {
                return Err(format!("listen address {address} is duplicated"));
            }
            if !(address.ip().is_loopback() || tailnet(address.ip())) {
                return Err(format!(
                    "listen address {address} is neither loopback nor a tailnet address"
                ));
            }
        }
        Ok(())
    }

    /// Kiln posts with its own From address: refuse one that names any
    /// listed machine's `<machine>@swarm.local`.
    fn validate_from(&self, swarm: &SwarmConfig) -> Result<(), String> {
        let address = from_address(&swarm.from).to_ascii_lowercase();
        let listed = self
            .machines()
            .into_iter()
            .chain(self.operators.iter().map(String::as_str));
        for machine in listed {
            if address == format!("{machine}@{SWARM_LOCAL_DOMAIN}") {
                return Err(format!(
                    "swarm.from must be Kiln's own address, not machine {machine}'s"
                ));
            }
        }
        Ok(())
    }

    fn validate_policy(&self) -> Result<(), String> {
        let policy = &self.policy;
        policy
            .fleet()
            .validate()
            .map_err(|error| format!("policy: {}", error.message))?;
        let lease = MIN_CLAIM_LEASE_MS..=MAX_CLAIM_LEASE_MS;
        if !lease.contains(&policy.claim_lease_ms)
            || !lease.contains(&policy.max_claim_lease_ms)
            || policy.claim_lease_ms > policy.max_claim_lease_ms
        {
            return Err(format!(
                "policy claim leases must lie within {MIN_CLAIM_LEASE_MS}..={MAX_CLAIM_LEASE_MS} ms with claim_lease_ms <= max_claim_lease_ms"
            ));
        }
        Ok(())
    }

    fn validate_dispatch(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        if self.dispatch.kinds.iter().any(|kind| !seen.insert(*kind)) {
            return Err("dispatch.kinds has a duplicate kind".to_owned());
        }
        if self.dispatch.cairn_auto_import_interval_ms < MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS {
            return Err(format!(
                "dispatch.cairn_auto_import_interval_ms must be at least {MIN_CAIRN_AUTO_IMPORT_INTERVAL_MS}"
            ));
        }
        if self.dispatch.enabled {
            if self.dispatch.kinds.is_empty() {
                return Err("dispatch.kinds must name a kind when dispatch is enabled".to_owned());
            }
            if self.capture.is_none() {
                return Err("dispatch requires capture configuration".to_owned());
            }
        }
        Ok(())
    }
}

fn validate_capture(capture: &CaptureConfig) -> Result<(), String> {
    for (path, field) in [
        (&capture.git, "capture.git"),
        (&capture.tar, "capture.tar"),
        (&capture.export_root, "capture.export_root"),
        (
            &capture.verification_profiles,
            "capture.verification_profiles",
        ),
    ] {
        absolute(path, field)?;
    }
    if capture.repositories.len() > MAX_CAPTURE_REPOSITORIES {
        return Err("too many capture repositories".to_owned());
    }
    let mut seen = BTreeSet::new();
    for (repository, entry) in &capture.repositories {
        if !repository_name(repository) || !seen.insert(repository.to_ascii_lowercase()) {
            return Err(format!(
                "capture repository {repository:?} is not a unique owner/name"
            ));
        }
        absolute(&entry.authority, "capture.repositories.authority")?;
    }
    for (argv, field) in [
        (&capture.verify_argv, "capture.verify_argv"),
        (&capture.publish_argv, "capture.publish_argv"),
    ] {
        if let Some(argv) = argv {
            validate_argv(argv, field)?;
        }
    }
    Ok(())
}

fn validate_argv(argv: &[String], field: &str) -> Result<(), String> {
    let Some(program) = argv.first() else {
        return Err(format!("{field} must name a program"));
    };
    if argv.len() > MAX_ARGV || !Path::new(program).is_absolute() {
        return Err(format!(
            "{field} must start with an absolute program and hold at most {MAX_ARGV} arguments"
        ));
    }
    for argument in argv {
        if argument.len() > MAX_ARG_BYTES || argument.contains('\0') {
            return Err(format!("{field} has an oversized or NUL-bearing argument"));
        }
        // Placeholders are whole arguments; a brace anywhere else would be a
        // placeholder the operator expected to be substituted inside text.
        if (argument.contains('{') || argument.contains('}'))
            && !PLACEHOLDERS.contains(&argument.as_str())
        {
            return Err(format!(
                "{field} argument {argument:?} is not a whole known placeholder"
            ));
        }
    }
    Ok(())
}

/// Validate and normalize a `kiln-web-service` Factory Control Plane base URL.
///
/// Rejects control characters, whitespace, credentials, queries, fragments, and
/// non-HTTP(S) schemes so redirect `Location` headers cannot be injected.
///
/// # Errors
/// Returns a diagnostic when the URL is empty, oversized, malformed, or unsafe.
pub fn validate_console_url(raw: &str) -> Result<String, String> {
    if raw.is_empty() || raw.len() > MAX_CONSOLE_URL_BYTES {
        return Err(format!(
            "console_url must be non-empty and at most {MAX_CONSOLE_URL_BYTES} bytes"
        ));
    }
    if raw
        .bytes()
        .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err("console_url must not contain whitespace or control characters".to_owned());
    }
    let after_scheme = if let Some(rest) = raw.strip_prefix("https://") {
        rest
    } else if let Some(rest) = raw.strip_prefix("http://") {
        rest
    } else {
        return Err("console_url must use http:// or https://".to_owned());
    };
    let normalized_rest = after_scheme.trim_end_matches('/');
    let authority = normalized_rest.split('/').next().unwrap_or_default();
    if authority.is_empty()
        || authority.contains('@')
        || authority.starts_with(':')
        || normalized_rest.contains('?')
        || normalized_rest.contains('#')
        || normalized_rest
            .bytes()
            .any(|byte| matches!(byte, b'<' | b'>' | b'"' | b'\'' | b'`' | b'\\'))
    {
        return Err(
            "console_url must be a clean http:// or https:// base URL without credentials, query, or fragment"
                .to_owned(),
        );
    }
    let scheme = raw
        .get(..raw.len().saturating_sub(after_scheme.len()))
        .unwrap_or_default();
    Ok(format!("{scheme}{normalized_rest}"))
}

/// Resolve the unified Factory Control Plane Fleet destination URL (`<base>/?page=fleet`).
///
/// # Errors
/// Returns a diagnostic when `base_url` is malformed or unsafe.
pub fn fleet_console_target(base_url: &str) -> Result<String, String> {
    let normalized = validate_console_url(base_url)?;
    Ok(format!("{normalized}/?page=fleet"))
}

fn absolute(path: &Path, field: &str) -> Result<(), String> {
    let text = path.to_string_lossy();
    if !path.is_absolute()
        || text.len() > MAX_PATH_BYTES
        || text.contains('\0')
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(format!("{field} must be an absolute path without `..`"));
    }
    Ok(())
}

/// Maximum ASCII digit count accepted for the patch component of a `0.1.<patch>` Core version.
pub const MAX_HERDR_CORE_PATCH_DIGITS: usize = 6;

/// Generation-1 Herdr Core protocol version: `0.1.<patch>` with bounded numeric patch.
#[must_use]
pub(crate) fn valid_herdr_core_version(version: &str) -> bool {
    let Some(patch) = version.strip_prefix("0.1.") else {
        return false;
    };
    !patch.is_empty()
        && patch.len() <= MAX_HERDR_CORE_PATCH_DIGITS
        && patch.bytes().all(|byte| byte.is_ascii_digit())
}

/// `[a-z0-9][a-z0-9-]*`, bounded.
#[must_use]
pub fn machine_label(value: &str) -> bool {
    value.len() <= MAX_MACHINE_LABEL_BYTES
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

fn node_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_NODE_NAME_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
}

fn repository_name(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    let part = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte))
    };
    value.len() <= MAX_REPOSITORY_BYTES && part(owner) && part(name)
}

fn group_name(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_GROUP_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
        && !value.starts_with('.')
        && !value.ends_with('.')
}

fn slurm_identifier(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn slurm_gres_prefix(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SLURM_GRES_PREFIX_BYTES
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_' | b'.'))
        && !value.ends_with(':')
}

/// Validate an `hc` saved machine alias (`[A-Za-z0-9][A-Za-z0-9._-]*`, bounded, no `..`).
#[must_use]
pub(crate) fn valid_herdr_machine_alias(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_HERDR_MACHINE_ALIAS_BYTES
        && !value.contains("..")
        && value
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

fn valid_env_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= MAX_HC_CONNECTION_ENV_KEY_BYTES
        && key
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && key
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn valid_merge_train_hook_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_MERGE_TRAIN_HOOK_ID_BYTES
        && !matches!(id, "." | "..")
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Tailscale's address ranges: 100.64.0.0/10 and fd7a:115c:a1e0::/48.
#[must_use]
pub fn tailnet(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            let [first, second, ..] = v4.octets();
            first == 100 && (second & 0xc0) == 64
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return tailnet(IpAddr::V4(v4));
            }
            let [first, second, third, ..] = v6.segments();
            first == 0xfd7a && second == 0x115c && third == 0xa1e0
        }
    }
}

/// Structured output of zero-side-effect `kiln-fleet check-config` validation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ConfigCheckReport {
    pub ok: bool,
    pub valid: bool,
    pub schema: String,
    pub machine: String,
    pub listen: Vec<String>,
    pub dispatch: bool,
    pub swarm: bool,
    pub linear_mirror: bool,
    pub slurm_enabled: bool,
    pub peers: usize,
    pub cairn_roots: usize,
    pub user_hc_connections: usize,
    pub merge_train_hooks: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub herdr_core_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inventory_machines: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrollment_repositories: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enrollment_actors: Option<usize>,
    pub skip_path_existence: bool,
}

/// Purely parse and validate an `enrollment.json` document.
///
/// # Errors
/// Returns a diagnostic for malformed JSON, unknown fields, or invalid repository/actor entries.
pub fn validate_enrollment_json(bytes: &[u8]) -> Result<Enrollment, String> {
    let enrollment: Enrollment = serde_json::from_slice(bytes)
        .map_err(|error| format!("enrollment is malformed: {error}"))?;
    for repo in &enrollment.repositories {
        if !repository_name(repo) || repo.contains("..") {
            return Err(format!(
                "enrollment repository {repo:?} must be a valid owner/name"
            ));
        }
    }
    for actor in &enrollment.actors {
        if actor.is_empty()
            || actor.len() > MAX_ACTOR_BYTES
            || actor
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(format!("enrollment actor {actor:?} is invalid"));
        }
    }
    Ok(enrollment)
}

/// Pure build-time validation of `fleet.json` together with optional
/// `inventory.json` and `enrollment.json` payloads. Performs zero I/O.
///
/// # Errors
/// Returns the first parse or schema-validation diagnostic.
pub fn validate_config_bundle(
    config_bytes: &[u8],
    inventory_json: Option<&str>,
    enrollment_bytes: Option<&[u8]>,
    skip_path_existence: bool,
) -> Result<ConfigCheckReport, String> {
    let config = FleetConfig::from_json(config_bytes)?;
    let inventory_machines = match inventory_json {
        Some(text) => Some(HerdrInventory::from_json(text)?.machines.len()),
        None => None,
    };
    let (enrollment_repositories, enrollment_actors) = match enrollment_bytes {
        Some(bytes) => {
            let enrollment = validate_enrollment_json(bytes)?;
            (
                Some(enrollment.repositories.len()),
                Some(enrollment.actors.len()),
            )
        }
        None => (None, None),
    };
    Ok(ConfigCheckReport {
        ok: true,
        valid: true,
        schema: config.schema.clone(),
        machine: config.machine.clone(),
        listen: config.listen.clone(),
        dispatch: config.dispatch.enabled,
        swarm: config.active_swarm().is_some(),
        linear_mirror: config.active_linear_mirror().is_some(),
        slurm_enabled: config.active_slurm().is_some(),
        peers: config.peers.len(),
        cairn_roots: config.cairn_roots.len(),
        user_hc_connections: config.user_hc_connections.len(),
        merge_train_hooks: config.merge_train_hooks.len(),
        herdr_core_version: config.herdr_core.as_ref().map(|core| core.version.clone()),
        inventory_machines,
        enrollment_repositories,
        enrollment_actors,
        skip_path_existence,
    })
}

/// Thin filesystem shell for `kiln-fleet check-config`: reads bounded config
/// and optional sidecar files, then delegates to [`validate_config_bundle`].
///
/// Never mutates state or probes referenced runtime paths (such as `/var/lib/kiln-fleet`),
/// making it safe inside hermetic Nix build sandboxes.
///
/// # Errors
/// Returns a bounded diagnostic if any explicitly provided file cannot be read
/// or fails schema validation.
pub fn check_config_files(
    config_path: &Path,
    inventory_path: Option<&Path>,
    enrollment_path: Option<&Path>,
    skip_path_existence: bool,
) -> Result<ConfigCheckReport, String> {
    let config_bytes = read_bounded(config_path, MAX_CONFIG_BYTES)?;
    let inventory_text = match inventory_path {
        Some(path) => {
            let bytes = read_bounded(path, crate::dispatch::MAX_INVENTORY_BYTES)?;
            let text = String::from_utf8(bytes)
                .map_err(|error| format!("{} is not valid UTF-8: {error}", path.display()))?;
            Some(text)
        }
        None => None,
    };
    let enrollment_bytes = match enrollment_path {
        Some(path) => Some(read_bounded(path, crate::store::MAX_ENROLLMENT_BYTES)?),
        None => None,
    };
    validate_config_bundle(
        &config_bytes,
        inventory_text.as_deref(),
        enrollment_bytes.as_deref(),
        skip_path_existence,
    )
}

/// Read at most `maximum` bytes from one file; a larger file is refused.
///
/// # Errors
/// Returns a diagnostic for an unreadable or oversized file.
pub fn read_bounded(path: &Path, maximum: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let file = std::fs::File::open(path)
        .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(maximum.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("{} cannot be read: {error}", path.display()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > maximum {
        return Err(format!("{} exceeds {maximum} bytes", path.display()));
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) fn tests_fixture_for_cli() -> serde_json::Value {
    tests::document()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    pub(crate) fn document() -> Value {
        json!({
            "schema": "kiln.fleet.v1",
            "machine": "britton-desktop",
            "listen": ["127.0.0.1:8095", "100.110.43.11:8095"],
            "peers": { "aspen3-1.bison-tailor.ts.net.": "aspen3" },
            "operators": ["britton-desktop"],
            "tailscale": "/run/current-system/sw/bin/tailscale",
            "implementer": { "database": "/var/lib/kiln/implementer.sqlite", "enrollment": "/etc/kiln/enrollment.json" },
            "inventory": "/etc/kiln/fleet-inventory.json",
            "swarm": {
                "enabled": true,
                "executable": "/run/current-system/sw/bin/iroh-news",
                "state_dir": "/var/lib/kiln/swarm",
                "from": "kiln <kiln@swarm.local>"
            },
            "decision_group": "bots.general",
            "capture": {
                "git": "/run/current-system/sw/bin/git",
                "tar": "/run/current-system/sw/bin/tar",
                "export_root": "/var/lib/kiln/exports",
                "verification_profiles": "/etc/kiln/profiles",
                "repositories": { "OnixResearch/kiln": { "authority": "/etc/kiln/authority.json" } },
                "verify_argv": ["/run/current-system/sw/bin/kiln-web-service", "verify-implementation", "--attempt", "{attempt}", "--handoff", "{handoff}"],
                "publish_argv": null
            },
            "policy": { "tick_ms": 15000 },
            "dispatch": { "enabled": true, "kinds": ["omp", "claude"] }
        })
    }

    fn parse(value: &Value) -> Result<FleetConfig, String> {
        FleetConfig::from_json(&serde_json::to_vec(value).map_err(|error| error.to_string())?)
    }

    fn refused(edit: impl FnOnce(&mut Value)) -> bool {
        let mut value = document();
        edit(&mut value);
        parse(&value).is_err()
    }

    /// Set `pointer`, inserting the last key into its parent object.
    fn set(value: &mut Value, pointer: &str, replacement: Value) {
        let Some((parent, key)) = pointer.rsplit_once('/') else {
            return;
        };
        if let Some(Value::Object(object)) = value.pointer_mut(parent) {
            object.insert(key.to_owned(), replacement);
        }
    }

    #[test]
    fn core_observation_pins_version_and_refuses_ambiguous_hosts() {
        let mut value = document();
        for accepted in ["0.1.18", "0.1.19", "0.1.20"] {
            set(
                &mut value,
                "/herdr_core",
                json!({"socket":"/run/kiln/core.sock","version":accepted,"hosts":{"britton-desktop":"","aspen3":"west"}}),
            );
            assert!(parse(&value).is_ok(), "{accepted}");
        }
        set(
            &mut value,
            "/herdr_core",
            json!({"socket":"/run/kiln/core.sock","version":"0.1.19","hosts":{"britton-desktop":"","aspen3":"west"}}),
        );
        for (field, invalid) in [
            ("socket", json!("relative.sock")),
            ("version", json!("0.2.0")),
            ("version", json!("")),
            ("version", json!("0.1.")),
            ("version", json!("0.1.19-dev")),
            ("version", json!("0.1.abc")),
            ("version", json!("1.0.0")),
            ("hosts", json!({"britton-desktop":"west","aspen3":"west"})),
            ("hosts", json!({"not-enrolled":"west"})),
        ] {
            let mut rejected = value.clone();
            set(
                &mut rejected,
                &format!("/herdr_core/{field}"),
                invalid.clone(),
            );
            assert!(parse(&rejected).is_err(), "{field}={invalid}");
        }
    }

    #[test]
    fn the_positive_document_is_admitted_with_defaults() {
        let config = parse(&document()).unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(config.policy.attempt_lease_ms, DEFAULT_ATTEMPT_LEASE_MS);
        assert_eq!(config.policy.claim_lease_ms, DEFAULT_CLAIM_LEASE_MS);
        assert!(config.is_operator("britton-desktop"));
        assert!(!config.is_operator("aspen3"));
        assert_eq!(
            config.machines().into_iter().collect::<Vec<_>>(),
            vec!["aspen3", "britton-desktop"]
        );
        let mut minimal = document();
        if let Some(object) = minimal.as_object_mut() {
            object.remove("decision_group");
            object.remove("policy");
        }
        set(&mut minimal, "/swarm", Value::Null);
        let minimal = parse(&minimal).unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(minimal.decision_group, DEFAULT_DECISION_GROUP);
        assert!(minimal.active_swarm().is_none());
    }

    #[test]
    fn invalid_documents_are_refused() {
        assert!(refused(|value| set(
            value,
            "/schema",
            json!("kiln.fleet.v2")
        )));
        assert!(refused(|value| set(value, "/machine", json!("Britton"))));
        assert!(refused(|value| set(value, "/listen", json!([]))));
        assert!(refused(|value| set(
            value,
            "/listen",
            json!(["0.0.0.0:8095"])
        )));
        assert!(refused(|value| set(
            value,
            "/listen",
            json!(["192.168.1.2:8095"])
        )));
        assert!(refused(|value| set(
            value,
            "/listen",
            json!(["localhost:8095"])
        )));
        assert!(refused(|value| set(
            value,
            "/listen",
            json!(["127.0.0.1:8095", "127.0.0.1:8095"])
        )));
        assert!(refused(|value| set(value, "/operators", json!(["aspen9"]))));
        assert!(refused(|value| set(
            value,
            "/peers",
            json!({"node": "Aspen"})
        )));
        assert!(refused(|value| set(
            value,
            "/tailscale",
            json!("tailscale")
        )));
        assert!(refused(|value| set(
            value,
            "/implementer/database",
            json!("/a/../b")
        )));
        assert!(refused(|value| set(
            value,
            "/decision_group",
            json!("bots general")
        )));
        assert!(refused(|value| {
            if let Some(object) = value.as_object_mut() {
                object.insert("unknown".into(), json!(1));
            }
        }));
        assert!(refused(|value| set(value, "/policy/max_nudges", json!(99))));
        assert!(refused(|value| set(
            value,
            "/policy/stale_keep_waiting_leases",
            json!(0)
        )));
        assert!(refused(|value| set(
            value,
            "/policy/claim_lease_ms",
            json!(1)
        )));
        assert!(refused(|value| set(value, "/dispatch/kinds", json!([]))));
        assert!(refused(|value| set(
            value,
            "/dispatch/kinds",
            json!(["gemini"])
        )));
        assert!(refused(|value| set(
            value,
            "/dispatch/kinds",
            json!(["omp", "omp"])
        )));
        assert!(refused(|value| set(value, "/capture", Value::Null)));
        assert!(refused(|value| set(
            value,
            "/capture/verify_argv",
            json!(["relative", "{attempt}"])
        )));
        assert!(refused(|value| set(
            value,
            "/capture/verify_argv",
            json!(["/bin/v", "--attempt={attempt}"])
        )));
        assert!(refused(|value| set(
            value,
            "/capture/verify_argv",
            json!(["/bin/v", "{secret}"])
        )));
        assert!(refused(|value| set(
            value,
            "/capture/repositories",
            json!({"not-a-repository": {"authority": "/a.json"}})
        )));
        // Dispatch off runs the claim authority alone and needs no capture.
        let mut claims_only = document();
        set(
            &mut claims_only,
            "/dispatch",
            json!({"enabled": false, "kinds": []}),
        );
        set(&mut claims_only, "/capture", Value::Null);
        assert!(parse(&claims_only).is_ok());
    }

    #[test]
    fn kiln_must_post_with_its_own_from_address() {
        for from in [
            "britton <britton-desktop@swarm.local>",
            "aspen3@swarm.local",
            "x <ASPEN3@SWARM.LOCAL>",
        ] {
            assert!(
                refused(|value| set(value, "/swarm/from", json!(from))),
                "{from}"
            );
        }
        let mut other = document();
        set(
            &mut other,
            "/swarm/from",
            json!("kiln-desktop <kiln-desktop@swarm.local>"),
        );
        assert!(parse(&other).is_ok());
    }

    #[test]
    fn tailnet_ranges_are_exact() {
        for (address, expected) in [
            ("100.64.0.1", true),
            ("100.127.255.255", true),
            ("100.128.0.1", false),
            ("100.63.255.255", false),
            ("fd7a:115c:a1e0::1", true),
            ("fd7a:115c:a1e1::1", false),
            ("::ffff:100.100.1.1", true),
        ] {
            let ip: IpAddr = address.parse().unwrap_or_else(|_| unreachable!());
            assert_eq!(tailnet(ip), expected, "{address}");
        }
    }

    #[test]
    fn console_url_validation_accepts_clean_http_urls_and_refuses_injection() {
        for (raw, expected) in [
            (
                "https://britton-desktop.bison-tailor.ts.net:9443",
                "https://britton-desktop.bison-tailor.ts.net:9443/?page=fleet",
            ),
            (
                "https://britton-desktop.bison-tailor.ts.net:9443/",
                "https://britton-desktop.bison-tailor.ts.net:9443/?page=fleet",
            ),
            (
                "http://127.0.0.1:8080/kiln/",
                "http://127.0.0.1:8080/kiln/?page=fleet",
            ),
            ("http://[::1]:8080", "http://[::1]:8080/?page=fleet"),
        ] {
            assert_eq!(fleet_console_target(raw).as_deref(), Ok(expected), "{raw}");
            let mut value = document();
            set(&mut value, "/console_url", json!(raw));
            assert!(parse(&value).is_ok(), "{raw}");
        }

        let oversized = format!("https://example.com/{}", "a".repeat(MAX_CONSOLE_URL_BYTES));
        for bad in [
            "",
            " ",
            "https://",
            "https:///fleet",
            "javascript:alert(1)",
            "ftp://example.com",
            "https://example.com\r\nX-Injected: 1",
            "https://example.com\n",
            "https://example.com/a b",
            "https://user@example.com",
            "https://:8080",
            "https://example.com/?x=1",
            "https://example.com/#frag",
            "https://example.com/<script>",
            &oversized,
        ] {
            assert!(validate_console_url(bad).is_err(), "{bad:?}");
            assert!(
                refused(|value| set(value, "/console_url", json!(bad))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn repository_scan_roots_are_optional_bounded_and_absolute() {
        let mut positive = document();
        set(
            &mut positive,
            "/repository_scan_roots",
            json!(["/home/brittonr/git", "/var/lib/kiln/repos"]),
        );
        let parsed = parse(&positive).unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(parsed.repository_scan_roots.len(), 2);

        assert!(refused(|value| set(
            value,
            "/repository_scan_roots",
            json!(["relative/path"])
        )));
        assert!(refused(|value| set(
            value,
            "/repository_scan_roots",
            json!(["/home/../etc"])
        )));
        let too_many: Vec<String> = (0..=MAX_REPOSITORY_SCAN_ROOTS)
            .map(|i| format!("/tmp/scan-{i}"))
            .collect();
        assert!(refused(|value| set(
            value,
            "/repository_scan_roots",
            json!(too_many)
        )));
    }

    #[test]
    fn static_disruption_budgets_and_taints_validate_cleanly() {
        let mut positive = document();
        set(
            &mut positive,
            "/disruption_budgets",
            json!([
                {
                    "name": "gpu-fleet",
                    "hosts": ["aspen3"],
                    "max_unavailable": 1
                }
            ]),
        );
        set(
            &mut positive,
            "/taints",
            json!({
                "aspen3": [
                    {
                        "key": "gpu",
                        "value": "nvidia",
                        "effect": "NoSchedule"
                    }
                ]
            }),
        );
        let parsed = parse(&positive).unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(parsed.disruption_budgets.len(), 1);
        assert_eq!(parsed.taints.get("aspen3").map(Vec::len), Some(1));

        // Negative: unknown host in budget
        assert!(refused(|value| set(
            value,
            "/disruption_budgets",
            json!([
                {
                    "name": "bad-host",
                    "hosts": ["unknown-box"],
                    "max_unavailable": 1
                }
            ])
        )));
        // Negative: duplicate budget name
        assert!(refused(|value| set(
            value,
            "/disruption_budgets",
            json!([
                { "name": "dup", "hosts": ["aspen3"], "max_unavailable": 1 },
                { "name": "dup", "hosts": ["aspen3"], "max_unavailable": 1 }
            ])
        )));
        // Negative: empty hosts
        assert!(refused(|value| set(
            value,
            "/disruption_budgets",
            json!([{ "name": "empty", "hosts": [], "max_unavailable": 1 }])
        )));
        // Negative: unknown host in taints
        assert!(refused(|value| set(
            value,
            "/taints",
            json!({ "ghost": [{ "key": "gpu", "effect": "NoSchedule" }] })
        )));
        // Negative: empty taint key
        assert!(refused(|value| set(
            value,
            "/taints",
            json!({ "aspen3": [{ "key": "", "effect": "NoSchedule" }] })
        )));
    }

    #[test]
    fn workload_identity_overrides_are_optional_and_validated() {
        let mut positive = document();
        set(
            &mut positive,
            "/workload_identity_key_path",
            json!("/var/lib/kiln/workload-identity-keys.json"),
        );
        set(
            &mut positive,
            "/workload_identity_issuer",
            json!("https://kiln.internal:8095"),
        );
        set(
            &mut positive,
            "/workload_identity_audiences",
            json!(["kiln-deploy", "nix-cache"]),
        );
        let parsed = parse(&positive).unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(
            parsed.workload_identity_key_path,
            Some(PathBuf::from("/var/lib/kiln/workload-identity-keys.json"))
        );
        assert_eq!(
            parsed.workload_identity_issuer.as_deref(),
            Some("https://kiln.internal:8095")
        );
        assert_eq!(
            parsed.workload_identity_audiences,
            vec!["kiln-deploy".to_owned(), "nix-cache".to_owned()]
        );

        assert!(refused(|value| set(
            value,
            "/workload_identity_key_path",
            json!("relative/keys.json")
        )));
        assert!(refused(|value| set(
            value,
            "/workload_identity_issuer",
            json!("not-a-url")
        )));
        assert!(refused(|value| set(
            value,
            "/workload_identity_audiences",
            json!([""])
        )));
    }

    #[test]
    fn live_sdlc_control_fields_are_optional_and_validated() {
        let base = parse(&document()).unwrap_or_else(|error| unreachable!("{error}"));
        assert!(!base.autonomous_reconcile);
        assert!(!base.auto_remediate);
        assert_eq!(base.wal_mode, None);
        assert_eq!(base.autoscale_state_dir, None);
        assert!(base.cloud_hypervisor_endpoints.is_empty());
        assert_eq!(base.source_path, None);

        let mut positive = document();
        set(&mut positive, "/autonomous_reconcile", json!(true));
        set(&mut positive, "/auto_remediate", json!(true));
        set(&mut positive, "/wal_mode", json!(true));
        set(
            &mut positive,
            "/autoscale_state_dir",
            json!("/var/lib/kiln/autoscale"),
        );
        set(
            &mut positive,
            "/cloud_hypervisor_endpoints",
            json!([{
                "machine": "aspen3",
                "api_socket": "/run/cloud-hypervisor/aspen3.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 4
            }]),
        );
        let parsed = parse(&positive).unwrap_or_else(|error| unreachable!("{error}"));
        assert!(parsed.autonomous_reconcile);
        assert!(parsed.auto_remediate);
        assert_eq!(parsed.wal_mode, Some(true));
        assert_eq!(
            parsed.autoscale_state_dir,
            Some(PathBuf::from("/var/lib/kiln/autoscale"))
        );
        assert_eq!(parsed.cloud_hypervisor_endpoints.len(), 1);

        let dir = tempfile::tempdir().unwrap_or_else(|error| unreachable!("{error}"));
        let cfg_path = dir.path().join("fleet.json");
        let encoded = serde_json::to_vec(&positive).unwrap_or_else(|error| unreachable!("{error}"));
        std::fs::write(&cfg_path, encoded).unwrap_or_else(|error| unreachable!("{error}"));
        let loaded = FleetConfig::load(&cfg_path).unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(loaded.source_path, Some(cfg_path));

        assert!(refused(|value| set(
            value,
            "/autoscale_state_dir",
            json!("relative/autoscale")
        )));
        assert!(refused(|value| set(
            value,
            "/cloud_hypervisor_endpoints",
            json!([{
                "machine": "aspen3",
                "api_socket": "relative.sock",
                "snapshot_dir": "/var/lib/kiln/snapshots",
                "max_slots": 4
            }])
        )));
        assert!(refused(|value| set(
            value,
            "/cloud_hypervisor_endpoints",
            json!([
                {
                    "machine": "aspen3",
                    "api_socket": "/run/ch/a.sock",
                    "snapshot_dir": "/var/lib/kiln/snapshots",
                    "max_slots": 4
                },
                {
                    "machine": "aspen3",
                    "api_socket": "/run/ch/b.sock",
                    "snapshot_dir": "/var/lib/kiln/snapshots",
                    "max_slots": 4
                }
            ])
        )));
    }

    #[test]
    fn cairn_roots_and_cairn_executable_validate_strictly() {
        let mut positive = document();
        set(
            &mut positive,
            "/cairn_roots",
            json!({ "onixresearch/kiln": "/home/brittonr/git/OnixResearch/kiln" }),
        );
        set(
            &mut positive,
            "/cairn_executable",
            json!("/run/current-system/sw/bin/cairn"),
        );
        let parsed = parse(&positive).unwrap_or_else(|error| unreachable!("{error}"));
        assert_eq!(
            parsed.cairn_roots.get("onixresearch/kiln"),
            Some(&PathBuf::from("/home/brittonr/git/OnixResearch/kiln"))
        );
        assert_eq!(
            parsed.cairn_executable,
            Some(PathBuf::from("/run/current-system/sw/bin/cairn"))
        );

        assert!(refused(|value| set(
            value,
            "/cairn_roots",
            json!({ "OnixResearch/kiln": "/home/brittonr/git/OnixResearch/kiln" })
        )));
        assert!(refused(|value| set(
            value,
            "/cairn_roots",
            json!({ "onixresearch/kiln": "relative/kiln" })
        )));
        assert!(refused(|value| set(
            value,
            "/cairn_roots",
            json!({ "../evil": "/home/brittonr/git/OnixResearch/kiln" })
        )));
        assert!(refused(|value| set(
            value,
            "/cairn_executable",
            json!("cairn")
        )));
    }

    fn valid_inventory_json() -> String {
        json!({
            "schema": "kiln.fleet-inventory.v1",
            "executable": "/run/current-system/sw/bin/hc",
            "session": "kiln",
            "environment": {
                "home": "/home/brittonr",
                "path": "/run/current-system/sw/bin"
            },
            "machines": [{
                "label": "britton-desktop",
                "worktree_root": "/home/brittonr/.local/state/worktrees",
                "repositories": {
                    "OnixResearch/kiln": "/home/brittonr/git/OnixResearch/kiln"
                },
                "agents": [{
                    "kind": "omp",
                    "slots": 2
                }]
            }]
        })
        .to_string()
    }

    #[test]
    fn validate_config_bundle_accepts_full_build_time_bundle() {
        let mut cfg = document();
        set(
            &mut cfg,
            "/herdr_core",
            json!({
                "socket": "/run/kiln/core.sock",
                "version": "0.1.19",
                "hosts": { "britton-desktop": "", "aspen3": "aspen3" }
            }),
        );
        set(
            &mut cfg,
            "/cairn_roots",
            json!({
                "onixresearch/kiln": "/home/brittonr/git/OnixResearch/kiln",
                "onixresearch/kiln-cockpit-gui": "/home/brittonr/git/OnixResearch/kiln-cockpit-gui"
            }),
        );
        let cfg_bytes = serde_json::to_vec(&cfg).unwrap_or_else(|e| unreachable!("{e}"));
        let inv_json = valid_inventory_json();
        let enr_bytes = serde_json::to_vec(&json!({
            "repositories": ["OnixResearch/kiln", "OnixResearch/kiln-cockpit-gui"],
            "actors": ["britton-desktop", "aspen3"]
        }))
        .unwrap_or_else(|e| unreachable!("{e}"));

        let report = validate_config_bundle(&cfg_bytes, Some(&inv_json), Some(&enr_bytes), true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(report.ok);
        assert!(report.valid);
        assert_eq!(report.machine, "britton-desktop");
        assert_eq!(report.peers, 1);
        assert_eq!(report.cairn_roots, 2);
        assert_eq!(report.herdr_core_version.as_deref(), Some("0.1.19"));
        assert_eq!(report.inventory_machines, Some(1));
        assert_eq!(report.enrollment_repositories, Some(2));
        assert_eq!(report.enrollment_actors, Some(2));
        assert!(report.skip_path_existence);
    }

    #[test]
    fn validate_config_bundle_rejects_bad_herdr_core_cairn_roots_inventory_and_enrollment() {
        // 1. Invalid herdr_core.version
        let mut bad_hc = document();
        set(
            &mut bad_hc,
            "/herdr_core",
            json!({
                "socket": "/run/kiln/core.sock",
                "version": "0.2.0",
                "hosts": { "britton-desktop": "" }
            }),
        );
        let bad_hc_bytes = serde_json::to_vec(&bad_hc).unwrap_or_else(|e| unreachable!("{e}"));
        assert!(validate_config_bundle(&bad_hc_bytes, None, None, true).is_err());

        // 2. Bad cairn_roots (non-canonical uppercase key + relative path)
        for bad_roots in [
            json!({ "OnixResearch/kiln": "/home/brittonr/git/OnixResearch/kiln" }),
            json!({ "onixresearch/kiln": "relative/checkout" }),
            json!({ "onixresearch/kiln": "/var/lib/../etc" }),
            json!({ "bad-repo-no-slash": "/var/lib/kiln" }),
        ] {
            let mut bad_cfg = document();
            set(&mut bad_cfg, "/cairn_roots", bad_roots);
            let bytes = serde_json::to_vec(&bad_cfg).unwrap_or_else(|e| unreachable!("{e}"));
            assert!(validate_config_bundle(&bytes, None, None, true).is_err());
        }

        let valid_cfg_bytes =
            serde_json::to_vec(&document()).unwrap_or_else(|e| unreachable!("{e}"));

        // 3. Bad inventory.json (malformed JSON, wrong schema, relative executable)
        for bad_inv in [
            "{not-json",
            r#"{"schema":"wrong.v1","executable":"/bin/hc","session":"kiln","environment":{"home":"/h","path":"/bin"},"machines":[]}"#,
            r#"{"schema":"kiln.fleet-inventory.v1","executable":"relative/hc","session":"kiln","environment":{"home":"/h","path":"/bin"},"machines":[]}"#,
        ] {
            assert!(
                validate_config_bundle(&valid_cfg_bytes, Some(bad_inv), None, true).is_err(),
                "expected bad inventory refusal for {bad_inv}"
            );
        }

        // 4. Bad enrollment.json (malformed JSON, unknown field, invalid repo, bad actor)
        for bad_enr in [
            br#"{not-json"#.as_slice(),
            br#"{"repositories":["OnixResearch/kiln"],"actors":["op"],"extra":1}"#.as_slice(),
            br#"{"repositories":["not-a-repo"],"actors":["op"]}"#.as_slice(),
            br#"{"repositories":["../evil"],"actors":["op"]}"#.as_slice(),
            br#"{"repositories":["OnixResearch/kiln"],"actors":[""]}"#.as_slice(),
            br#"{"repositories":["OnixResearch/kiln"],"actors":["bad actor"]}"#.as_slice(),
        ] {
            assert!(
                validate_config_bundle(&valid_cfg_bytes, None, Some(bad_enr), true).is_err(),
                "expected bad enrollment refusal"
            );
        }
    }

    #[test]
    fn check_config_files_reads_bundle_without_requiring_runtime_state_dirs() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let cfg_path = dir.path().join("fleet.json");
        let inv_path = dir.path().join("inventory.json");
        let enr_path = dir.path().join("enrollment.json");

        let mut cfg = document();
        set(
            &mut cfg,
            "/cairn_roots",
            json!({ "onixresearch/kiln": "/nonexistent/sandbox/kiln" }),
        );
        std::fs::write(
            &cfg_path,
            serde_json::to_vec(&cfg).unwrap_or_else(|e| unreachable!("{e}")),
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
        std::fs::write(&inv_path, valid_inventory_json()).unwrap_or_else(|e| unreachable!("{e}"));
        std::fs::write(
            &enr_path,
            br#"{"repositories":["OnixResearch/kiln"],"actors":["britton-desktop"]}"#,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));

        let report = check_config_files(&cfg_path, Some(&inv_path), Some(&enr_path), true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(report.ok);
        assert_eq!(report.cairn_roots, 1);
        assert_eq!(report.inventory_machines, Some(1));
        assert_eq!(report.enrollment_repositories, Some(1));

        // Missing explicit inventory file fails closed.
        let missing = dir.path().join("missing-inventory.json");
        assert!(check_config_files(&cfg_path, Some(&missing), None, true).is_err());
    }

    fn valid_slurm_json() -> Value {
        json!({
            "enabled": true,
            "cluster": "onix-hpc",
            "default_partition": "gpu-a100",
            "allowed_partitions": ["gpu-a100", "cpu"],
            "account": "research",
            "qos": "normal",
            "sbatch": "/run/current-system/sw/bin/sbatch",
            "squeue": "/run/current-system/sw/bin/squeue",
            "scancel": "/run/current-system/sw/bin/scancel",
            "sacct": "/run/current-system/sw/bin/sacct",
            "sinfo": "/run/current-system/sw/bin/sinfo",
            "work_dir": "/var/lib/kiln/slurm",
            "max_cpus": 64,
            "max_memory_mb": 262_144,
            "max_gpus": 8,
            "max_time_limit_minutes": 1_440,
            "max_in_flight": 16,
            "gres_gpu_prefix": "gpu:a100"
        })
    }

    #[test]
    fn slurm_config_validates_bounds_and_reports_check_config_status() {
        let base_bytes = serde_json::to_vec(&document()).unwrap_or_else(|e| unreachable!("{e}"));
        let base_report = validate_config_bundle(&base_bytes, None, None, true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(!base_report.slurm_enabled);

        let mut enabled_cfg = document();
        set(&mut enabled_cfg, "/slurm", valid_slurm_json());
        let parsed = parse(&enabled_cfg).unwrap_or_else(|e| unreachable!("{e}"));
        assert!(parsed.active_slurm().is_some());
        let enabled_bytes =
            serde_json::to_vec(&enabled_cfg).unwrap_or_else(|e| unreachable!("{e}"));
        let enabled_report = validate_config_bundle(&enabled_bytes, None, None, true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(enabled_report.slurm_enabled);

        let mut disabled_cfg = enabled_cfg.clone();
        set(&mut disabled_cfg, "/slurm/enabled", json!(false));
        let disabled_bytes =
            serde_json::to_vec(&disabled_cfg).unwrap_or_else(|e| unreachable!("{e}"));
        let disabled_report = validate_config_bundle(&disabled_bytes, None, None, true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert!(!disabled_report.slurm_enabled);

        // Negative cases: invalid identifiers, default_partition not in allowed, bad paths, out-of-bounds.
        for (pointer, bad) in [
            ("/slurm/cluster", json!("")),
            ("/slurm/cluster", json!("-bad-cluster")),
            ("/slurm/default_partition", json!("missing-part")),
            ("/slurm/allowed_partitions", json!([])),
            ("/slurm/allowed_partitions", json!(["gpu-a100", "gpu-a100"])),
            ("/slurm/account", json!("bad account")),
            ("/slurm/qos", json!("")),
            ("/slurm/gres_gpu_prefix", json!("gpu:")),
            ("/slurm/sbatch", json!("relative/sbatch")),
            ("/slurm/work_dir", json!("/var/lib/../etc")),
            ("/slurm/max_cpus", json!(0)),
            ("/slurm/max_cpus", json!(MAX_SLURM_CPUS_LIMIT + 1)),
            ("/slurm/max_memory_mb", json!(64)),
            ("/slurm/max_memory_mb", json!(MAX_SLURM_MEMORY_MB_LIMIT + 1)),
            ("/slurm/max_gpus", json!(MAX_SLURM_GPUS_LIMIT + 1)),
            ("/slurm/max_time_limit_minutes", json!(0)),
            (
                "/slurm/max_time_limit_minutes",
                json!(MAX_SLURM_TIME_LIMIT_MINUTES + 1),
            ),
            ("/slurm/max_in_flight", json!(0)),
            ("/slurm/max_in_flight", json!(MAX_SLURM_IN_FLIGHT_LIMIT + 1)),
        ] {
            let mut bad_cfg = enabled_cfg.clone();
            set(&mut bad_cfg, pointer, bad.clone());
            assert!(
                parse(&bad_cfg).is_err(),
                "expected reject for {pointer}={bad}"
            );
        }
    }

    #[test]
    fn user_hc_connections_validates_bounds_and_reports_check_config_count() {
        let base_bytes = serde_json::to_vec(&document()).unwrap_or_else(|e| unreachable!("{e}"));
        let base_report = validate_config_bundle(&base_bytes, None, None, true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(base_report.user_hc_connections, 0);

        let mut cfg = document();
        set(
            &mut cfg,
            "/user_hc_connections",
            json!({
                "alice-local": {
                    "owner": "alice@onix.dev",
                    "label": "Alice Local HC",
                    "executable": "/run/current-system/sw/bin/hc",
                    "socket_path": "/run/user/1001/herdr-core/daemon.sock",
                    "herdr_machine": "alice-workstation",
                    "machine": "britton-desktop",
                    "environment": { "CUSTOM_TAG": "alice" }
                }
            }),
        );
        let parsed = parse(&cfg).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(parsed.user_hc_connections.len(), 1);
        let bytes = serde_json::to_vec(&cfg).unwrap_or_else(|e| unreachable!("{e}"));
        let report = validate_config_bundle(&bytes, None, None, true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(report.user_hc_connections, 1);

        // Reject reserved "all" key and case-insensitive duplicates.
        for bad_map in [
            json!({
                "all": {
                    "owner": "alice@onix.dev",
                    "label": "Reserved",
                    "executable": "/usr/bin/hc"
                }
            }),
            json!({
                "ALL": {
                    "owner": "alice@onix.dev",
                    "label": "Reserved Upper",
                    "executable": "/usr/bin/hc"
                }
            }),
            json!({
                "Alice": {
                    "owner": "alice@onix.dev",
                    "label": "Dup 1",
                    "executable": "/usr/bin/hc"
                },
                "alice": {
                    "owner": "alice@onix.dev",
                    "label": "Dup 2",
                    "executable": "/usr/bin/hc"
                }
            }),
            json!({
                "../bad": {
                    "owner": "alice@onix.dev",
                    "label": "Bad Id",
                    "executable": "/usr/bin/hc"
                }
            }),
            json!({
                "alice-local": {
                    "owner": "bad owner!",
                    "label": "Bad Owner",
                    "executable": "/usr/bin/hc"
                }
            }),
            json!({
                "alice-local": {
                    "owner": "alice@onix.dev",
                    "label": "   ",
                    "executable": "/usr/bin/hc"
                }
            }),
            json!({
                "alice-local": {
                    "owner": "alice@onix.dev",
                    "label": "Relative Exec",
                    "executable": "relative/hc"
                }
            }),
            json!({
                "alice-local": {
                    "owner": "alice@onix.dev",
                    "label": "Traversal Socket",
                    "executable": "/usr/bin/hc",
                    "socket_path": "/run/../etc/passwd"
                }
            }),
            json!({
                "alice-local": {
                    "owner": "alice@onix.dev",
                    "label": "Bad Env Key",
                    "executable": "/usr/bin/hc",
                    "environment": { "1BAD": "val" }
                }
            }),
            json!({
                "alice-local": {
                    "owner": "alice@onix.dev",
                    "label": "Bad Alias",
                    "executable": "/usr/bin/hc",
                    "herdr_machine": "../escape"
                }
            }),
        ] {
            let mut bad_cfg = document();
            set(&mut bad_cfg, "/user_hc_connections", bad_map.clone());
            assert!(
                parse(&bad_cfg).is_err(),
                "expected reject for user_hc_connections={bad_map}"
            );
        }
    }

    #[test]
    fn merge_train_hooks_validates_bounds_and_reports_check_config_count() {
        let base_bytes = serde_json::to_vec(&document()).unwrap_or_else(|e| unreachable!("{e}"));
        let base_report = validate_config_bundle(&base_bytes, None, None, true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(base_report.merge_train_hooks, 0);

        let mut cfg = document();
        set(
            &mut cfg,
            "/merge_train_hooks",
            json!([
                {
                    "id": "notify.conflicts_v1",
                    "events": ["paused", "culprit_ejected", "logic_conflict_kickback"],
                    "executable": "/run/current-system/sw/bin/mt-notify",
                    "args": ["--channel", "ops"]
                },
                {
                    "id": "audit-all",
                    "executable": "/run/current-system/sw/bin/mt-audit",
                    "timeout_ms": 5_000,
                    "enabled": false
                }
            ]),
        );
        let parsed = parse(&cfg).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(parsed.merge_train_hooks.len(), 2);
        let first = parsed
            .merge_train_hooks
            .first()
            .unwrap_or_else(|| unreachable!());
        assert!(first.enabled);
        assert_eq!(first.timeout_ms, DEFAULT_MERGE_TRAIN_HOOK_TIMEOUT_MS);
        assert!(first.matches(MergeTrainEventKind::Paused));
        assert!(!first.matches(MergeTrainEventKind::Enqueued));
        let second = parsed
            .merge_train_hooks
            .get(1)
            .unwrap_or_else(|| unreachable!());
        assert!(!second.enabled);
        assert!(!second.matches(MergeTrainEventKind::Paused));

        let bytes = serde_json::to_vec(&cfg).unwrap_or_else(|e| unreachable!("{e}"));
        let report = validate_config_bundle(&bytes, None, None, true)
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(report.merge_train_hooks, 2);

        let too_many_hooks: Vec<Value> = (0..=MAX_MERGE_TRAIN_HOOKS)
            .map(|idx| {
                json!({
                    "id": format!("hook-{idx}"),
                    "executable": "/usr/bin/true"
                })
            })
            .collect();
        let too_many_args: Vec<String> = (0..=MAX_MERGE_TRAIN_HOOK_ARGS)
            .map(|idx| format!("--arg-{idx}"))
            .collect();
        let oversized_id = "a".repeat(MAX_MERGE_TRAIN_HOOK_ID_BYTES + 1);

        for bad_hooks in [
            // Duplicate IDs
            json!([
                { "id": "dup", "executable": "/usr/bin/true" },
                { "id": "dup", "executable": "/usr/bin/false" }
            ]),
            // Too many hooks (> 16)
            json!(too_many_hooks),
            // Empty / oversized / invalid IDs
            json!([{ "id": "", "executable": "/usr/bin/true" }]),
            json!([{ "id": oversized_id, "executable": "/usr/bin/true" }]),
            json!([{ "id": "bad id", "executable": "/usr/bin/true" }]),
            json!([{ "id": "..", "executable": "/usr/bin/true" }]),
            json!([{ "id": "slash/id", "executable": "/usr/bin/true" }]),
            // Relative executable path
            json!([{ "id": "rel", "executable": "bin/hook" }]),
            // Parent-dir traversal in executable path
            json!([{ "id": "trav", "executable": "/usr/local/../bin/hook" }]),
            // Control character in executable path
            json!([{ "id": "ctrl", "executable": "/usr/bin/hook\n" }]),
            // Timeout out of bounds (0 and > 60s)
            json!([{ "id": "zero", "executable": "/usr/bin/true", "timeout_ms": 0 }]),
            json!([{ "id": "huge", "executable": "/usr/bin/true", "timeout_ms": MAX_MERGE_TRAIN_HOOK_TIMEOUT_MS + 1 }]),
            // Too many args (> 32)
            json!([{ "id": "args", "executable": "/usr/bin/true", "args": too_many_args }]),
            // NUL byte in arg
            json!([{ "id": "nul", "executable": "/usr/bin/true", "args": ["ok\0bad"] }]),
            // Unknown event kind
            json!([{ "id": "ev", "executable": "/usr/bin/true", "events": ["not_a_real_event"] }]),
            // Unknown field rejected by deny_unknown_fields
            json!([{ "id": "unk", "executable": "/usr/bin/true", "extra": 1 }]),
        ] {
            let mut bad_cfg = document();
            set(&mut bad_cfg, "/merge_train_hooks", bad_hooks.clone());
            assert!(
                parse(&bad_cfg).is_err(),
                "expected reject for merge_train_hooks={bad_hooks}"
            );
        }
    }

    #[test]
    fn linear_mirror_is_opt_in_and_validates_required_state_mappings() {
        let base_bytes = serde_json::to_vec(&document()).unwrap_or_else(|_| unreachable!());
        let base_report = validate_config_bundle(&base_bytes, None, None, true)
            .unwrap_or_else(|error| unreachable!("{error}"));
        assert!(!base_report.linear_mirror);

        // Disabled mirror passes without secret_file or states.
        let mut disabled = document();
        set(&mut disabled, "/linear_mirror", json!({ "enabled": false }));
        let disabled_cfg = parse(&disabled).unwrap_or_else(|error| unreachable!("{error}"));
        assert!(disabled_cfg.active_linear_mirror().is_none());

        // Enabled mirror with all required mappings succeeds and sets check-config report flag.
        let mut enabled = document();
        set(
            &mut enabled,
            "/linear_mirror",
            json!({
                "enabled": true,
                "secret_file": "/run/secrets/linear-api-key",
                "in_progress_state": "In Progress",
                "in_review_state": "In Review",
                "todo_state": "Todo",
                "team_keys": ["ENG"]
            }),
        );
        let enabled_bytes = serde_json::to_vec(&enabled).unwrap_or_else(|_| unreachable!());
        let enabled_report = validate_config_bundle(&enabled_bytes, None, None, true)
            .unwrap_or_else(|error| unreachable!("{error}"));
        assert!(enabled_report.linear_mirror);

        // Missing state mapping or relative secret path fails closed.
        for bad in [
            json!({
                "enabled": true,
                "secret_file": "/run/secrets/linear-api-key",
                "in_progress_state": "In Progress",
                "todo_state": "Todo"
            }),
            json!({
                "enabled": true,
                "secret_file": "relative/key",
                "in_progress_state": "In Progress",
                "in_review_state": "In Review",
                "todo_state": "Todo"
            }),
        ] {
            let mut bad_cfg = document();
            set(&mut bad_cfg, "/linear_mirror", bad.clone());
            assert!(
                parse(&bad_cfg).is_err(),
                "expected reject for linear_mirror={bad}"
            );
        }
    }
}
