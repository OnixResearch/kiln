use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use bounded_exec::ExecutionLimits;
use kiln_core::domain::Outcome;
use kiln_core::remote::{RemoteAction, RemoteCapability, RemoteProfile};
use kiln_core::types::{
    AttemptId, ContentId, CoreResult, Diagnostic, EffectId, ExternalRef, PipelineRevisionId,
    ProviderProfileId,
};
use serde::{Deserialize, Serialize};

pub const SLURM_PROVIDER_NAMESPACE: &str = "slurm";
pub const SLURM_JOB_NATIVE_KIND: &str = "job";
pub const SLURM_ACTION_NATIVE_KIND: &str = "action-blake3";
pub const SLURM_PROTOCOL_VERSION: &str = "slurm-cli-v1";
pub const SLURM_PROFILE_SCHEMA: &str = "kiln.slurm-remote.profile.v1";
pub const SLURM_CORRELATION_DOMAIN: &str = "kiln.slurm.correlation.v1";

pub const DEFAULT_MAX_ACTION_BYTES: usize = 65_536;
pub const DEFAULT_MAX_ARGV_ITEMS: usize = 64;
pub const DEFAULT_MAX_ARG_BYTES: usize = 4_096;
pub const DEFAULT_MAX_PATH_BYTES: usize = 4_096;
pub const DEFAULT_MAX_STDOUT_BYTES: usize = 65_536;
pub const DEFAULT_MAX_STDERR_BYTES: usize = 65_536;
pub const DEFAULT_MAX_LOG_BYTES: usize = 1_048_576;
pub const DEFAULT_COMMAND_TIMEOUT_MS: u64 = 15_000;
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 25;
pub const DEFAULT_TEARDOWN_TIMEOUT_MS: u64 = 1_000;
pub const DEFAULT_MAX_WAIT_POLLS: usize = 64;
pub const DEFAULT_MAX_IN_FLIGHT: usize = 16;
pub const DEFAULT_STDIN_MAX_BYTES: usize = 1;

pub const DEFAULT_MIN_CPUS: u32 = 1;
pub const DEFAULT_MAX_CPUS: u32 = 64;
pub const DEFAULT_MIN_MEMORY_MB: u64 = 128;
pub const DEFAULT_MAX_MEMORY_MB: u64 = 262_144;
pub const DEFAULT_MIN_TIME_LIMIT_MINUTES: u32 = 1;
pub const DEFAULT_MAX_TIME_LIMIT_MINUTES: u32 = 1_440;
pub const DEFAULT_MAX_GPUS: u32 = 8;
pub const DEFAULT_GRES_GPU_PREFIX: &str = "gpu";

pub const MAX_SLURM_JOB_ID_LEN: usize = 20;
pub const MAX_SLURM_CLUSTER_LEN: usize = 64;
pub const MAX_SLURM_IDENTIFIER_LEN: usize = 128;
pub const MAX_COLLECTION_ITEMS: usize = 256;
pub const JOB_NAME_HASH_PREFIX_LEN: usize = 16;
pub const REQUIRED_SINGLE_NODE_COUNT: u32 = 1;
pub const REQUIRED_SINGLE_TASK_COUNT: u32 = 1;

const SQUEUE_MIN_COLUMNS: usize = 2;
const SQUEUE_MAX_COLUMNS: usize = 5;
const SINFO_FORMAT: &str = "%P|%a|%F|%C|%l|%G";
const HOURS_PER_DAY: u32 = 24;
const MINUTES_PER_HOUR: u32 = 60;
const MINUTES_PER_DAY: u32 = HOURS_PER_DAY * MINUTES_PER_HOUR;
const SECONDS_PER_MINUTE: u32 = 60;

const fn default_max_gpus() -> u32 {
    DEFAULT_MAX_GPUS
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SlurmRequestedFeature {
    BatchSubmit,
    JobPoll,
    JobWait,
    JobCancel,
    LogRead,
    InteractivePty,
    LiveAttach,
    GpuGres,
    JobArray,
    MultiNode,
    GuestNetworking,
}

impl SlurmRequestedFeature {
    #[must_use]
    pub const fn is_unsupported(self) -> bool {
        matches!(
            self,
            Self::InteractivePty
                | Self::LiveAttach
                | Self::JobArray
                | Self::MultiNode
                | Self::GuestNetworking
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmExecutablePaths {
    pub sbatch_path: PathBuf,
    pub squeue_path: PathBuf,
    pub scancel_path: PathBuf,
    #[serde(default)]
    pub sacct_path: Option<PathBuf>,
    #[serde(default)]
    pub sinfo: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SlurmPolicyBounds {
    pub min_cpus: u32,
    pub max_cpus: u32,
    pub min_memory_mb: u64,
    pub max_memory_mb: u64,
    pub min_time_limit_minutes: u32,
    pub max_time_limit_minutes: u32,
    #[serde(default = "default_max_gpus")]
    pub max_gpus: u32,
    pub max_argv_items: usize,
    pub max_arg_bytes: usize,
    pub max_action_bytes: usize,
    pub max_stdout_bytes: usize,
    pub max_stderr_bytes: usize,
    pub max_log_bytes: usize,
    pub max_in_flight: usize,
    pub max_wait_polls: usize,
    pub command_timeout_ms: u64,
    pub poll_interval_ms: u64,
    pub teardown_timeout_ms: u64,
    pub stdin_max_bytes: usize,
}

impl Default for SlurmPolicyBounds {
    fn default() -> Self {
        Self {
            min_cpus: DEFAULT_MIN_CPUS,
            max_cpus: DEFAULT_MAX_CPUS,
            min_memory_mb: DEFAULT_MIN_MEMORY_MB,
            max_memory_mb: DEFAULT_MAX_MEMORY_MB,
            min_time_limit_minutes: DEFAULT_MIN_TIME_LIMIT_MINUTES,
            max_time_limit_minutes: DEFAULT_MAX_TIME_LIMIT_MINUTES,
            max_gpus: DEFAULT_MAX_GPUS,
            max_argv_items: DEFAULT_MAX_ARGV_ITEMS,
            max_arg_bytes: DEFAULT_MAX_ARG_BYTES,
            max_action_bytes: DEFAULT_MAX_ACTION_BYTES,
            max_stdout_bytes: DEFAULT_MAX_STDOUT_BYTES,
            max_stderr_bytes: DEFAULT_MAX_STDERR_BYTES,
            max_log_bytes: DEFAULT_MAX_LOG_BYTES,
            max_in_flight: DEFAULT_MAX_IN_FLIGHT,
            max_wait_polls: DEFAULT_MAX_WAIT_POLLS,
            command_timeout_ms: DEFAULT_COMMAND_TIMEOUT_MS,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            teardown_timeout_ms: DEFAULT_TEARDOWN_TIMEOUT_MS,
            stdin_max_bytes: DEFAULT_STDIN_MAX_BYTES,
        }
    }
}

impl SlurmPolicyBounds {
    #[must_use]
    pub const fn execution_limits(&self) -> ExecutionLimits {
        ExecutionLimits {
            timeout_ms: self.command_timeout_ms,
            stdin_max_bytes: self.stdin_max_bytes,
            stdout_max_bytes: self.max_stdout_bytes,
            stderr_max_bytes: self.max_stderr_bytes,
            poll_interval_ms: self.poll_interval_ms,
            teardown_timeout_ms: self.teardown_timeout_ms,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmProfile {
    pub schema: String,
    pub enabled: bool,
    pub provider: ProviderProfileId,
    pub cluster_name: Option<String>,
    #[serde(default)]
    pub gres_gpu_prefix: Option<String>,
    pub executables: SlurmExecutablePaths,
    pub allowed_partitions: BTreeSet<String>,
    pub allowed_accounts: BTreeSet<String>,
    pub allowed_working_dir_prefixes: Vec<PathBuf>,
    pub log_root: Option<PathBuf>,
    pub capabilities: BTreeSet<RemoteCapability>,
    pub bounds: SlurmPolicyBounds,
}

impl SlurmProfile {
    /// Disabled-by-default profile template requiring explicit operator opt-in.
    pub fn disabled_default() -> CoreResult<Self> {
        Ok(Self {
            schema: SLURM_PROFILE_SCHEMA.to_string(),
            enabled: false,
            provider: ProviderProfileId::new("slurm-remote-v1")?,
            cluster_name: None,
            gres_gpu_prefix: None,
            executables: SlurmExecutablePaths {
                sbatch_path: PathBuf::from("/usr/bin/sbatch"),
                squeue_path: PathBuf::from("/usr/bin/squeue"),
                scancel_path: PathBuf::from("/usr/bin/scancel"),
                sacct_path: None,
                sinfo: None,
            },
            allowed_partitions: BTreeSet::new(),
            allowed_accounts: BTreeSet::new(),
            allowed_working_dir_prefixes: Vec::new(),
            log_root: None,
            capabilities: BTreeSet::from([
                RemoteCapability::CasUpload,
                RemoteCapability::Execute,
                RemoteCapability::Poll,
                RemoteCapability::Wait,
                RemoteCapability::Cancel,
                RemoteCapability::LogStream,
            ]),
            bounds: SlurmPolicyBounds::default(),
        })
    }

    pub fn to_remote_profile(&self) -> CoreResult<RemoteProfile> {
        let digest = ExternalRef::new("kiln", "digest", "blake3")?;
        Ok(RemoteProfile {
            protocol_version: ExternalRef::new(
                SLURM_PROVIDER_NAMESPACE,
                "version",
                SLURM_PROTOCOL_VERSION,
            )?,
            provider: self.provider.clone(),
            digest_functions: BTreeSet::from([digest]),
            capabilities: self.capabilities.clone(),
            max_action_bytes: self.bounds.max_action_bytes,
            max_log_bytes: self.bounds.max_log_bytes,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmResources {
    pub partition: String,
    pub account: String,
    pub cpus_per_task: u32,
    pub memory_mb: u64,
    pub time_limit_minutes: u32,
    pub nodes: u32,
    pub ntasks: u32,
    #[serde(default)]
    pub gpus: u32,
    pub gres: Option<String>,
    pub array_spec: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmSubmissionSpec {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub working_dir: PathBuf,
    pub resources: SlurmResources,
    pub requested_features: BTreeSet<SlurmRequestedFeature>,
    pub interactive_pty: bool,
    pub live_attach: bool,
    pub guest_networking: bool,
    pub stdout_path: Option<PathBuf>,
    pub stderr_path: Option<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmCorrelation {
    pub correlation_id: ContentId,
    pub action_ref: ExternalRef,
    pub job_name: String,
    pub effect_id: EffectId,
    pub attempt_id: AttemptId,
    pub pipeline_revision: PipelineRevisionId,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ParsedSbatchOutput {
    pub job_id: String,
    pub cluster: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum SlurmJobPhase {
    Pending,
    Running,
    Succeeded,
    Failed {
        exit_code: Option<i32>,
        signal: Option<i32>,
    },
    OutOfMemory,
    TimedOut,
    NodeFail,
    Cancelled,
    Unknown {
        raw_state: Option<String>,
    },
}

impl SlurmJobPhase {
    #[must_use]
    pub const fn to_kiln_outcome(&self) -> Outcome {
        match self {
            Self::Pending | Self::Running => Outcome::Pending,
            Self::Succeeded => Outcome::Success,
            Self::Failed { .. } | Self::OutOfMemory => Outcome::DomainFailure,
            Self::TimedOut => Outcome::TimedOut,
            Self::NodeFail => Outcome::ProviderError,
            Self::Cancelled => Outcome::Cancelled,
            Self::Unknown { .. } => Outcome::Unknown,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmJobRecord {
    pub job_id: String,
    pub phase: SlurmJobPhase,
    pub raw_state: Option<String>,
    pub exit_code: Option<String>,
    pub node_list: Option<String>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SlurmPartitionInfo {
    pub name: String,
    pub state: String,
    pub nodes_idle: u32,
    pub nodes_allocated: u32,
    pub nodes_total: u32,
    pub cpus_idle: u32,
    pub cpus_total: u32,
    pub gpus_idle: u32,
    pub gpus_total: u32,
    pub max_time_minutes: Option<u32>,
}

/// Validates structural profile configuration without requiring `enabled == true`.
pub fn validate_profile_structure(profile: &SlurmProfile) -> CoreResult<()> {
    if profile.schema != SLURM_PROFILE_SCHEMA {
        return Err(Diagnostic::new(
            "slurm_profile_schema",
            "slurm.schema",
            "Slurm profile schema must match kiln.slurm-remote.profile.v1",
        ));
    }
    if let Some(cluster) = &profile.cluster_name {
        validate_slurm_identifier(cluster, MAX_SLURM_CLUSTER_LEN, "slurm.cluster_name")?;
    }
    if let Some(prefix) = &profile.gres_gpu_prefix {
        validate_gres_gpu_prefix(prefix, "slurm.gres_gpu_prefix")?;
    }
    validate_clean_absolute_path(
        &profile.executables.sbatch_path,
        "slurm.executables.sbatch_path",
    )?;
    validate_clean_absolute_path(
        &profile.executables.squeue_path,
        "slurm.executables.squeue_path",
    )?;
    validate_clean_absolute_path(
        &profile.executables.scancel_path,
        "slurm.executables.scancel_path",
    )?;
    if let Some(sacct_path) = &profile.executables.sacct_path {
        validate_clean_absolute_path(sacct_path, "slurm.executables.sacct_path")?;
    }
    if let Some(sinfo) = &profile.executables.sinfo {
        validate_clean_absolute_path(Path::new(sinfo), "slurm.executables.sinfo")?;
    }
    if profile.allowed_partitions.len() > MAX_COLLECTION_ITEMS {
        return Err(Diagnostic::new(
            "slurm_partition_limit",
            "slurm.allowed_partitions",
            "Slurm allowlisted partition set exceeds its named collection bound",
        ));
    }
    for partition in &profile.allowed_partitions {
        validate_slurm_identifier(
            partition,
            MAX_SLURM_IDENTIFIER_LEN,
            "slurm.allowed_partitions",
        )?;
    }
    if profile.allowed_accounts.len() > MAX_COLLECTION_ITEMS {
        return Err(Diagnostic::new(
            "slurm_account_limit",
            "slurm.allowed_accounts",
            "Slurm allowlisted account set exceeds its named collection bound",
        ));
    }
    for account in &profile.allowed_accounts {
        validate_slurm_identifier(account, MAX_SLURM_IDENTIFIER_LEN, "slurm.allowed_accounts")?;
    }
    if profile.allowed_working_dir_prefixes.len() > MAX_COLLECTION_ITEMS {
        return Err(Diagnostic::new(
            "slurm_working_dir_limit",
            "slurm.allowed_working_dir_prefixes",
            "Slurm working directory prefix list exceeds its named bound",
        ));
    }
    for prefix in &profile.allowed_working_dir_prefixes {
        validate_clean_absolute_path(prefix, "slurm.allowed_working_dir_prefixes")?;
    }
    if let Some(log_root) = &profile.log_root {
        validate_clean_absolute_path(log_root, "slurm.log_root")?;
    }
    validate_bounds(&profile.bounds)?;
    Ok(())
}

/// Admits an enabled Slurm profile for runtime execution.
pub fn admit_profile(profile: &SlurmProfile) -> CoreResult<()> {
    if !profile.enabled {
        return Err(Diagnostic::new(
            "slurm_adapter_disabled",
            "slurm.enabled",
            "Slurm remote adapter is off by default and must be explicitly enabled",
        ));
    }
    validate_profile_structure(profile)?;
    if profile.allowed_partitions.is_empty() {
        return Err(Diagnostic::new(
            "slurm_partitions_empty",
            "slurm.allowed_partitions",
            "enabled Slurm profile must declare at least one allowlisted partition",
        ));
    }
    if profile.allowed_accounts.is_empty() {
        return Err(Diagnostic::new(
            "slurm_accounts_empty",
            "slurm.allowed_accounts",
            "enabled Slurm profile must declare at least one allowlisted account",
        ));
    }
    Ok(())
}

/// Pure admission of a Slurm submission request and deterministic BLAKE3 correlation.
pub fn admit_submission(
    profile: &SlurmProfile,
    action: &RemoteAction,
    spec: &SlurmSubmissionSpec,
) -> CoreResult<SlurmCorrelation> {
    admit_profile(profile)?;
    validate_remote_action(profile, action)?;
    if !profile.capabilities.contains(&RemoteCapability::Execute) {
        return Err(Diagnostic::new(
            "remote_capability_unsupported",
            "slurm.capabilities",
            "Slurm profile does not declare Execute capability",
        ));
    }
    admit_requested_capabilities(profile, spec)?;
    admit_resources(profile, &spec.resources)?;
    validate_clean_absolute_path(&spec.program, "slurm.submission.program")?;
    let working_dir =
        validate_clean_absolute_path(&spec.working_dir, "slurm.submission.working_dir")?;
    if !profile.allowed_working_dir_prefixes.is_empty()
        && !profile
            .allowed_working_dir_prefixes
            .iter()
            .any(|prefix| spec.working_dir.starts_with(prefix))
    {
        return Err(Diagnostic::new(
            "slurm_working_dir_denied",
            "slurm.submission.working_dir",
            "submission working directory is outside the allowlisted prefixes",
        ));
    }
    let _ = working_dir;
    if spec.args.len() > profile.bounds.max_argv_items {
        return Err(Diagnostic::new(
            "slurm_argv_bound",
            "slurm.submission.args",
            "submission argument vector exceeds its named item bound",
        ));
    }
    for arg in &spec.args {
        if arg.len() > profile.bounds.max_arg_bytes {
            return Err(Diagnostic::new(
                "slurm_arg_bound",
                "slurm.submission.args",
                "submission argument exceeds its named byte bound",
            ));
        }
        if contains_control_or_nul(arg) {
            return Err(Diagnostic::new(
                "slurm_arg_control_char",
                "slurm.submission.args",
                "submission argument contains control characters or NUL bytes",
            ));
        }
    }
    if let Some(stdout_path) = &spec.stdout_path {
        validate_log_destination(profile, stdout_path, "slurm.submission.stdout_path")?;
    }
    if let Some(stderr_path) = &spec.stderr_path {
        validate_log_destination(profile, stderr_path, "slurm.submission.stderr_path")?;
    }
    let encoded_bytes = serde_json::to_vec(&(action, spec))
        .map_err(|_| {
            Diagnostic::new(
                "slurm_request_encoding",
                "slurm.submission",
                "submission encoding failed",
            )
        })?
        .len();
    if encoded_bytes > profile.bounds.max_action_bytes {
        return Err(Diagnostic::new(
            "slurm_action_bound",
            "slurm.submission",
            "encoded Slurm submission exceeds the named action byte bound",
        ));
    }
    derive_correlation(action, spec)
}

/// Builds the exact discrete `sbatch` argument vector with zero shell interpolation.
pub fn build_sbatch_args(
    spec: &SlurmSubmissionSpec,
    correlation: &SlurmCorrelation,
    gres_gpu_prefix: Option<&str>,
) -> CoreResult<Vec<String>> {
    let program = validate_clean_absolute_path(&spec.program, "slurm.submission.program")?;
    let working_dir =
        validate_clean_absolute_path(&spec.working_dir, "slurm.submission.working_dir")?;
    let mut argv = vec![
        "--parsable".to_string(),
        format!("--nodes={}", spec.resources.nodes),
        format!("--ntasks={}", spec.resources.ntasks),
        "--export=NONE".to_string(),
        format!("--partition={}", spec.resources.partition),
        format!("--account={}", spec.resources.account),
        format!("--cpus-per-task={}", spec.resources.cpus_per_task),
        format!("--mem={}M", spec.resources.memory_mb),
        format!("--time={}", spec.resources.time_limit_minutes),
        format!("--chdir={working_dir}"),
        format!("--job-name={}", correlation.job_name),
        format!("--comment={}", correlation.correlation_id.as_str()),
    ];
    if spec.resources.gpus > 0 {
        let prefix = gres_gpu_prefix.unwrap_or(DEFAULT_GRES_GPU_PREFIX);
        validate_gres_gpu_prefix(prefix, "slurm.gres_gpu_prefix")?;
        argv.push(format!("--gres={prefix}:{}", spec.resources.gpus));
    }
    if let Some(stdout_path) = &spec.stdout_path {
        let path_str = validate_clean_absolute_path(stdout_path, "slurm.submission.stdout_path")?;
        argv.push(format!("--output={path_str}"));
    }
    if let Some(stderr_path) = &spec.stderr_path {
        let path_str = validate_clean_absolute_path(stderr_path, "slurm.submission.stderr_path")?;
        argv.push(format!("--error={path_str}"));
    }
    argv.push(program.to_string());
    argv.extend(spec.args.iter().cloned());
    Ok(argv)
}

/// Builds exact discrete `squeue` arguments for single-job status observation.
#[must_use]
pub fn build_squeue_args(job_id: &str) -> Vec<String> {
    vec![
        "--noheader".to_string(),
        format!("--jobs={job_id}"),
        "--Format=JobID:|,State:|,ExitCode:|,NodeList:|,Reason".to_string(),
    ]
}

/// Builds exact discrete `scancel` arguments for single-job cancellation.
#[must_use]
pub fn build_scancel_args(job_id: &str) -> Vec<String> {
    vec![job_id.to_string()]
}

/// Builds deterministic, machine-parseable `sinfo` arguments for partition and GPU capacity observation.
#[must_use]
pub fn build_sinfo_args(partitions: &[String]) -> Vec<String> {
    let mut argv = vec![
        "--noheader".to_string(),
        "-o".to_string(),
        SINFO_FORMAT.to_string(),
    ];
    let sorted: BTreeSet<&str> = partitions
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    if !sorted.is_empty() {
        let joined: Vec<&str> = sorted.into_iter().collect();
        argv.push(format!("--partition={}", joined.join(",")));
    }
    argv
}

/// Validates a Slurm operation `ExternalRef` and returns the native numeric job ID.
pub fn validate_slurm_operation_ref(operation: &ExternalRef) -> CoreResult<&str> {
    operation.validate()?;
    if operation.provider_namespace.as_str() != SLURM_PROVIDER_NAMESPACE {
        return Err(Diagnostic::new(
            "slurm_operation_namespace",
            "operation.provider_namespace",
            "operation reference must belong to the slurm namespace",
        ));
    }
    if operation.native_kind.as_str() != SLURM_JOB_NATIVE_KIND {
        return Err(Diagnostic::new(
            "slurm_operation_kind",
            "operation.native_kind",
            "operation reference must have native kind job",
        ));
    }
    let job_id = operation.native_id.as_str();
    validate_slurm_job_id(job_id, "operation.native_id")?;
    Ok(job_id)
}

/// Parses strict `sbatch --parsable` output (`<job_id>[;<cluster>]`).
pub fn parse_sbatch_output(
    stdout: &str,
    expected_cluster: Option<&str>,
) -> CoreResult<ParsedSbatchOutput> {
    let trimmed = stdout.trim_end_matches(['\r', '\n']);
    if trimmed.is_empty() {
        return Err(Diagnostic::new(
            "slurm_malformed_sbatch_output",
            "sbatch.stdout",
            "sbatch --parsable produced empty output",
        ));
    }
    if trimmed.contains(['\n', '\r']) || contains_control_or_nul(trimmed) {
        return Err(Diagnostic::new(
            "slurm_malformed_sbatch_output",
            "sbatch.stdout",
            "sbatch --parsable produced multi-line or control-character output",
        ));
    }
    let (job_id, cluster) = match trimmed.split_once(';') {
        Some((job_id, rest)) => {
            if rest.contains(';') {
                return Err(Diagnostic::new(
                    "slurm_malformed_sbatch_output",
                    "sbatch.stdout",
                    "sbatch --parsable contained unexpected delimiter segments",
                ));
            }
            validate_slurm_identifier(rest, MAX_SLURM_CLUSTER_LEN, "sbatch.stdout.cluster")
                .map_err(|_| {
                    Diagnostic::new(
                        "slurm_malformed_sbatch_output",
                        "sbatch.stdout",
                        "sbatch --parsable cluster field is invalid",
                    )
                })?;
            (job_id, Some(rest.to_string()))
        }
        None => (trimmed, None),
    };
    validate_slurm_job_id(job_id, "sbatch.stdout").map_err(|_| {
        Diagnostic::new(
            "slurm_malformed_sbatch_output",
            "sbatch.stdout",
            "sbatch --parsable job identifier must be a positive integer",
        )
    })?;
    if let (Some(expected), Some(observed)) = (expected_cluster, cluster.as_deref())
        && expected != observed
    {
        return Err(Diagnostic::new(
            "slurm_cluster_mismatch",
            "sbatch.stdout.cluster",
            "sbatch reported a different cluster than configured",
        ));
    }
    Ok(ParsedSbatchOutput {
        job_id: job_id.to_string(),
        cluster,
    })
}

/// Parses pipe-delimited `squeue` output (`JobID|State|ExitCode|NodeList|Reason`)
/// for a single expected Slurm job ID.
pub fn parse_squeue_output(expected_job_id: &str, stdout: &str) -> CoreResult<SlurmJobRecord> {
    validate_slurm_job_id(expected_job_id, "squeue.expected_job_id")?;
    if stdout.trim().is_empty() {
        return Ok(SlurmJobRecord {
            job_id: expected_job_id.to_string(),
            phase: SlurmJobPhase::Unknown { raw_state: None },
            raw_state: None,
            exit_code: None,
            node_list: None,
            reason: None,
        });
    }
    if contains_control_chars_except_newlines(stdout) {
        return Err(Diagnostic::new(
            "slurm_malformed_squeue_output",
            "squeue.stdout",
            "squeue output contains forbidden control characters",
        ));
    }
    let lines: Vec<&str> = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() != 1 {
        return Err(Diagnostic::new(
            "slurm_malformed_squeue_output",
            "squeue.stdout",
            "single-job squeue query returned unexpected multiple lines",
        ));
    }
    let line = lines.first().copied().ok_or_else(|| {
        Diagnostic::new(
            "slurm_malformed_squeue_output",
            "squeue.stdout",
            "squeue line was unexpectedly absent",
        )
    })?;
    parse_delimited_job_line(expected_job_id, line, "squeue.stdout")
}

/// Parses `sacct --parsable2 --noheader` output (`JobIDRaw|State|ExitCode|NodeList|Reason`),
/// selecting the primary job row and ignoring `.batch`/`.extern` sub-steps for the same job ID.
pub fn parse_sacct_output(expected_job_id: &str, stdout: &str) -> CoreResult<SlurmJobRecord> {
    validate_slurm_job_id(expected_job_id, "sacct.expected_job_id")?;
    if stdout.trim().is_empty() {
        return Ok(SlurmJobRecord {
            job_id: expected_job_id.to_string(),
            phase: SlurmJobPhase::Unknown { raw_state: None },
            raw_state: None,
            exit_code: None,
            node_list: None,
            reason: None,
        });
    }
    if contains_control_chars_except_newlines(stdout) {
        return Err(Diagnostic::new(
            "slurm_malformed_sacct_output",
            "sacct.stdout",
            "sacct output contains forbidden control characters",
        ));
    }
    let mut primary_row: Option<SlurmJobRecord> = None;
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let fields: Vec<&str> = line.split('|').collect();
        if fields.len() < SQUEUE_MIN_COLUMNS || fields.len() > SQUEUE_MAX_COLUMNS {
            return Err(Diagnostic::new(
                "slurm_malformed_sacct_output",
                "sacct.stdout",
                "sacct row has invalid column count",
            ));
        }
        let raw_id = fields.first().copied().unwrap_or_default().trim();
        let root_id = raw_id.split('.').next().unwrap_or(raw_id);
        if root_id != expected_job_id {
            return Err(Diagnostic::new(
                "slurm_job_identity_mismatch",
                "sacct.stdout",
                "sacct returned a different job identity than requested",
            ));
        }
        if raw_id == expected_job_id {
            if primary_row.is_some() {
                return Err(Diagnostic::new(
                    "slurm_malformed_sacct_output",
                    "sacct.stdout",
                    "sacct returned duplicate primary job rows",
                ));
            }
            primary_row = Some(parse_delimited_job_line(
                expected_job_id,
                line,
                "sacct.stdout",
            )?);
        }
    }
    Ok(primary_row.unwrap_or(SlurmJobRecord {
        job_id: expected_job_id.to_string(),
        phase: SlurmJobPhase::Unknown { raw_state: None },
        raw_state: None,
        exit_code: None,
        node_list: None,
        reason: None,
    }))
}

/// Parses pipe-delimited `sinfo --noheader -o "%P|%a|%F|%C|%l|%G"` output into
/// deterministic per-partition capacity records.
///
/// Multiple rows for the same partition (e.g. heterogeneous GPU node groups) are
/// aggregated while preserving first-seen partition ordering.
pub fn parse_sinfo_output(stdout: &str) -> CoreResult<Vec<SlurmPartitionInfo>> {
    if contains_control_chars_except_newlines(stdout) {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout",
            "sinfo output contains forbidden control characters",
        ));
    }
    if stdout.trim().is_empty() {
        return Ok(Vec::new());
    }
    let mut partitions: Vec<SlurmPartitionInfo> = Vec::new();
    for line in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let parsed = parse_sinfo_line(line)?;
        if let Some(existing) = partitions.iter_mut().find(|p| p.name == parsed.name) {
            existing.nodes_idle = existing
                .nodes_idle
                .checked_add(parsed.nodes_idle)
                .ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.nodes",
                        "aggregated sinfo idle node count overflowed u32",
                    )
                })?;
            existing.nodes_allocated = existing
                .nodes_allocated
                .checked_add(parsed.nodes_allocated)
                .ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.nodes",
                        "aggregated sinfo allocated node count overflowed u32",
                    )
                })?;
            existing.nodes_total = existing
                .nodes_total
                .checked_add(parsed.nodes_total)
                .ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.nodes",
                        "aggregated sinfo total node count overflowed u32",
                    )
                })?;
            existing.cpus_idle = existing
                .cpus_idle
                .checked_add(parsed.cpus_idle)
                .ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.cpus",
                        "aggregated sinfo idle CPU count overflowed u32",
                    )
                })?;
            existing.cpus_total = existing
                .cpus_total
                .checked_add(parsed.cpus_total)
                .ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.cpus",
                        "aggregated sinfo total CPU count overflowed u32",
                    )
                })?;
            existing.gpus_idle = existing
                .gpus_idle
                .checked_add(parsed.gpus_idle)
                .ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.gres",
                        "aggregated sinfo idle GPU count overflowed u32",
                    )
                })?;
            existing.gpus_total = existing
                .gpus_total
                .checked_add(parsed.gpus_total)
                .ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.gres",
                        "aggregated sinfo total GPU count overflowed u32",
                    )
                })?;
        } else {
            if partitions.len() >= MAX_COLLECTION_ITEMS {
                return Err(Diagnostic::new(
                    "slurm_sinfo_partition_limit",
                    "sinfo.stdout",
                    "sinfo output exceeded the named partition collection bound",
                ));
            }
            partitions.push(parsed);
        }
    }
    Ok(partitions)
}

fn parse_sinfo_line(line: &str) -> CoreResult<SlurmPartitionInfo> {
    let mut parts = line.split('|');
    let (
        Some(raw_partition),
        Some(raw_state),
        Some(raw_nodes),
        Some(raw_cpus),
        Some(raw_time),
        Some(raw_gres),
        None,
    ) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    )
    else {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout",
            "sinfo row must contain exactly 6 pipe-delimited columns",
        ));
    };

    let partition_trimmed = raw_partition.trim();
    let name = partition_trimmed
        .strip_suffix('*')
        .unwrap_or(partition_trimmed);
    validate_slurm_identifier(name, MAX_SLURM_IDENTIFIER_LEN, "sinfo.stdout.partition").map_err(
        |_| {
            Diagnostic::new(
                "slurm_malformed_sinfo_output",
                "sinfo.stdout.partition",
                "sinfo partition name is invalid",
            )
        },
    )?;

    let state = raw_state.trim();
    validate_slurm_identifier(state, MAX_SLURM_IDENTIFIER_LEN, "sinfo.stdout.state").map_err(
        |_| {
            Diagnostic::new(
                "slurm_malformed_sinfo_output",
                "sinfo.stdout.state",
                "sinfo partition state is invalid",
            )
        },
    )?;

    let (nodes_allocated, nodes_idle, _nodes_other, nodes_total) =
        parse_aiot_quad(raw_nodes, "sinfo.stdout.nodes")?;
    let (_cpus_allocated, cpus_idle, _cpus_other, cpus_total) =
        parse_aiot_quad(raw_cpus, "sinfo.stdout.cpus")?;
    let max_time_minutes = parse_sinfo_time_limit(raw_time)?;
    let gpus_per_node = parse_sinfo_gres_gpus(raw_gres)?;

    let gpus_idle = nodes_idle.checked_mul(gpus_per_node).ok_or_else(|| {
        Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.gres",
            "sinfo idle GPU capacity overflowed u32",
        )
    })?;
    let gpus_total = nodes_total.checked_mul(gpus_per_node).ok_or_else(|| {
        Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.gres",
            "sinfo total GPU capacity overflowed u32",
        )
    })?;

    Ok(SlurmPartitionInfo {
        name: name.to_string(),
        state: state.to_string(),
        nodes_idle,
        nodes_allocated,
        nodes_total,
        cpus_idle,
        cpus_total,
        gpus_idle,
        gpus_total,
        max_time_minutes,
    })
}

fn parse_aiot_quad(raw: &str, field: &'static str) -> CoreResult<(u32, u32, u32, u32)> {
    let mut parts = raw.trim().split('/');
    let (Some(a), Some(i), Some(o), Some(t), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            field,
            "sinfo A/I/O/T counter must contain exactly 4 slash-separated integers",
        ));
    };
    let alloc = parse_ascii_u32(a, field)?;
    let idle = parse_ascii_u32(i, field)?;
    let other = parse_ascii_u32(o, field)?;
    let total = parse_ascii_u32(t, field)?;
    let sum = alloc.checked_add(idle).and_then(|v| v.checked_add(other));
    if sum != Some(total) {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            field,
            "sinfo A/I/O/T counters do not sum to total",
        ));
    }
    Ok((alloc, idle, other, total))
}

fn parse_sinfo_time_limit(raw: &str) -> CoreResult<Option<u32>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.max_time",
            "sinfo time limit field must not be empty",
        ));
    }
    if trimmed.eq_ignore_ascii_case("infinite") || trimmed.eq_ignore_ascii_case("unlimited") {
        return Ok(None);
    }
    let (days, rest) = match trimmed.split_once('-') {
        Some((day_str, rest)) => {
            if rest.contains('-') {
                return Err(Diagnostic::new(
                    "slurm_malformed_sinfo_output",
                    "sinfo.stdout.max_time",
                    "sinfo time limit contained multiple day separators",
                ));
            }
            let days = parse_ascii_u32(day_str, "sinfo.stdout.max_time")?;
            (Some(days), rest)
        }
        None => (None, trimmed),
    };
    let mut parts = rest.split(':');
    let first = parts.next();
    let second = parts.next();
    let third = parts.next();
    let fourth = parts.next();
    if fourth.is_some() {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.max_time",
            "sinfo time limit contained too many colon segments",
        ));
    }
    let (hours, minutes, seconds) = match (days, first, second, third) {
        (Some(_), Some(h), Some(m), Some(s)) => (
            parse_ascii_u32(h, "sinfo.stdout.max_time")?,
            parse_ascii_u32(m, "sinfo.stdout.max_time")?,
            parse_ascii_u32(s, "sinfo.stdout.max_time")?,
        ),
        (Some(_), Some(h), Some(m), None) => (
            parse_ascii_u32(h, "sinfo.stdout.max_time")?,
            parse_ascii_u32(m, "sinfo.stdout.max_time")?,
            0,
        ),
        (Some(_), Some(h), None, None) => (parse_ascii_u32(h, "sinfo.stdout.max_time")?, 0, 0),
        (None, Some(h), Some(m), Some(s)) => (
            parse_ascii_u32(h, "sinfo.stdout.max_time")?,
            parse_ascii_u32(m, "sinfo.stdout.max_time")?,
            parse_ascii_u32(s, "sinfo.stdout.max_time")?,
        ),
        (None, Some(m), Some(s), None) => (
            0,
            parse_ascii_u32(m, "sinfo.stdout.max_time")?,
            parse_ascii_u32(s, "sinfo.stdout.max_time")?,
        ),
        _ => {
            return Err(Diagnostic::new(
                "slurm_malformed_sinfo_output",
                "sinfo.stdout.max_time",
                "sinfo time limit did not match D-HH:MM:SS, HH:MM:SS, MM:SS, or infinite",
            ));
        }
    };
    if (days.is_some() && hours >= HOURS_PER_DAY)
        || minutes >= MINUTES_PER_HOUR
        || seconds >= SECONDS_PER_MINUTE
    {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.max_time",
            "sinfo time limit component fell outside valid clock range",
        ));
    }
    let day_minutes = days
        .unwrap_or(0)
        .checked_mul(MINUTES_PER_DAY)
        .ok_or_else(|| {
            Diagnostic::new(
                "slurm_malformed_sinfo_output",
                "sinfo.stdout.max_time",
                "sinfo time limit overflowed u32 minutes",
            )
        })?;
    let hour_minutes = hours.checked_mul(MINUTES_PER_HOUR).ok_or_else(|| {
        Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.max_time",
            "sinfo time limit overflowed u32 minutes",
        )
    })?;
    let total_minutes = day_minutes
        .checked_add(hour_minutes)
        .and_then(|v| v.checked_add(minutes))
        .ok_or_else(|| {
            Diagnostic::new(
                "slurm_malformed_sinfo_output",
                "sinfo.stdout.max_time",
                "sinfo time limit overflowed u32 minutes",
            )
        })?;
    Ok(Some(total_minutes))
}

fn parse_sinfo_gres_gpus(raw: &str) -> CoreResult<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.gres",
            "sinfo GRES field must not be empty",
        ));
    }
    if trimmed == "(null)" || trimmed.eq_ignore_ascii_case("N/A") {
        return Ok(0);
    }
    let items = split_top_level_commas(trimmed)?;
    let mut total_gpus: u32 = 0;
    for item in items {
        let entry = item.trim();
        if entry.is_empty() {
            return Err(Diagnostic::new(
                "slurm_malformed_sinfo_output",
                "sinfo.stdout.gres",
                "sinfo GRES entry must not be empty",
            ));
        }
        let core = strip_optional_gres_topology_suffix(entry)?;
        let mut segments = core.split(':');
        let (Some(name), Some(second), third, None) = (
            segments.next(),
            segments.next(),
            segments.next(),
            segments.next(),
        ) else {
            return Err(Diagnostic::new(
                "slurm_malformed_sinfo_output",
                "sinfo.stdout.gres",
                "sinfo GRES entry must have format name:count or name:type:count",
            ));
        };
        validate_slurm_identifier(name, MAX_SLURM_IDENTIFIER_LEN, "sinfo.stdout.gres").map_err(
            |_| {
                Diagnostic::new(
                    "slurm_malformed_sinfo_output",
                    "sinfo.stdout.gres",
                    "sinfo GRES resource name is invalid",
                )
            },
        )?;
        let count_str = match third {
            Some(count) => {
                validate_slurm_identifier(second, MAX_SLURM_IDENTIFIER_LEN, "sinfo.stdout.gres")
                    .map_err(|_| {
                        Diagnostic::new(
                            "slurm_malformed_sinfo_output",
                            "sinfo.stdout.gres",
                            "sinfo GRES resource type is invalid",
                        )
                    })?;
                count
            }
            None => second,
        };
        if name.eq_ignore_ascii_case(DEFAULT_GRES_GPU_PREFIX) {
            let gpus = parse_ascii_u32(count_str, "sinfo.stdout.gres")?;
            total_gpus = total_gpus.checked_add(gpus).ok_or_else(|| {
                Diagnostic::new(
                    "slurm_malformed_sinfo_output",
                    "sinfo.stdout.gres",
                    "sinfo GPU count overflowed u32",
                )
            })?;
        } else {
            validate_slurm_identifier(count_str, MAX_SLURM_IDENTIFIER_LEN, "sinfo.stdout.gres")
                .map_err(|_| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.gres",
                        "sinfo GRES count token is invalid",
                    )
                })?;
        }
    }
    Ok(total_gpus)
}

fn split_top_level_commas(input: &str) -> CoreResult<Vec<&str>> {
    let mut items = Vec::new();
    let mut depth: u32 = 0;
    let mut start: usize = 0;
    for (idx, ch) in input.char_indices() {
        match ch {
            '(' => {
                depth = depth.checked_add(1).ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.gres",
                        "sinfo GRES parenthesis nesting overflowed",
                    )
                })?;
            }
            ')' => {
                if depth == 0 {
                    return Err(Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.gres",
                        "sinfo GRES contained an unmatched closing parenthesis",
                    ));
                }
                depth -= 1;
            }
            ',' if depth == 0 => {
                let slice = input.get(start..idx).ok_or_else(|| {
                    Diagnostic::new(
                        "slurm_malformed_sinfo_output",
                        "sinfo.stdout.gres",
                        "sinfo GRES slice boundary was invalid",
                    )
                })?;
                items.push(slice);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.gres",
            "sinfo GRES contained an unclosed parenthesis",
        ));
    }
    let tail = input.get(start..).ok_or_else(|| {
        Diagnostic::new(
            "slurm_malformed_sinfo_output",
            "sinfo.stdout.gres",
            "sinfo GRES tail slice boundary was invalid",
        )
    })?;
    items.push(tail);
    Ok(items)
}

fn strip_optional_gres_topology_suffix(entry: &str) -> CoreResult<&str> {
    match entry.split_once('(') {
        Some((head, rest)) => {
            let Some(inner) = rest.strip_suffix(')') else {
                return Err(Diagnostic::new(
                    "slurm_malformed_sinfo_output",
                    "sinfo.stdout.gres",
                    "sinfo GRES parenthesized suffix must terminate the entry",
                ));
            };
            if inner.is_empty() || inner.contains(['(', ')']) {
                return Err(Diagnostic::new(
                    "slurm_malformed_sinfo_output",
                    "sinfo.stdout.gres",
                    "sinfo GRES parenthesized suffix is empty or malformed",
                ));
            }
            Ok(head)
        }
        None => {
            if entry.contains(')') {
                return Err(Diagnostic::new(
                    "slurm_malformed_sinfo_output",
                    "sinfo.stdout.gres",
                    "sinfo GRES entry contained an unmatched closing parenthesis",
                ));
            }
            Ok(entry)
        }
    }
}

fn parse_ascii_u32(raw: &str, field: &'static str) -> CoreResult<u32> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Diagnostic::new(
            "slurm_malformed_sinfo_output",
            field,
            "sinfo numeric field must be an unsigned ASCII integer",
        ));
    }
    raw.parse::<u32>().map_err(|_| {
        Diagnostic::new(
            "slurm_malformed_sinfo_output",
            field,
            "sinfo numeric field overflowed u32",
        )
    })
}

/// Maps a Slurm state string and optional Slurm exit code (`"rc"` or `"rc:sig"`)
/// into a deterministic `SlurmJobPhase`.
#[must_use]
pub fn classify_slurm_state(raw_state: &str, raw_exit_code: Option<&str>) -> SlurmJobPhase {
    let normalized = raw_state.trim().trim_end_matches('+');
    let head = normalized.split_whitespace().next().unwrap_or_default();
    let upper = head.to_ascii_uppercase();
    let parsed_exit = raw_exit_code.and_then(parse_slurm_exit_code);
    match upper.as_str() {
        "PENDING" | "PD" | "CONFIGURING" | "CF" => SlurmJobPhase::Pending,
        "RUNNING" | "R" | "COMPLETING" | "CG" => SlurmJobPhase::Running,
        "COMPLETED" | "CD" => match parsed_exit {
            Some((0, 0)) => SlurmJobPhase::Succeeded,
            Some((code, sig)) => SlurmJobPhase::Failed {
                exit_code: Some(code),
                signal: (sig != 0).then_some(sig),
            },
            None => SlurmJobPhase::Unknown {
                raw_state: Some(raw_state.trim().to_string()),
            },
        },
        "FAILED" | "F" => match parsed_exit {
            Some((code, sig)) => SlurmJobPhase::Failed {
                exit_code: Some(code),
                signal: (sig != 0).then_some(sig),
            },
            None => SlurmJobPhase::Failed {
                exit_code: None,
                signal: None,
            },
        },
        "OUT_OF_MEMORY" | "OOM" => SlurmJobPhase::OutOfMemory,
        "TIMEOUT" | "TO" | "DEADLINE" | "DL" => SlurmJobPhase::TimedOut,
        "NODE_FAIL" | "NF" | "BOOT_FAIL" | "BF" => SlurmJobPhase::NodeFail,
        "CANCELLED" | "CA" => SlurmJobPhase::Cancelled,
        _ => SlurmJobPhase::Unknown {
            raw_state: (!raw_state.trim().is_empty()).then(|| raw_state.trim().to_string()),
        },
    }
}

fn parse_delimited_job_line(
    expected_job_id: &str,
    line: &str,
    field: &'static str,
) -> CoreResult<SlurmJobRecord> {
    let fields: Vec<&str> = line.split('|').collect();
    if fields.len() < SQUEUE_MIN_COLUMNS || fields.len() > SQUEUE_MAX_COLUMNS {
        return Err(Diagnostic::new(
            "slurm_malformed_status_output",
            field,
            "Slurm status row must contain 2 to 5 pipe-delimited columns",
        ));
    }
    let observed_job_id = fields.first().copied().unwrap_or_default().trim();
    validate_slurm_job_id(observed_job_id, field).map_err(|_| {
        Diagnostic::new(
            "slurm_malformed_status_output",
            field,
            "Slurm status row contained an invalid job identifier",
        )
    })?;
    if observed_job_id != expected_job_id {
        return Err(Diagnostic::new(
            "slurm_job_identity_mismatch",
            field,
            "Slurm status row job identifier does not match the requested operation",
        ));
    }
    let raw_state = fields.get(1).copied().unwrap_or_default().trim();
    if raw_state.is_empty() {
        return Err(Diagnostic::new(
            "slurm_malformed_status_output",
            field,
            "Slurm status row omitted the job state field",
        ));
    }
    let exit_code_raw = fields
        .get(2)
        .copied()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let node_list = fields
        .get(3)
        .copied()
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "(null)")
        .map(str::to_string);
    let reason = fields
        .get(4)
        .copied()
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "None")
        .map(str::to_string);
    let phase = classify_slurm_state(raw_state, exit_code_raw);
    Ok(SlurmJobRecord {
        job_id: observed_job_id.to_string(),
        phase,
        raw_state: Some(raw_state.to_string()),
        exit_code: exit_code_raw.map(str::to_string),
        node_list,
        reason,
    })
}

fn parse_slurm_exit_code(raw: &str) -> Option<(i32, i32)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.split_once(':') {
        Some((code, signal)) => {
            let code = code.trim().parse::<i32>().ok()?;
            let signal = signal.trim().parse::<i32>().ok()?;
            Some((code, signal))
        }
        None => {
            let code = trimmed.parse::<i32>().ok()?;
            Some((code, 0))
        }
    }
}

fn validate_remote_action(profile: &SlurmProfile, action: &RemoteAction) -> CoreResult<()> {
    if action.provider != profile.provider {
        return Err(Diagnostic::new(
            "slurm_provider_mismatch",
            "remote_action.provider",
            "remote action provider does not match the selected Slurm profile",
        ));
    }
    action.source_or_candidate.validate()?;
    action.command.validate()?;
    action.environment.validate()?;
    action.platform.validate()?;
    action.input_root.validate()?;
    action.canonical_input_root.validate()?;
    action.timeout_policy.validate()?;
    for output in &action.declared_outputs {
        output.validate()?;
    }
    Ok(())
}

fn admit_requested_capabilities(
    profile: &SlurmProfile,
    spec: &SlurmSubmissionSpec,
) -> CoreResult<()> {
    if spec.interactive_pty {
        return Err(Diagnostic::new(
            "slurm_unsupported_capability",
            "slurm.submission.interactive_pty",
            "interactive PTY allocation is unsupported by the Slurm batch adapter",
        ));
    }
    if spec.live_attach {
        return Err(Diagnostic::new(
            "slurm_unsupported_capability",
            "slurm.submission.live_attach",
            "live attach is unsupported by the Slurm batch adapter",
        ));
    }
    if spec.guest_networking {
        return Err(Diagnostic::new(
            "slurm_unsupported_capability",
            "slurm.submission.guest_networking",
            "guest networking is unsupported by the Slurm batch adapter",
        ));
    }
    for feature in &spec.requested_features {
        if feature.is_unsupported() {
            return Err(Diagnostic::new(
                "slurm_unsupported_capability",
                "slurm.submission.requested_features",
                "requested Slurm feature is unsupported by this adapter profile",
            ));
        }
        if *feature == SlurmRequestedFeature::GpuGres {
            if profile.bounds.max_gpus == 0 {
                return Err(Diagnostic::new(
                    "slurm_unsupported_capability",
                    "slurm.submission.requested_features",
                    "GPU GRES feature is disabled when profile max_gpus is 0",
                ));
            }
            continue;
        }
        let required_remote_cap = match feature {
            SlurmRequestedFeature::BatchSubmit => RemoteCapability::Execute,
            SlurmRequestedFeature::JobPoll => RemoteCapability::Poll,
            SlurmRequestedFeature::JobWait => RemoteCapability::Wait,
            SlurmRequestedFeature::JobCancel => RemoteCapability::Cancel,
            SlurmRequestedFeature::LogRead => RemoteCapability::LogStream,
            _ => continue,
        };
        if !profile.capabilities.contains(&required_remote_cap) {
            return Err(Diagnostic::new(
                "remote_capability_unsupported",
                "slurm.capabilities",
                "Slurm profile does not enable the requested capability",
            ));
        }
    }
    Ok(())
}

fn admit_resources(profile: &SlurmProfile, resources: &SlurmResources) -> CoreResult<()> {
    if resources.nodes != REQUIRED_SINGLE_NODE_COUNT {
        return Err(Diagnostic::new(
            "slurm_unsupported_multi_node",
            "slurm.submission.resources.nodes",
            "multi-node allocation is unsupported; nodes must equal 1",
        ));
    }
    if resources.ntasks != REQUIRED_SINGLE_TASK_COUNT {
        return Err(Diagnostic::new(
            "slurm_unsupported_multi_task",
            "slurm.submission.resources.ntasks",
            "multi-task MPI launch is unsupported; ntasks must equal 1",
        ));
    }
    if resources.gres.is_some() {
        return Err(Diagnostic::new(
            "slurm_unsupported_gres",
            "slurm.submission.resources.gres",
            "raw GRES strings are unsupported; use typed resources.gpus with profile gres_gpu_prefix",
        ));
    }
    if resources.gpus > profile.bounds.max_gpus {
        return Err(Diagnostic::new(
            "slurm_gpu_bound",
            "slurm.submission.resources.gpus",
            "requested GPU count exceeds the configured Slurm max_gpus bound",
        ));
    }
    if resources.array_spec.is_some() {
        return Err(Diagnostic::new(
            "slurm_unsupported_job_array",
            "slurm.submission.resources.array_spec",
            "Slurm job arrays are unsupported in this Slurm adapter profile",
        ));
    }
    validate_slurm_identifier(
        &resources.partition,
        MAX_SLURM_IDENTIFIER_LEN,
        "slurm.submission.resources.partition",
    )?;
    if !profile.allowed_partitions.contains(&resources.partition) {
        return Err(Diagnostic::new(
            "slurm_partition_denied",
            "slurm.submission.resources.partition",
            "requested Slurm partition is not in the profile allowlist",
        ));
    }
    validate_slurm_identifier(
        &resources.account,
        MAX_SLURM_IDENTIFIER_LEN,
        "slurm.submission.resources.account",
    )?;
    if !profile.allowed_accounts.contains(&resources.account) {
        return Err(Diagnostic::new(
            "slurm_account_denied",
            "slurm.submission.resources.account",
            "requested Slurm account is not in the profile allowlist",
        ));
    }
    if resources.cpus_per_task < profile.bounds.min_cpus
        || resources.cpus_per_task > profile.bounds.max_cpus
    {
        return Err(Diagnostic::new(
            "slurm_cpu_bound",
            "slurm.submission.resources.cpus_per_task",
            "requested CPU count falls outside the configured Slurm bounds",
        ));
    }
    if resources.memory_mb < profile.bounds.min_memory_mb
        || resources.memory_mb > profile.bounds.max_memory_mb
    {
        return Err(Diagnostic::new(
            "slurm_memory_bound",
            "slurm.submission.resources.memory_mb",
            "requested memory falls outside the configured Slurm bounds",
        ));
    }
    if resources.time_limit_minutes < profile.bounds.min_time_limit_minutes
        || resources.time_limit_minutes > profile.bounds.max_time_limit_minutes
    {
        return Err(Diagnostic::new(
            "slurm_time_limit_bound",
            "slurm.submission.resources.time_limit_minutes",
            "requested walltime falls outside the configured Slurm bounds",
        ));
    }
    Ok(())
}

fn validate_log_destination(
    profile: &SlurmProfile,
    path: &Path,
    field: &'static str,
) -> CoreResult<()> {
    let _ = validate_clean_absolute_path(path, field)?;
    if let Some(log_root) = &profile.log_root
        && !path.starts_with(log_root)
    {
        return Err(Diagnostic::new(
            "slurm_log_path_denied",
            field,
            "log destination path must reside under the configured Slurm log_root",
        ));
    }
    Ok(())
}

fn validate_bounds(bounds: &SlurmPolicyBounds) -> CoreResult<()> {
    if bounds.min_cpus == 0 || bounds.min_cpus > bounds.max_cpus {
        return Err(Diagnostic::new(
            "slurm_invalid_bounds",
            "slurm.bounds.cpus",
            "Slurm CPU bounds must be positive and ordered",
        ));
    }
    if bounds.min_memory_mb == 0 || bounds.min_memory_mb > bounds.max_memory_mb {
        return Err(Diagnostic::new(
            "slurm_invalid_bounds",
            "slurm.bounds.memory_mb",
            "Slurm memory bounds must be positive and ordered",
        ));
    }
    if bounds.min_time_limit_minutes == 0
        || bounds.min_time_limit_minutes > bounds.max_time_limit_minutes
    {
        return Err(Diagnostic::new(
            "slurm_invalid_bounds",
            "slurm.bounds.time_limit_minutes",
            "Slurm time-limit bounds must be positive and ordered",
        ));
    }
    if bounds.max_argv_items == 0
        || bounds.max_arg_bytes == 0
        || bounds.max_action_bytes == 0
        || bounds.max_in_flight == 0
        || bounds.max_wait_polls == 0
        || bounds.max_log_bytes == 0
    {
        return Err(Diagnostic::new(
            "slurm_invalid_bounds",
            "slurm.bounds",
            "Slurm policy bounds must all be positive",
        ));
    }
    if bounds.execution_limits().validate().is_err() {
        return Err(Diagnostic::new(
            "slurm_invalid_execution_limits",
            "slurm.bounds",
            "Slurm bounded-exec timing or stream bounds are invalid",
        ));
    }
    Ok(())
}

fn derive_correlation(
    action: &RemoteAction,
    spec: &SlurmSubmissionSpec,
) -> CoreResult<SlurmCorrelation> {
    let mut hasher = blake3::Hasher::new();
    update_len_prefixed(&mut hasher, SLURM_CORRELATION_DOMAIN.as_bytes());
    update_len_prefixed(&mut hasher, action.effect_id.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.attempt_id.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.pipeline_revision.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.source_or_candidate.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.command.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.environment.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.platform.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.canonical_input_root.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.timeout_policy.as_str().as_bytes());
    update_len_prefixed(&mut hasher, action.provider.as_str().as_bytes());
    update_len_prefixed(&mut hasher, spec.program.to_string_lossy().as_bytes());
    update_len_prefixed(&mut hasher, spec.working_dir.to_string_lossy().as_bytes());
    hasher.update(&(spec.args.len() as u64).to_le_bytes());
    for arg in &spec.args {
        update_len_prefixed(&mut hasher, arg.as_bytes());
    }
    update_len_prefixed(&mut hasher, spec.resources.partition.as_bytes());
    update_len_prefixed(&mut hasher, spec.resources.account.as_bytes());
    hasher.update(&spec.resources.cpus_per_task.to_le_bytes());
    hasher.update(&spec.resources.memory_mb.to_le_bytes());
    hasher.update(&spec.resources.time_limit_minutes.to_le_bytes());
    hasher.update(&spec.resources.gpus.to_le_bytes());
    let hex = hasher.finalize().to_hex().to_string();
    let correlation_id = ContentId::from_blake3_hex(hex)?;
    let prefix = correlation_id
        .as_str()
        .get(..JOB_NAME_HASH_PREFIX_LEN)
        .ok_or_else(|| {
            Diagnostic::new(
                "slurm_correlation_hash",
                "slurm.correlation",
                "BLAKE3 correlation digest was shorter than expected",
            )
        })?;
    let job_name = format!("kiln-{prefix}");
    let action_ref = ExternalRef::new(
        SLURM_PROVIDER_NAMESPACE,
        SLURM_ACTION_NATIVE_KIND,
        correlation_id.as_str(),
    )?;
    Ok(SlurmCorrelation {
        correlation_id,
        action_ref,
        job_name,
        effect_id: action.effect_id.clone(),
        attempt_id: action.attempt_id.clone(),
        pipeline_revision: action.pipeline_revision.clone(),
    })
}

fn update_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

pub(crate) fn validate_clean_absolute_path<'a>(
    path: &'a Path,
    field: &'static str,
) -> CoreResult<&'a str> {
    if !path.is_absolute() {
        return Err(Diagnostic::new(
            "slurm_path_not_absolute",
            field,
            "path must be absolute",
        ));
    }
    let text = path
        .to_str()
        .ok_or_else(|| Diagnostic::new("slurm_path_non_utf8", field, "path must be valid UTF-8"))?;
    if text.is_empty() || text.len() > DEFAULT_MAX_PATH_BYTES || contains_control_or_nul(text) {
        return Err(Diagnostic::new(
            "slurm_path_invalid",
            field,
            "path is empty, oversized, or contains control characters",
        ));
    }
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(Diagnostic::new(
            "slurm_path_traversal",
            field,
            "path must not contain parent-directory traversal",
        ));
    }
    Ok(text)
}

pub(crate) fn validate_gres_gpu_prefix(value: &str, field: &'static str) -> CoreResult<()> {
    if value.is_empty() || value.len() > MAX_SLURM_IDENTIFIER_LEN {
        return Err(Diagnostic::new(
            "slurm_gres_prefix_invalid",
            field,
            "Slurm GRES GPU prefix must be non-empty and within bounds",
        ));
    }
    let mut segments = value.split(':');
    let (Some(resource_name), resource_type, None) =
        (segments.next(), segments.next(), segments.next())
    else {
        return Err(Diagnostic::new(
            "slurm_gres_prefix_invalid",
            field,
            "Slurm GRES GPU prefix must have format <name> or <name>:<type>",
        ));
    };
    validate_slurm_identifier(resource_name, MAX_SLURM_IDENTIFIER_LEN, field).map_err(|_| {
        Diagnostic::new(
            "slurm_gres_prefix_invalid",
            field,
            "Slurm GRES GPU prefix resource name contains disallowed characters",
        )
    })?;
    if let Some(gpu_type) = resource_type {
        validate_slurm_identifier(gpu_type, MAX_SLURM_IDENTIFIER_LEN, field).map_err(|_| {
            Diagnostic::new(
                "slurm_gres_prefix_invalid",
                field,
                "Slurm GRES GPU prefix type contains disallowed characters",
            )
        })?;
    }
    Ok(())
}

pub(crate) fn validate_slurm_identifier(
    value: &str,
    max_len: usize,
    field: &'static str,
) -> CoreResult<()> {
    if value.is_empty() || value.len() > max_len {
        return Err(Diagnostic::new(
            "slurm_identifier_bound",
            field,
            "Slurm identifier must be non-empty and within bounds",
        ));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
    {
        return Err(Diagnostic::new(
            "slurm_identifier_invalid",
            field,
            "Slurm identifier contains disallowed characters",
        ));
    }
    Ok(())
}

pub(crate) fn validate_slurm_job_id(value: &str, field: &'static str) -> CoreResult<()> {
    if value.is_empty() || value.len() > MAX_SLURM_JOB_ID_LEN {
        return Err(Diagnostic::new(
            "slurm_job_id_invalid",
            field,
            "Slurm job identifier must be non-empty and within 20 digits",
        ));
    }
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Diagnostic::new(
            "slurm_job_id_invalid",
            field,
            "Slurm job identifier must contain only ASCII digits",
        ));
    }
    let parsed = value.parse::<u64>().map_err(|_| {
        Diagnostic::new(
            "slurm_job_id_invalid",
            field,
            "Slurm job identifier could not be parsed as an unsigned integer",
        )
    })?;
    if parsed == 0 {
        return Err(Diagnostic::new(
            "slurm_job_id_invalid",
            field,
            "Slurm job identifier must be positive",
        ));
    }
    Ok(())
}

fn contains_control_or_nul(value: &str) -> bool {
    value.chars().any(char::is_control)
}

fn contains_control_chars_except_newlines(value: &str) -> bool {
    value
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\r')
}

#[cfg(test)]
mod tests {
    use kiln_core::types::BLAKE3_HEX_BYTES;

    use super::*;

    fn test_content(ch: char) -> ContentId {
        ContentId::from_blake3_hex(ch.to_string().repeat(BLAKE3_HEX_BYTES))
            .unwrap_or_else(|_| unreachable!())
    }

    fn test_profile() -> SlurmProfile {
        let mut profile = SlurmProfile::disabled_default().unwrap_or_else(|_| unreachable!());
        profile.enabled = true;
        profile.allowed_partitions = BTreeSet::from(["gpu-a100".to_string(), "cpu".to_string()]);
        profile.allowed_accounts = BTreeSet::from(["kiln-ci".to_string()]);
        profile.allowed_working_dir_prefixes = vec![PathBuf::from("/var/lib/kiln/work")];
        profile.executables.sinfo = Some("/usr/bin/sinfo".to_string());
        profile
    }

    fn test_action() -> RemoteAction {
        RemoteAction {
            effect_id: EffectId::new("eff-proto-1").unwrap_or_else(|_| unreachable!()),
            attempt_id: AttemptId::new("att-proto-1").unwrap_or_else(|_| unreachable!()),
            pipeline_revision: PipelineRevisionId::new("rev-1").unwrap_or_else(|_| unreachable!()),
            source_or_candidate: test_content('a'),
            command: test_content('b'),
            environment: test_content('c'),
            platform: test_content('d'),
            input_root: ExternalRef::new("kiln", "input-root", "root")
                .unwrap_or_else(|_| unreachable!()),
            canonical_input_root: test_content('e'),
            declared_outputs: Vec::new(),
            timeout_policy: test_content('f'),
            provider: ProviderProfileId::new("slurm-remote-v1").unwrap_or_else(|_| unreachable!()),
        }
    }

    fn test_spec(gpus: u32) -> SlurmSubmissionSpec {
        SlurmSubmissionSpec {
            program: PathBuf::from("/usr/bin/env"),
            args: vec!["--ok".to_string()],
            working_dir: PathBuf::from("/var/lib/kiln/work/job-1"),
            resources: SlurmResources {
                partition: "gpu-a100".to_string(),
                account: "kiln-ci".to_string(),
                cpus_per_task: 4,
                memory_mb: 16_384,
                time_limit_minutes: 60,
                nodes: 1,
                ntasks: 1,
                gpus,
                gres: None,
                array_spec: None,
            },
            requested_features: BTreeSet::from([SlurmRequestedFeature::BatchSubmit]),
            interactive_pty: false,
            live_attach: false,
            guest_networking: false,
            stdout_path: None,
            stderr_path: None,
        }
    }

    #[test]
    fn gpu_gres_bounds_and_sbatch_emission() {
        let mut profile = test_profile();
        let action = test_action();

        // Zero GPUs omits --gres
        let zero_spec = test_spec(0);
        let zero_corr =
            admit_submission(&profile, &action, &zero_spec).unwrap_or_else(|_| unreachable!());
        let zero_args =
            build_sbatch_args(&zero_spec, &zero_corr, profile.gres_gpu_prefix.as_deref())
                .unwrap_or_else(|_| unreachable!());
        assert!(!zero_args.iter().any(|arg| arg.starts_with("--gres=")));

        // Within default max_gpus (8) emits --gres=gpu:<n>
        let mut gpu_spec = test_spec(4);
        gpu_spec
            .requested_features
            .insert(SlurmRequestedFeature::GpuGres);
        let gpu_corr =
            admit_submission(&profile, &action, &gpu_spec).unwrap_or_else(|_| unreachable!());
        assert_ne!(zero_corr.correlation_id, gpu_corr.correlation_id);
        let default_prefix_args =
            build_sbatch_args(&gpu_spec, &gpu_corr, profile.gres_gpu_prefix.as_deref())
                .unwrap_or_else(|_| unreachable!());
        assert!(default_prefix_args.contains(&"--gres=gpu:4".to_string()));

        // Custom typed prefix emits --gres=gpu:a100:<n>
        profile.gres_gpu_prefix = Some("gpu:a100".to_string());
        let typed_corr =
            admit_submission(&profile, &action, &gpu_spec).unwrap_or_else(|_| unreachable!());
        let typed_args =
            build_sbatch_args(&gpu_spec, &typed_corr, profile.gres_gpu_prefix.as_deref())
                .unwrap_or_else(|_| unreachable!());
        assert!(typed_args.contains(&"--gres=gpu:a100:4".to_string()));

        // Exact max_gpus boundary succeeds; max_gpus + 1 fails closed
        let at_max = test_spec(DEFAULT_MAX_GPUS);
        assert!(admit_submission(&profile, &action, &at_max).is_ok());

        let over_max = test_spec(DEFAULT_MAX_GPUS + 1);
        assert_eq!(
            admit_submission(&profile, &action, &over_max)
                .err()
                .map(|d| d.code),
            Some("slurm_gpu_bound".to_string())
        );

        // max_gpus == 0 disables GPU submissions and GpuGres feature
        profile.bounds.max_gpus = 0;
        assert!(admit_submission(&profile, &action, &zero_spec).is_ok());
        assert_eq!(
            admit_submission(&profile, &action, &test_spec(1))
                .err()
                .map(|d| d.code),
            Some("slurm_gpu_bound".to_string())
        );
        let mut zero_with_gpu_feature = test_spec(0);
        zero_with_gpu_feature
            .requested_features
            .insert(SlurmRequestedFeature::GpuGres);
        assert_eq!(
            admit_submission(&profile, &action, &zero_with_gpu_feature)
                .err()
                .map(|d| d.code),
            Some("slurm_unsupported_capability".to_string())
        );
    }

    #[test]
    fn gres_gpu_prefix_rejects_malformed_or_injectable_values() {
        for bad in [
            "",
            "gpu:",
            ":a100",
            "gpu::a100",
            "gpu:a100:extra",
            "gpu;rm -rf /",
            "gpu a100",
            "gpu\n1",
        ] {
            assert!(validate_gres_gpu_prefix(bad, "slurm.gres_gpu_prefix").is_err());
            let mut profile = test_profile();
            profile.gres_gpu_prefix = Some(bad.to_string());
            assert!(validate_profile_structure(&profile).is_err());
        }
        assert!(validate_gres_gpu_prefix("gpu", "slurm.gres_gpu_prefix").is_ok());
        assert!(validate_gres_gpu_prefix("gpu:a100", "slurm.gres_gpu_prefix").is_ok());
        assert!(validate_gres_gpu_prefix("gpu:nvidia_h100-sxm", "slurm.gres_gpu_prefix").is_ok());
    }

    #[test]
    fn build_sinfo_args_is_deterministic() {
        assert_eq!(
            build_sinfo_args(&[]),
            vec![
                "--noheader".to_string(),
                "-o".to_string(),
                "%P|%a|%F|%C|%l|%G".to_string(),
            ]
        );
        assert_eq!(
            build_sinfo_args(&[
                "gpu-h100".to_string(),
                "batch".to_string(),
                "gpu-h100".to_string(),
            ]),
            vec![
                "--noheader".to_string(),
                "-o".to_string(),
                "%P|%a|%F|%C|%l|%G".to_string(),
                "--partition=batch,gpu-h100".to_string(),
            ]
        );
    }

    #[test]
    fn parse_sinfo_output_handles_multi_partition_gpus_infinite_and_aggregation() {
        let stdout = "\
batch*|up|2/6/0/8|32/96/0/128|1-00:00:00|(null)\n\
gpu-a100|up|1/3/0/4|16/48/0/64|12:30:00|gpu:a100:8(S:0-1)\n\
gpu-mix|up|1/1/0/2|16/16/0/32|infinite|gpu:h100:4(S:0,1),gpu:h100:4(S:2,3)\n\
gpu-mix|up|0/2/1/3|0/32/16/48|infinite|gpu:4,nvme:2\n\
short|drain|0/2/0/2|0/8/0/8|45:00|nvme:1\n";

        let parsed = parse_sinfo_output(stdout).unwrap_or_else(|_| unreachable!());
        assert_eq!(parsed.len(), 4);

        assert_eq!(
            parsed.first(),
            Some(&SlurmPartitionInfo {
                name: "batch".to_string(),
                state: "up".to_string(),
                nodes_idle: 6,
                nodes_allocated: 2,
                nodes_total: 8,
                cpus_idle: 96,
                cpus_total: 128,
                gpus_idle: 0,
                gpus_total: 0,
                max_time_minutes: Some(1_440),
            })
        );
        assert_eq!(
            parsed.get(1),
            Some(&SlurmPartitionInfo {
                name: "gpu-a100".to_string(),
                state: "up".to_string(),
                nodes_idle: 3,
                nodes_allocated: 1,
                nodes_total: 4,
                cpus_idle: 48,
                cpus_total: 64,
                gpus_idle: 24,
                gpus_total: 32,
                max_time_minutes: Some(750),
            })
        );
        assert_eq!(
            parsed.get(2),
            Some(&SlurmPartitionInfo {
                name: "gpu-mix".to_string(),
                state: "up".to_string(),
                nodes_idle: 3,
                nodes_allocated: 1,
                nodes_total: 5,
                cpus_idle: 48,
                cpus_total: 80,
                gpus_idle: 16,
                gpus_total: 28,
                max_time_minutes: None,
            })
        );
        assert_eq!(
            parsed.get(3),
            Some(&SlurmPartitionInfo {
                name: "short".to_string(),
                state: "drain".to_string(),
                nodes_idle: 2,
                nodes_allocated: 0,
                nodes_total: 2,
                cpus_idle: 8,
                cpus_total: 8,
                gpus_idle: 0,
                gpus_total: 0,
                max_time_minutes: Some(45),
            })
        );
        assert_eq!(
            parse_sinfo_output("  \n\r\n").unwrap_or_else(|_| unreachable!()),
            Vec::new()
        );
    }

    #[test]
    fn parse_sinfo_output_rejects_malformed_and_control_char_lines() {
        for bad in [
            // Control characters (NUL, ESC, BEL)
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|(null)\x00\n",
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|\x1b[31m(null)\n",
            // Wrong column count
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00\n",
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|(null)|extra\n",
            // Invalid partition or state
            "*|up|0/1/0/1|0/4/0/4|1-00:00:00|(null)\n",
            "bad part|up|0/1/0/1|0/4/0/4|1-00:00:00|(null)\n",
            "batch||0/1/0/1|0/4/0/4|1-00:00:00|(null)\n",
            // Malformed A/I/O/T counters or sum mismatch
            "batch|up|0/1/0|0/4/0/4|1-00:00:00|(null)\n",
            "batch|up|2/2/0/3|0/4/0/4|1-00:00:00|(null)\n",
            "batch|up|0/1/0/1|1/1/1/9|1-00:00:00|(null)\n",
            // Malformed time limits
            "batch|up|0/1/0/1|0/4/0/4||gpu:4\n",
            "batch|up|0/1/0/1|0/4/0/4|not-a-time|gpu:4\n",
            "batch|up|0/1/0/1|0/4/0/4|1-24:00:00|gpu:4\n",
            "batch|up|0/1/0/1|0/4/0/4|01:60:00|gpu:4\n",
            "batch|up|0/1/0/1|0/4/0/4|01:00:60|gpu:4\n",
            // Malformed GRES
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|\n",
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|gpu:abc\n",
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|gpu:a100:8(S:0-1\n",
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|gpu:a100:8(S:0-1)junk\n",
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|gpu:a100:8:extra\n",
            "batch|up|0/1/0/1|0/4/0/4|1-00:00:00|garbage\n",
        ] {
            let err = parse_sinfo_output(bad).err();
            assert_eq!(
                err.map(|d| d.code),
                Some("slurm_malformed_sinfo_output".to_string()),
                "expected malformed error for line: {bad:?}"
            );
        }
    }

    #[test]
    fn legacy_json_fixtures_deserialize_with_backward_compatible_defaults() {
        let legacy_profile_json = r#"{
            "schema": "kiln.slurm-remote.profile.v1",
            "enabled": true,
            "provider": "slurm-remote-v1",
            "cluster_name": "cluster-a",
            "executables": {
                "sbatch_path": "/usr/bin/sbatch",
                "squeue_path": "/usr/bin/squeue",
                "scancel_path": "/usr/bin/scancel",
                "sacct_path": null
            },
            "allowed_partitions": ["ci-batch"],
            "allowed_accounts": ["kiln-ci"],
            "allowed_working_dir_prefixes": ["/var/lib/kiln/work"],
            "log_root": "/var/lib/kiln/logs",
            "capabilities": ["CasUpload", "Execute", "Poll", "Wait", "Cancel", "LogStream"],
            "bounds": {
                "min_cpus": 1,
                "max_cpus": 64,
                "min_memory_mb": 128,
                "max_memory_mb": 262144,
                "min_time_limit_minutes": 1,
                "max_time_limit_minutes": 1440,
                "max_argv_items": 64,
                "max_arg_bytes": 4096,
                "max_action_bytes": 65536,
                "max_stdout_bytes": 65536,
                "max_stderr_bytes": 65536,
                "max_log_bytes": 1048576,
                "max_in_flight": 16,
                "max_wait_polls": 64,
                "command_timeout_ms": 15000,
                "poll_interval_ms": 25,
                "teardown_timeout_ms": 1000,
                "stdin_max_bytes": 1
            }
        }"#;
        let profile: SlurmProfile =
            serde_json::from_str(legacy_profile_json).unwrap_or_else(|_| unreachable!());
        assert_eq!(profile.bounds.max_gpus, DEFAULT_MAX_GPUS);
        assert_eq!(profile.gres_gpu_prefix, None);
        assert_eq!(profile.executables.sinfo, None);
        assert!(admit_profile(&profile).is_ok());

        let legacy_resources_json = r#"{
            "partition": "ci-batch",
            "account": "kiln-ci",
            "cpus_per_task": 2,
            "memory_mb": 1024,
            "time_limit_minutes": 30,
            "nodes": 1,
            "ntasks": 1,
            "gres": null,
            "array_spec": null
        }"#;
        let resources: SlurmResources =
            serde_json::from_str(legacy_resources_json).unwrap_or_else(|_| unreachable!());
        assert_eq!(resources.gpus, 0);
    }
}
