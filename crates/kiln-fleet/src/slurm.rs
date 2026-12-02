//! First-class Slurm HPC cluster bridge, pure parsers, and single-flight cache.
//!
//! Keeps `kiln-fleet` completely free of `kiln-adapter-slurm` dependencies while
//! exposing deterministic BLAKE3 `correlation_id` identities (preserving Slurm's
//! numeric job ID strictly as `external_ref = "slurm:<job_id>"`), bounded
//! subprocess execution via [`crate::exec::Child`], single-flight status caching,
//! and strict bounds enforcement before external effects.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use kiln_fleet_core::wire_types::{
    SlurmClusterStatusDto, SlurmJobDetailDto, SlurmJobSummaryDto, SlurmPartitionDto,
    SlurmSubmitRequest,
};
use serde_json::json;

use crate::cairn_lifecycle::validate_change_id;
use crate::config::{MAX_PATH_BYTES, MIN_SLURM_MEMORY_MB, SlurmFleetConfig};
use crate::exec::Child;
use crate::log;
use crate::projects::validate_repo_name;

/// Default TTL (5 seconds) for cached `sinfo` + `squeue` cluster snapshots.
pub const DEFAULT_SLURM_CACHE_TTL_MS: u64 = 5_000;
/// Timeout for each bounded Slurm CLI invocation (`sinfo`, `squeue`, `sbatch`, `scancel`).
pub const SLURM_COMMAND_TIMEOUT_MS: u64 = 10_000;
/// Maximum stdout/stderr bytes accepted from one Slurm CLI command.
pub const SLURM_MAX_OUTPUT_BYTES: usize = 512 * 1_024;
/// Maximum tail bytes returned for `stdout_tail` / `stderr_tail` on job detail inspection.
pub const SLURM_LOG_TAIL_MAX_BYTES: usize = 16 * 1_024;
/// Upper bound on in-memory tracked job metadata records.
pub const MAX_TRACKED_SLURM_JOBS: usize = 1_024;
/// Maximum number of command arguments in one `SlurmSubmitRequest`.
pub const MAX_SLURM_COMMAND_ARGS: usize = 64;
/// Maximum UTF-8 byte length of one command argument in `SlurmSubmitRequest`.
pub const MAX_SLURM_ARG_BYTES: usize = 4_096;
/// Maximum UTF-8 byte length of an optional `job_label`.
pub const MAX_SLURM_JOB_LABEL_BYTES: usize = 64;
/// Maximum UTF-8 byte length of an optional cancel reason.
pub const MAX_SLURM_CANCEL_REASON_BYTES: usize = 256;
/// Maximum length of a numeric Slurm job identifier.
pub const MAX_SLURM_JOB_ID_BYTES: usize = 32;
/// Maximum number of `afterok` parent job dependencies allowed in one submission.
pub const MAX_SLURM_DEPENDS_ON_JOBS: usize = 16;
/// `sinfo` format string parsed by [`parse_sinfo_partitions`].
pub const SINFO_FORMAT: &str = "%P|%a|%F|%C|%l|%G";
/// `squeue` format string parsed by [`parse_squeue_jobs`].
pub const SQUEUE_FORMAT: &str = "%i|%j|%P|%T|%C|%m|%b|%M|%l|%N";

const SLURM_ENV_ALLOWLIST: [&str; 6] = [
    "PATH",
    "HOME",
    "USER",
    "SLURM_CONF",
    "SLURM_CLUSTERS",
    "MUNGE_SOCKET",
];

const _: () = {
    assert!(DEFAULT_SLURM_CACHE_TTL_MS > 0);
    assert!(SLURM_COMMAND_TIMEOUT_MS > 0);
    assert!(SLURM_MAX_OUTPUT_BYTES >= 4_096);
    assert!(SLURM_LOG_TAIL_MAX_BYTES == 16_384);
    assert!(MAX_TRACKED_SLURM_JOBS > 0);
    assert!(MAX_SLURM_COMMAND_ARGS > 0);
    assert!(MAX_SLURM_DEPENDS_ON_JOBS == 16);
};

/// Typed Slurm bridge error mapped cleanly to HTTP statuses in `api.rs`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SlurmError {
    NotConfigured { message: String },
    InvalidInput { code: &'static str, message: String },
    Conflict { code: &'static str, message: String },
    NotFound { message: String },
    Unavailable { code: &'static str, message: String },
}

impl SlurmError {
    /// Canonical stable error code string.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::NotConfigured { .. } => "slurm_not_configured",
            Self::InvalidInput { code, .. }
            | Self::Conflict { code, .. }
            | Self::Unavailable { code, .. } => code,
            Self::NotFound { .. } => "slurm_job_not_found",
        }
    }

    /// HTTP status code corresponding to this error variant.
    #[must_use]
    pub const fn status(&self) -> u16 {
        match self {
            Self::NotConfigured { .. } => 501,
            Self::InvalidInput { .. } => 400,
            Self::Conflict { .. } => 409,
            Self::NotFound { .. } => 404,
            Self::Unavailable { .. } => 502,
        }
    }

    /// Human-readable error diagnostic.
    #[must_use]
    pub fn message(&self) -> &str {
        match self {
            Self::NotConfigured { message }
            | Self::InvalidInput { message, .. }
            | Self::Conflict { message, .. }
            | Self::NotFound { message }
            | Self::Unavailable { message, .. } => message,
        }
    }
}

/// Captured output of one bounded Slurm CLI invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlurmCommandOutput {
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl SlurmCommandOutput {
    #[must_use]
    pub const fn succeeded(&self) -> bool {
        matches!(self.exit_code, Some(0))
    }
}

/// Injectable command execution seam for [`SlurmClusterBridge`].
pub trait SlurmCommandRunner: std::fmt::Debug + Send + Sync {
    /// Run `program` with `args`, `current_dir`, and optional `stdin` payload.
    ///
    /// # Errors
    /// Returns a bounded diagnostic if the subprocess cannot start, times out,
    /// overflows its output bound, or produces non-UTF-8 stdout.
    fn run(
        &self,
        program: &Path,
        args: &[String],
        current_dir: &Path,
        stdin: Option<&[u8]>,
    ) -> Result<SlurmCommandOutput, String>;
}

/// Production [`SlurmCommandRunner`] backed by [`crate::exec::Child`] (`bounded-exec`).
#[derive(Clone, Copy, Debug, Default)]
pub struct BoundedSlurmRunner;

impl SlurmCommandRunner for BoundedSlurmRunner {
    fn run(
        &self,
        program: &Path,
        args: &[String],
        current_dir: &Path,
        stdin: Option<&[u8]>,
    ) -> Result<SlurmCommandOutput, String> {
        let cwd = if current_dir.is_dir() {
            current_dir
        } else {
            Path::new("/")
        };
        let mut child = Child::new(
            program,
            cwd,
            SLURM_COMMAND_TIMEOUT_MS,
            SLURM_MAX_OUTPUT_BYTES,
        )
        .args(args.iter().cloned());
        for key in SLURM_ENV_ALLOWLIST {
            if let Some(value) = std::env::var_os(key) {
                child = child.env(key, value);
            }
        }
        if let Some(bytes) = stdin {
            child = child.input(bytes.to_vec());
        }
        let finished = child.run()?;
        let stdout = std::str::from_utf8(&finished.stdout)
            .map(str::to_owned)
            .map_err(|_| format!("{} stdout is not valid UTF-8", finished.program))?;
        let stderr = String::from_utf8_lossy(&finished.stderr).into_owned();
        Ok(SlurmCommandOutput {
            exit_code: finished.exit_code,
            stdout,
            stderr,
        })
    }
}

/// In-memory tracked metadata for a Kiln-submitted Slurm batch job.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TrackedSlurmJob {
    pub correlation_id: String,
    pub job_id: String,
    pub external_ref: String,
    pub name: String,
    pub partition: String,
    pub cpus: u32,
    pub memory_mb: u64,
    pub gpus: u32,
    pub time_limit_minutes: u32,
    pub tenant: Option<String>,
    pub work_id: Option<String>,
    pub depends_on_job_ids: Vec<String>,
    pub working_dir: Option<PathBuf>,
    pub repository: Option<String>,
    pub change_id: Option<String>,
    pub submitted_by: String,
    pub submitted_ms: u64,
    pub stdout_path: PathBuf,
    pub stderr_path: PathBuf,
    pub cancelled: bool,
}

impl TrackedSlurmJob {
    fn to_summary(&self) -> SlurmJobSummaryDto {
        let (state, phase) = if self.cancelled {
            ("CANCELLED".to_owned(), "cancelled".to_owned())
        } else {
            ("PENDING".to_owned(), "queued".to_owned())
        };
        SlurmJobSummaryDto {
            correlation_id: self.correlation_id.clone(),
            external_ref: self.external_ref.clone(),
            name: self.name.clone(),
            partition: self.partition.clone(),
            state,
            phase,
            cpus: self.cpus,
            memory_mb: self.memory_mb,
            gpus: self.gpus,
            tenant: self.tenant.clone(),
            work_id: self.work_id.clone(),
            elapsed_secs: None,
            time_limit_minutes: Some(self.time_limit_minutes),
            node_list: None,
            exit_code: None,
        }
    }
}

/// Single-flight TTL cache for `GET /v1/slurm/status` snapshots.
#[derive(Debug)]
pub struct SlurmCache {
    ttl_ms: u64,
    entry: RwLock<Option<SlurmClusterStatusDto>>,
    flight: Mutex<()>,
    rv: AtomicU64,
}

impl Default for SlurmCache {
    fn default() -> Self {
        Self::new(DEFAULT_SLURM_CACHE_TTL_MS)
    }
}

impl SlurmCache {
    /// Construct a [`SlurmCache`] with an explicit entry TTL in milliseconds.
    #[must_use]
    pub fn new(ttl_ms: u64) -> Self {
        Self {
            ttl_ms: ttl_ms.max(1),
            entry: RwLock::new(None),
            flight: Mutex::new(()),
            rv: AtomicU64::new(1),
        }
    }

    /// Monotonic cache revision incremented on refreshes and invalidations.
    #[must_use]
    pub fn rv(&self) -> u64 {
        self.rv.load(Ordering::Acquire)
    }

    /// Evict the cached cluster status (e.g., after submit or cancel) and advance revision.
    pub fn invalidate(&self) {
        if let Ok(mut guard) = self.entry.write() {
            *guard = None;
        }
        self.rv.fetch_add(1, Ordering::AcqRel);
    }

    fn fresh(&self, now_ms: u64) -> Option<SlurmClusterStatusDto> {
        let guard = self.entry.read().ok()?;
        let cached = guard.as_ref()?;
        if now_ms.saturating_sub(cached.cached_at_ms) < self.ttl_ms {
            Some(cached.clone())
        } else {
            None
        }
    }

    /// Return a fresh cached snapshot or coalesce concurrent misses behind a
    /// single-flight lock and invoke `fetch`.
    pub fn get_or_fetch<F>(&self, now_ms: u64, fetch: F) -> SlurmClusterStatusDto
    where
        F: FnOnce() -> SlurmClusterStatusDto,
    {
        if let Some(cached) = self.fresh(now_ms) {
            return cached;
        }
        let _flight = self.flight.lock();
        if let Some(cached) = self.fresh(now_ms) {
            return cached;
        }
        let next = fetch();
        let mut changed = true;
        if let Ok(mut guard) = self.entry.write() {
            if let Some(previous) = guard.as_ref()
                && previous.partitions == next.partitions
                && previous.jobs == next.jobs
                && previous.error == next.error
                && previous.active_jobs == next.active_jobs
            {
                changed = false;
            }
            *guard = Some(next.clone());
        }
        if changed {
            self.rv.fetch_add(1, Ordering::AcqRel);
        }
        next
    }
}

/// First-class Slurm HPC cluster bridge owned by `kiln-fleet` `Service`.
#[derive(Debug)]
pub struct SlurmClusterBridge {
    config: Option<SlurmFleetConfig>,
    runner: Arc<dyn SlurmCommandRunner>,
    cache: SlurmCache,
    tracked_jobs: Mutex<BTreeMap<String, TrackedSlurmJob>>,
    submit_seq: AtomicU64,
}

impl SlurmClusterBridge {
    /// Construct a bridge using the production bounded subprocess runner.
    #[must_use]
    pub fn new(config: Option<SlurmFleetConfig>) -> Self {
        Self::with_runner(config, Arc::new(BoundedSlurmRunner))
    }

    /// Construct a bridge with an explicit injectable [`SlurmCommandRunner`].
    #[must_use]
    pub fn with_runner(
        config: Option<SlurmFleetConfig>,
        runner: Arc<dyn SlurmCommandRunner>,
    ) -> Self {
        Self {
            config,
            runner,
            cache: SlurmCache::default(),
            tracked_jobs: Mutex::new(BTreeMap::new()),
            submit_seq: AtomicU64::new(1),
        }
    }

    /// Override the single-flight status cache TTL (useful in tests).
    #[must_use]
    pub fn with_cache_ttl(mut self, ttl_ms: u64) -> Self {
        self.cache = SlurmCache::new(ttl_ms);
        self
    }

    /// Whether Slurm is both configured and enabled.
    #[must_use]
    pub fn is_enabled(&self) -> bool {
        self.config.as_ref().is_some_and(|cfg| cfg.enabled)
    }

    /// Static Slurm configuration, when present.
    #[must_use]
    pub const fn config(&self) -> Option<&SlurmFleetConfig> {
        self.config.as_ref()
    }

    /// Monotonic cache revision for `ETag` construction.
    #[must_use]
    pub fn cache_rv(&self) -> u64 {
        self.cache.rv()
    }

    /// Invalidate cached cluster state.
    pub fn invalidate_cache(&self) {
        self.cache.invalidate();
    }

    fn require_enabled(&self) -> Result<&SlurmFleetConfig, SlurmError> {
        match &self.config {
            Some(cfg) if cfg.enabled => Ok(cfg),
            Some(_) => Err(SlurmError::NotConfigured {
                message: "slurm cluster integration is configured but disabled".to_owned(),
            }),
            None => Err(SlurmError::NotConfigured {
                message: "slurm cluster integration is not configured".to_owned(),
            }),
        }
    }

    /// Query cached or live cluster capacity, partitions, and active jobs.
    ///
    /// Never fails with a hard error when unconfigured or disabled: returns a
    /// structured `SlurmClusterStatusDto` with `configured` / `enabled` flags.
    #[must_use]
    pub fn status(&self, now_ms: u64) -> SlurmClusterStatusDto {
        let Some(cfg) = &self.config else {
            return SlurmClusterStatusDto {
                configured: false,
                enabled: false,
                ..SlurmClusterStatusDto::default()
            };
        };
        if !cfg.enabled {
            return SlurmClusterStatusDto {
                configured: true,
                enabled: false,
                cluster: Some(cfg.cluster.clone()),
                default_partition: Some(cfg.default_partition.clone()),
                allowed_partitions: cfg.allowed_partitions.clone(),
                active_jobs: 0,
                max_in_flight: cfg.max_in_flight,
                cached_at_ms: now_ms,
                partitions: Vec::new(),
                jobs: Vec::new(),
                error: None,
            };
        }
        self.cache
            .get_or_fetch(now_ms, || self.fetch_status(cfg, now_ms))
    }

    fn fetch_status(&self, cfg: &SlurmFleetConfig, now_ms: u64) -> SlurmClusterStatusDto {
        let mut errors = Vec::new();
        let sinfo_args = vec![
            "--noheader".to_owned(),
            "-o".to_owned(),
            SINFO_FORMAT.to_owned(),
        ];
        let partitions = match self
            .runner
            .run(&cfg.sinfo, &sinfo_args, &cfg.work_dir, None)
        {
            Ok(out) if out.succeeded() => parse_sinfo_partitions(&out.stdout),
            Ok(out) => {
                errors.push(format!(
                    "sinfo exited with {:?}: {}",
                    out.exit_code,
                    first_line_sanitized(&out.stderr)
                ));
                Vec::new()
            }
            Err(err) => {
                errors.push(format!("sinfo failed: {err}"));
                Vec::new()
            }
        };

        let squeue_args = vec![
            "--noheader".to_owned(),
            "-o".to_owned(),
            SQUEUE_FORMAT.to_owned(),
        ];
        let mut jobs = match self
            .runner
            .run(&cfg.squeue, &squeue_args, &cfg.work_dir, None)
        {
            Ok(out) if out.succeeded() => parse_squeue_jobs(&out.stdout),
            Ok(out) => {
                errors.push(format!(
                    "squeue exited with {:?}: {}",
                    out.exit_code,
                    first_line_sanitized(&out.stderr)
                ));
                Vec::new()
            }
            Err(err) => {
                errors.push(format!("squeue failed: {err}"));
                Vec::new()
            }
        };

        // Enrich observed squeue entries with tracked Kiln correlation/tenant/work metadata.
        if let Ok(tracked) = self.tracked_jobs.lock() {
            for job in &mut jobs {
                if let Some(meta) = tracked
                    .values()
                    .find(|entry| entry.external_ref == job.external_ref)
                {
                    job.correlation_id = meta.correlation_id.clone();
                    if job.tenant.is_none() {
                        job.tenant = meta.tenant.clone();
                    }
                    if job.work_id.is_none() {
                        job.work_id = meta.work_id.clone();
                    }
                    if job.gpus == 0 && meta.gpus > 0 {
                        job.gpus = meta.gpus;
                    }
                    if job.memory_mb == 0 {
                        job.memory_mb = meta.memory_mb;
                    }
                    if job.cpus == 0 {
                        job.cpus = meta.cpus;
                    }
                }
            }
        }

        let active_jobs = jobs.len();
        SlurmClusterStatusDto {
            configured: true,
            enabled: true,
            cluster: Some(cfg.cluster.clone()),
            default_partition: Some(cfg.default_partition.clone()),
            allowed_partitions: cfg.allowed_partitions.clone(),
            active_jobs,
            max_in_flight: cfg.max_in_flight,
            cached_at_ms: now_ms,
            partitions,
            jobs,
            error: if errors.is_empty() {
                None
            } else {
                Some(errors.join("; "))
            },
        }
    }

    /// Validate bounds and submit one bounded Slurm batch job via `sbatch --parsable`.
    ///
    /// # Errors
    /// Returns [`SlurmError::NotConfigured`] if Slurm is absent/disabled,
    /// [`SlurmError::InvalidInput`] on resource/command validation failures,
    /// [`SlurmError::Conflict`] if `max_in_flight` is reached, or
    /// [`SlurmError::Unavailable`] if `sbatch` fails.
    pub fn submit_job(
        &self,
        req: &SlurmSubmitRequest,
        actor: &str,
        now_ms: u64,
    ) -> Result<SlurmJobSummaryDto, SlurmError> {
        let cfg = self.require_enabled()?;
        validate_submit_request(cfg, req)?;

        let current_status = self.status(now_ms);
        if current_status.active_jobs >= cfg.max_in_flight {
            return Err(SlurmError::Conflict {
                code: "slurm_max_in_flight",
                message: format!(
                    "slurm cluster '{}' already has {} active jobs (limit {})",
                    cfg.cluster, current_status.active_jobs, cfg.max_in_flight
                ),
            });
        }

        let seq = self.submit_seq.fetch_add(1, Ordering::Relaxed);
        let correlation_id = deterministic_submit_correlation_id(cfg, req, actor, now_ms, seq);
        let short_id = correlation_id.get(..12).unwrap_or("000000000000");
        let job_name = req
            .job_label
            .clone()
            .unwrap_or_else(|| format!("kiln-{short_id}"));
        let stdout_path = cfg.work_dir.join(format!("kiln-{correlation_id}.out"));
        let stderr_path = cfg.work_dir.join(format!("kiln-{correlation_id}.err"));

        let args = build_sbatch_args(
            cfg,
            req,
            &job_name,
            &stdout_path,
            &stderr_path,
            &correlation_id,
        )?;

        let script = build_batch_script(&req.command);
        let output = self
            .runner
            .run(&cfg.sbatch, &args, &cfg.work_dir, Some(script.as_bytes()))
            .map_err(|err| SlurmError::Unavailable {
                code: "slurm_sbatch_failed",
                message: format!("sbatch execution failed: {err}"),
            })?;
        if !output.succeeded() {
            return Err(SlurmError::Unavailable {
                code: "slurm_sbatch_rejected",
                message: format!(
                    "sbatch exited with {:?}: {}",
                    output.exit_code,
                    first_line_sanitized(&output.stderr)
                ),
            });
        }

        let job_id = parse_sbatch_parsable_job_id(&output.stdout).ok_or_else(|| {
            SlurmError::Unavailable {
                code: "slurm_sbatch_malformed",
                message: format!(
                    "sbatch returned an unexpected job id: {}",
                    first_line_sanitized(&output.stdout)
                ),
            }
        })?;
        let external_ref = format!("slurm:{job_id}");
        let canonical_repo = req
            .repository
            .as_deref()
            .and_then(|raw| validate_repo_name(raw).ok());
        let working_dir = req.working_dir.as_deref().map(PathBuf::from);

        let tracked = TrackedSlurmJob {
            correlation_id: correlation_id.clone(),
            job_id,
            external_ref: external_ref.clone(),
            name: job_name,
            partition: req.partition.clone(),
            cpus: req.cpus,
            memory_mb: req.memory_mb,
            gpus: req.gpus,
            time_limit_minutes: req.time_limit_minutes,
            tenant: req.tenant.as_ref().map(|t| t.as_str().to_owned()),
            work_id: req.work_id.as_ref().map(|w| w.as_str().to_owned()),
            depends_on_job_ids: req.depends_on_job_ids.clone(),
            working_dir: working_dir.clone(),
            repository: canonical_repo.clone(),
            change_id: req.change_id.clone(),
            submitted_by: actor.to_owned(),
            submitted_ms: now_ms,
            stdout_path,
            stderr_path,
            cancelled: false,
        };
        let summary = tracked.to_summary();
        self.record_tracked_job(tracked);
        self.cache.invalidate();

        log::info(
            "slurm.job_submitted",
            json!({
                "actor": actor,
                "cluster": cfg.cluster,
                "correlation_id": correlation_id,
                "external_ref": external_ref,
                "partition": req.partition,
                "cpus": req.cpus,
                "memory_mb": req.memory_mb,
                "gpus": req.gpus,
                "depends_on_job_ids": req.depends_on_job_ids,
                "working_dir": req.working_dir,
                "repository": canonical_repo,
                "change_id": req.change_id,
            }),
        );
        Ok(summary)
    }

    /// Cancel a Slurm job by Kiln BLAKE3 `correlation_id` or numeric Slurm job ID.
    ///
    /// # Errors
    /// Returns [`SlurmError::NotConfigured`], [`SlurmError::InvalidInput`],
    /// [`SlurmError::NotFound`], or [`SlurmError::Unavailable`].
    pub fn cancel_job(
        &self,
        id_or_correlation: &str,
        reason: Option<&str>,
        actor: &str,
    ) -> Result<SlurmJobSummaryDto, SlurmError> {
        let cfg = self.require_enabled()?;
        if let Some(reason_text) = reason
            && (reason_text.len() > MAX_SLURM_CANCEL_REASON_BYTES
                || reason_text.chars().any(char::is_control))
        {
            return Err(SlurmError::InvalidInput {
                code: "slurm_cancel_reason_invalid",
                message: format!(
                    "cancel reason must be at most {MAX_SLURM_CANCEL_REASON_BYTES} bytes without control characters"
                ),
            });
        }

        let normalized = id_or_correlation.trim();
        if normalized.is_empty() {
            return Err(SlurmError::InvalidInput {
                code: "slurm_job_id_invalid",
                message: "slurm job identifier must not be empty".to_owned(),
            });
        }

        let matched_tracked = self.find_tracked_job(normalized);
        let (job_id, mut summary) = if let Some(tracked) = matched_tracked {
            (tracked.job_id.clone(), tracked.to_summary())
        } else if let Some(numeric) = extract_numeric_job_id(normalized) {
            let summary = SlurmJobSummaryDto {
                correlation_id: deterministic_observed_correlation_id(numeric),
                external_ref: format!("slurm:{numeric}"),
                name: format!("slurm-{numeric}"),
                partition: cfg.default_partition.clone(),
                state: "CANCELLED".to_owned(),
                phase: "cancelled".to_owned(),
                cpus: 0,
                memory_mb: 0,
                gpus: 0,
                tenant: None,
                work_id: None,
                elapsed_secs: None,
                time_limit_minutes: None,
                node_list: None,
                exit_code: None,
            };
            (numeric.to_owned(), summary)
        } else {
            return Err(SlurmError::NotFound {
                message: format!("no tracked or numeric slurm job matches `{normalized}`"),
            });
        };

        let args = vec![job_id.clone()];
        let output = self
            .runner
            .run(&cfg.scancel, &args, &cfg.work_dir, None)
            .map_err(|err| SlurmError::Unavailable {
                code: "slurm_scancel_failed",
                message: format!("scancel execution failed: {err}"),
            })?;
        if !output.succeeded() {
            return Err(SlurmError::Unavailable {
                code: "slurm_scancel_rejected",
                message: format!(
                    "scancel exited with {:?}: {}",
                    output.exit_code,
                    first_line_sanitized(&output.stderr)
                ),
            });
        }

        if let Ok(mut guard) = self.tracked_jobs.lock()
            && let Some(entry) = guard.get_mut(&summary.correlation_id)
        {
            entry.cancelled = true;
        }
        summary.state = "CANCELLED".to_owned();
        summary.phase = "cancelled".to_owned();
        self.cache.invalidate();

        log::info(
            "slurm.job_cancelled",
            json!({
                "actor": actor,
                "cluster": cfg.cluster,
                "correlation_id": summary.correlation_id,
                "external_ref": summary.external_ref,
                "reason": reason,
            }),
        );
        Ok(summary)
    }

    /// Inspect one Slurm job by Kiln `correlation_id` or numeric Slurm job ID,
    /// returning bounded `stdout_tail` / `stderr_tail` (`<= 16 KiB`) when log
    /// files exist strictly under `cfg.work_dir`.
    ///
    /// # Errors
    /// Returns [`SlurmError::NotConfigured`], [`SlurmError::InvalidInput`],
    /// or [`SlurmError::NotFound`].
    pub fn job_detail(
        &self,
        id_or_correlation: &str,
        now_ms: u64,
    ) -> Result<SlurmJobDetailDto, SlurmError> {
        let cfg = self.require_enabled()?;
        let normalized = validate_slurm_job_lookup_id(id_or_correlation)?;
        let tracked = self.find_tracked_job(normalized);
        let status = self.status(now_ms);
        let live_job = status.jobs.into_iter().find(|job| {
            job.correlation_id == normalized
                || job.external_ref == normalized
                || job.external_ref.strip_prefix("slurm:") == Some(normalized)
        });

        let job = match (live_job, &tracked) {
            (Some(live), _) => live,
            (None, Some(meta)) => meta.to_summary(),
            (None, None) => {
                return Err(SlurmError::NotFound {
                    message: format!("slurm job `{normalized}` was not found"),
                });
            }
        };

        let (stdout_tail, stderr_tail) = match tracked {
            Some(meta) => (
                read_bounded_tail_under(&cfg.work_dir, &meta.stdout_path, SLURM_LOG_TAIL_MAX_BYTES),
                read_bounded_tail_under(&cfg.work_dir, &meta.stderr_path, SLURM_LOG_TAIL_MAX_BYTES),
            ),
            None if is_blake3_hex_id(&job.correlation_id) => {
                let stdout_path = cfg
                    .work_dir
                    .join(format!("kiln-{}.out", job.correlation_id));
                let stderr_path = cfg
                    .work_dir
                    .join(format!("kiln-{}.err", job.correlation_id));
                (
                    read_bounded_tail_under(&cfg.work_dir, &stdout_path, SLURM_LOG_TAIL_MAX_BYTES),
                    read_bounded_tail_under(&cfg.work_dir, &stderr_path, SLURM_LOG_TAIL_MAX_BYTES),
                )
            }
            None => (None, None),
        };

        Ok(SlurmJobDetailDto {
            job,
            stdout_tail,
            stderr_tail,
        })
    }

    fn record_tracked_job(&self, job: TrackedSlurmJob) {
        if let Ok(mut guard) = self.tracked_jobs.lock() {
            if guard.len() >= MAX_TRACKED_SLURM_JOBS
                && !guard.contains_key(&job.correlation_id)
                && let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, entry)| entry.submitted_ms)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
            guard.insert(job.correlation_id.clone(), job);
        }
    }

    /// Look up tracked job metadata by Kiln `correlation_id`, `slurm:<id>`, or numeric job ID.
    #[must_use]
    pub fn tracked_job(&self, id_or_correlation: &str) -> Option<TrackedSlurmJob> {
        self.find_tracked_job(id_or_correlation)
    }

    fn find_tracked_job(&self, id_or_correlation: &str) -> Option<TrackedSlurmJob> {
        let stripped = id_or_correlation
            .strip_prefix("slurm:")
            .unwrap_or(id_or_correlation);
        let guard = self.tracked_jobs.lock().ok()?;
        if let Some(exact) = guard.get(id_or_correlation) {
            return Some(exact.clone());
        }
        guard
            .values()
            .find(|entry| entry.job_id == stripped || entry.external_ref == id_or_correlation)
            .cloned()
    }
}

/// Pure parser for `sinfo --noheader -o "%P|%a|%F|%C|%l|%G"`.
#[must_use]
pub fn parse_sinfo_partitions(stdout: &str) -> Vec<SlurmPartitionDto> {
    let mut merged: BTreeMap<String, SlurmPartitionDto> = BTreeMap::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 6 {
            continue;
        }
        let name = parts
            .first()
            .map(|s| s.trim().trim_end_matches('*'))
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let state = parts
            .get(1)
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default();
        let (nodes_allocated, nodes_idle, _, nodes_total) =
            parse_quad_u32(parts.get(2).copied().unwrap_or_default());
        let (_, cpus_idle, _, cpus_total) =
            parse_quad_u32(parts.get(3).copied().unwrap_or_default());
        let max_time_minutes = parse_slurm_time_minutes(parts.get(4).copied().unwrap_or_default());
        let gpus_per_node = parse_gres_gpu_count(parts.get(5).copied().unwrap_or_default());
        let gpus_idle = gpus_per_node.saturating_mul(nodes_idle);
        let gpus_total = gpus_per_node.saturating_mul(nodes_total);

        if let Some(existing) = merged.get_mut(name) {
            if existing.state != "up" && state == "up" {
                existing.state = state;
            }
            existing.nodes_idle = existing.nodes_idle.saturating_add(nodes_idle);
            existing.nodes_allocated = existing.nodes_allocated.saturating_add(nodes_allocated);
            existing.nodes_total = existing.nodes_total.saturating_add(nodes_total);
            existing.cpus_idle = existing.cpus_idle.saturating_add(cpus_idle);
            existing.cpus_total = existing.cpus_total.saturating_add(cpus_total);
            existing.gpus_idle = existing.gpus_idle.saturating_add(gpus_idle);
            existing.gpus_total = existing.gpus_total.saturating_add(gpus_total);
            if existing.max_time_minutes.is_none() {
                existing.max_time_minutes = max_time_minutes;
            }
        } else {
            merged.insert(
                name.to_owned(),
                SlurmPartitionDto {
                    name: name.to_owned(),
                    state,
                    nodes_idle,
                    nodes_allocated,
                    nodes_total,
                    cpus_idle,
                    cpus_total,
                    gpus_idle,
                    gpus_total,
                    max_time_minutes,
                },
            );
        }
    }
    merged.into_values().collect()
}

/// Pure parser for `squeue --noheader -o "%i|%j|%P|%T|%C|%m|%b|%M|%l|%N"`.
///
/// Preserves a deterministic BLAKE3 `correlation_id` as primary Kiln identity
/// and stores Slurm's native job ID as `external_ref = "slurm:<job_id>"`.
#[must_use]
pub fn parse_squeue_jobs(stdout: &str) -> Vec<SlurmJobSummaryDto> {
    let mut jobs = Vec::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 5 {
            continue;
        }
        let job_id = parts.first().map(|s| s.trim()).unwrap_or_default();
        if job_id.is_empty() {
            continue;
        }
        let name = parts
            .get(1)
            .map(|s| s.trim())
            .unwrap_or_default()
            .to_owned();
        let partition = parts
            .get(2)
            .map(|s| s.trim())
            .unwrap_or_default()
            .to_owned();
        let state = parts
            .get(3)
            .map(|s| s.trim())
            .unwrap_or_default()
            .to_owned();
        let phase = slurm_state_to_phase(&state).to_owned();
        let cpus = parts
            .get(4)
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let memory_mb = parse_slurm_memory_mb(parts.get(5).copied().unwrap_or_default());
        let gpus = parse_gres_gpu_count(parts.get(6).copied().unwrap_or_default());
        let elapsed_secs = parse_slurm_duration_secs(parts.get(7).copied().unwrap_or_default());
        let time_limit_minutes =
            parse_slurm_time_minutes(parts.get(8).copied().unwrap_or_default());
        let node_list = parts
            .get(9)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "(null)" && *s != "N/A")
            .map(str::to_owned);

        jobs.push(SlurmJobSummaryDto {
            correlation_id: deterministic_observed_correlation_id(job_id),
            external_ref: format!("slurm:{job_id}"),
            name,
            partition,
            state,
            phase,
            cpus,
            memory_mb,
            gpus,
            tenant: None,
            work_id: None,
            elapsed_secs,
            time_limit_minutes,
            node_list,
            exit_code: None,
        });
    }
    jobs
}

/// Deterministic BLAKE3 correlation identity for an observed external Slurm job ID.
#[must_use]
pub fn deterministic_observed_correlation_id(job_id: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.slurm.job.v1\0");
    hasher.update(job_id.as_bytes());
    hasher.finalize().to_hex().to_string()
}

/// Normalize a Slurm job state string to a canonical Kiln execution phase.
#[must_use]
pub fn slurm_state_to_phase(state: &str) -> &'static str {
    let base = state.split_whitespace().next().unwrap_or_default();
    match base {
        "PENDING" | "CONFIGURING" | "REQUEUED" | "RESIZING" => "queued",
        "RUNNING" | "COMPLETING" | "STAGE_OUT" => "running",
        "COMPLETED" => "succeeded",
        "CANCELLED" | "CANCELLED+" | "PREEMPTED" => "cancelled",
        "FAILED" | "TIMEOUT" | "NODE_FAIL" | "OUT_OF_MEMORY" | "BOOT_FAIL" | "DEADLINE" => "failed",
        _ => "unknown",
    }
}

/// Parse a Slurm `A/I/O/T` counter quadruple (e.g. `1/3/0/4`).
fn parse_quad_u32(raw: &str) -> (u32, u32, u32, u32) {
    let mut iter = raw
        .trim()
        .split('/')
        .map(|s| s.trim().parse::<u32>().unwrap_or(0));
    let a = iter.next().unwrap_or(0);
    let i = iter.next().unwrap_or(0);
    let o = iter.next().unwrap_or(0);
    let t = iter.next().unwrap_or(0);
    (a, i, o, t)
}

/// Parse a Slurm GRES specification (e.g. `gpu:4`, `gpu:a100:8(S:0-1)`, `gres/gpu:2`)
/// into total GPU count per node/job.
#[must_use]
pub fn parse_gres_gpu_count(raw: &str) -> u32 {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "(null)" || trimmed.eq_ignore_ascii_case("n/a") {
        return 0;
    }
    let mut total: u32 = 0;
    for entry in trimmed.split(',') {
        let token = entry.trim();
        let before_paren = token.split('(').next().unwrap_or(token).trim();
        let normalized = before_paren.strip_prefix("gres/").unwrap_or(before_paren);
        let parts: Vec<&str> = normalized.split(':').collect();
        if let Some(first) = parts.first()
            && first.eq_ignore_ascii_case("gpu")
            && let Some(last) = parts.last()
            && parts.len() >= 2
            && let Ok(count) = last.parse::<u32>()
        {
            total = total.saturating_add(count);
        }
    }
    total
}

/// Parse Slurm time limit (`infinite`, `D-HH:MM:SS`, `HH:MM:SS`, `MM:SS`, `MM`)
/// into minutes. Returns `None` for `infinite` / `UNLIMITED` / `NOT_SET`.
#[must_use]
pub fn parse_slurm_time_minutes(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("infinite")
        || trimmed.eq_ignore_ascii_case("unlimited")
        || trimmed.eq_ignore_ascii_case("not_set")
        || trimmed == "N/A"
    {
        return None;
    }
    let (days, rest) = match trimmed.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, trimmed),
    };
    let nums: Vec<u64> = rest
        .split(':')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    let minutes: u64 = match nums.as_slice() {
        [mm] => days.saturating_mul(1_440).saturating_add(*mm),
        [mm, ss] => {
            if days > 0 {
                // D-HH:MM format
                days.saturating_mul(1_440)
                    .saturating_add(mm.saturating_mul(60))
                    .saturating_add(*ss)
            } else {
                // MM:SS format
                mm.saturating_add(u64::from(*ss > 0 && *mm == 0))
            }
        }
        [hh, mm, ss] => days
            .saturating_mul(1_440)
            .saturating_add(hh.saturating_mul(60))
            .saturating_add(*mm)
            .saturating_add(u64::from(*ss > 0 && days == 0 && *hh == 0 && *mm == 0)),
        _ => return None,
    };
    u32::try_from(minutes).ok()
}

/// Parse Slurm elapsed duration (`D-HH:MM:SS`, `HH:MM:SS`, `MM:SS`) into seconds.
#[must_use]
pub fn parse_slurm_duration_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "N/A" || trimmed == "INVALID" {
        return None;
    }
    let (days, rest) = match trimmed.split_once('-') {
        Some((d, r)) => (d.parse::<u64>().ok()?, r),
        None => (0, trimmed),
    };
    let nums: Vec<u64> = rest
        .split(':')
        .map(str::parse::<u64>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    match nums.as_slice() {
        [mm, ss] => Some(
            days.saturating_mul(86_400)
                .saturating_add(mm.saturating_mul(60))
                .saturating_add(*ss),
        ),
        [hh, mm, ss] => Some(
            days.saturating_mul(86_400)
                .saturating_add(hh.saturating_mul(3_600))
                .saturating_add(mm.saturating_mul(60))
                .saturating_add(*ss),
        ),
        _ => None,
    }
}

/// Parse Slurm memory string (`32768M`, `32G`, `4000Mc`, `1T`, `4096`) into MiB.
#[must_use]
pub fn parse_slurm_memory_mb(raw: &str) -> u64 {
    let trimmed = raw.trim().trim_end_matches(['c', 'n', 'C', 'N']);
    if trimmed.is_empty() || trimmed == "N/A" || trimmed == "(null)" {
        return 0;
    }
    let (digits, multiplier_kb, divide_by_1024) = match trimmed.as_bytes().last() {
        Some(b'K' | b'k') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_u64,
            true,
        ),
        Some(b'M' | b'm') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_u64,
            false,
        ),
        Some(b'G' | b'g') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_024_u64,
            false,
        ),
        Some(b'T' | b't') => (
            trimmed.get(..trimmed.len().saturating_sub(1)).unwrap_or(""),
            1_024 * 1_024,
            false,
        ),
        _ => (trimmed, 1_u64, false),
    };
    let Ok(value) = digits.parse::<u64>() else {
        return 0;
    };
    if divide_by_1024 {
        value / 1_024
    } else {
        value.saturating_mul(multiplier_kb)
    }
}

/// Pure validation of a [`SlurmSubmitRequest`] against cluster resource limits,
/// dependency bounds (`<= MAX_SLURM_DEPENDS_ON_JOBS` ASCII-digit job IDs),
/// working-directory hygiene, and optional repository/change identifiers.
///
/// # Errors
/// Returns [`SlurmError::InvalidInput`] on the first violated bound.
pub fn validate_submit_request(
    cfg: &SlurmFleetConfig,
    req: &SlurmSubmitRequest,
) -> Result<(), SlurmError> {
    if !cfg
        .allowed_partitions
        .iter()
        .any(|allowed| allowed == &req.partition)
    {
        return Err(SlurmError::InvalidInput {
            code: "slurm_partition_denied",
            message: format!("partition {:?} is not in allowed_partitions", req.partition),
        });
    }
    if req.cpus == 0 || req.cpus > cfg.max_cpus {
        return Err(SlurmError::InvalidInput {
            code: "slurm_cpus_invalid",
            message: format!("cpus must lie within 1..={}", cfg.max_cpus),
        });
    }
    if req.memory_mb < MIN_SLURM_MEMORY_MB || req.memory_mb > cfg.max_memory_mb {
        return Err(SlurmError::InvalidInput {
            code: "slurm_memory_invalid",
            message: format!(
                "memory_mb must lie within {MIN_SLURM_MEMORY_MB}..={}",
                cfg.max_memory_mb
            ),
        });
    }
    if req.gpus > cfg.max_gpus {
        return Err(SlurmError::InvalidInput {
            code: "slurm_gpus_invalid",
            message: format!("gpus must lie within 0..={}", cfg.max_gpus),
        });
    }
    if req.time_limit_minutes == 0 || req.time_limit_minutes > cfg.max_time_limit_minutes {
        return Err(SlurmError::InvalidInput {
            code: "slurm_time_limit_invalid",
            message: format!(
                "time_limit_minutes must lie within 1..={}",
                cfg.max_time_limit_minutes
            ),
        });
    }
    if req.command.is_empty() || req.command.len() > MAX_SLURM_COMMAND_ARGS {
        return Err(SlurmError::InvalidInput {
            code: "slurm_command_invalid",
            message: format!("command must have 1..={MAX_SLURM_COMMAND_ARGS} arguments"),
        });
    }
    for arg in &req.command {
        if arg.is_empty() || arg.len() > MAX_SLURM_ARG_BYTES || arg.chars().any(char::is_control) {
            return Err(SlurmError::InvalidInput {
                code: "slurm_command_invalid",
                message:
                    "command arguments must be non-empty, bounded, and free of control characters"
                        .to_owned(),
            });
        }
    }
    if let Some(label) = &req.job_label {
        let valid = !label.is_empty()
            && label.len() <= MAX_SLURM_JOB_LABEL_BYTES
            && label
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        if !valid {
            return Err(SlurmError::InvalidInput {
                code: "slurm_job_label_invalid",
                message: "job_label must match [A-Za-z0-9][A-Za-z0-9._-]{0,63}".to_owned(),
            });
        }
    }
    if req.depends_on_job_ids.len() > MAX_SLURM_DEPENDS_ON_JOBS {
        return Err(SlurmError::InvalidInput {
            code: "slurm_dependency_invalid",
            message: format!(
                "depends_on_job_ids must contain at most {MAX_SLURM_DEPENDS_ON_JOBS} job IDs"
            ),
        });
    }
    for dep_id in &req.depends_on_job_ids {
        if dep_id.is_empty()
            || dep_id.len() > MAX_SLURM_JOB_ID_BYTES
            || !dep_id.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(SlurmError::InvalidInput {
                code: "slurm_dependency_invalid",
                message: format!(
                    "depends_on_job_ids entry {dep_id:?} must be 1..={MAX_SLURM_JOB_ID_BYTES} ASCII digits"
                ),
            });
        }
    }
    if let Some(dir) = &req.working_dir {
        let path = Path::new(dir);
        let has_parent_dir = path
            .components()
            .any(|component| matches!(component, Component::ParentDir));
        if dir.is_empty()
            || dir.len() > MAX_PATH_BYTES
            || !path.is_absolute()
            || has_parent_dir
            || dir.chars().any(char::is_control)
        {
            return Err(SlurmError::InvalidInput {
                code: "slurm_working_dir_invalid",
                message: "working_dir must be a clean absolute path without `..` or control chars"
                    .to_owned(),
            });
        }
    }
    if let Some(repo) = &req.repository
        && let Err(msg) = validate_repo_name(repo)
    {
        return Err(SlurmError::InvalidInput {
            code: "slurm_repository_invalid",
            message: msg,
        });
    }
    if let Some(change_id) = &req.change_id
        && let Err(msg) = validate_change_id(change_id)
    {
        return Err(SlurmError::InvalidInput {
            code: "slurm_change_id_invalid",
            message: msg,
        });
    }
    Ok(())
}

/// Pure builder for `sbatch` CLI arguments, enforcing [`validate_submit_request`]
/// before emitting `--dependency=afterok:...` and `--chdir=...`.
///
/// # Errors
/// Returns [`SlurmError::InvalidInput`] if any request field violates bounds.
pub fn build_sbatch_args(
    cfg: &SlurmFleetConfig,
    req: &SlurmSubmitRequest,
    job_name: &str,
    stdout_path: &Path,
    stderr_path: &Path,
    correlation_id: &str,
) -> Result<Vec<String>, SlurmError> {
    validate_submit_request(cfg, req)?;
    let mut args = vec![
        "--parsable".to_owned(),
        "--job-name".to_owned(),
        job_name.to_owned(),
        "--partition".to_owned(),
        req.partition.clone(),
        "--cpus-per-task".to_owned(),
        req.cpus.to_string(),
        "--mem".to_owned(),
        format!("{}M", req.memory_mb),
        "--time".to_owned(),
        format_slurm_minutes(req.time_limit_minutes),
        "--output".to_owned(),
        stdout_path.to_string_lossy().into_owned(),
        "--error".to_owned(),
        stderr_path.to_string_lossy().into_owned(),
        "--comment".to_owned(),
        format!("kiln:{correlation_id}"),
    ];
    if req.gpus > 0 {
        let prefix = cfg.gres_gpu_prefix.as_deref().unwrap_or("gpu");
        args.push(format!("--gres={prefix}:{}", req.gpus));
    }
    if let Some(account) = &cfg.account {
        args.push("--account".to_owned());
        args.push(account.clone());
    }
    if let Some(qos) = &cfg.qos {
        args.push("--qos".to_owned());
        args.push(qos.clone());
    }
    if !req.depends_on_job_ids.is_empty() {
        args.push(format!(
            "--dependency=afterok:{}",
            req.depends_on_job_ids.join(":")
        ));
    }
    if let Some(working_dir) = &req.working_dir {
        args.push(format!("--chdir={working_dir}"));
    }
    Ok(args)
}

fn deterministic_submit_correlation_id(
    cfg: &SlurmFleetConfig,
    req: &SlurmSubmitRequest,
    actor: &str,
    now_ms: u64,
    seq: u64,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.slurm.submit.v1\0");
    hasher.update(cfg.cluster.as_bytes());
    hasher.update(b"\0");
    hasher.update(req.partition.as_bytes());
    hasher.update(b"\0");
    hasher.update(actor.as_bytes());
    hasher.update(&now_ms.to_be_bytes());
    hasher.update(&seq.to_be_bytes());
    hasher.update(&req.cpus.to_be_bytes());
    hasher.update(&req.memory_mb.to_be_bytes());
    hasher.update(&req.gpus.to_be_bytes());
    hasher.update(&req.time_limit_minutes.to_be_bytes());
    if let Some(work_id) = &req.work_id {
        hasher.update(work_id.as_str().as_bytes());
    }
    hasher.update(b"\0");
    if let Some(tenant) = &req.tenant {
        hasher.update(tenant.as_str().as_bytes());
    }
    hasher.update(b"\0");
    if let Some(label) = &req.job_label {
        hasher.update(label.as_bytes());
    }
    for dep in &req.depends_on_job_ids {
        hasher.update(b"\0dep:");
        hasher.update(dep.as_bytes());
    }
    if let Some(dir) = &req.working_dir {
        hasher.update(b"\0chdir:");
        hasher.update(dir.as_bytes());
    }
    if let Some(repo) = &req.repository {
        hasher.update(b"\0repo:");
        hasher.update(repo.to_ascii_lowercase().as_bytes());
    }
    if let Some(change_id) = &req.change_id {
        hasher.update(b"\0change:");
        hasher.update(change_id.as_bytes());
    }
    for arg in &req.command {
        hasher.update(b"\0");
        hasher.update(arg.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn format_slurm_minutes(minutes: u32) -> String {
    let days = minutes / 1_440;
    let rem = minutes % 1_440;
    let hours = rem / 60;
    let mins = rem % 60;
    if days > 0 {
        format!("{days}-{hours:02}:{mins:02}:00")
    } else {
        format!("{hours:02}:{mins:02}:00")
    }
}

fn build_batch_script(command: &[String]) -> String {
    let quoted: Vec<String> = command.iter().map(|arg| posix_quote(arg)).collect();
    format!("#!/bin/sh\nset -eu\nexec {}\n", quoted.join(" "))
}

fn posix_quote(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len().saturating_add(2));
    out.push('\'');
    for ch in arg.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn parse_sbatch_parsable_job_id(stdout: &str) -> Option<String> {
    let first_line = stdout.lines().find(|line| !line.trim().is_empty())?.trim();
    let id = first_line.split(';').next()?.trim();
    extract_numeric_job_id(id).map(str::to_owned)
}

const MAX_SLURM_LOOKUP_ID_BYTES: usize = 128;

fn validate_slurm_job_lookup_id(raw: &str) -> Result<&str, SlurmError> {
    if raw.chars().any(char::is_control) {
        return Err(SlurmError::InvalidInput {
            code: "slurm_job_id_invalid",
            message: "slurm job identifier must not contain control characters".to_owned(),
        });
    }
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_SLURM_LOOKUP_ID_BYTES
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        return Err(SlurmError::InvalidInput {
            code: "slurm_job_id_invalid",
            message: "slurm job identifier must be non-empty bounded text without path separators or control characters".to_owned(),
        });
    }
    Ok(trimmed)
}

fn is_blake3_hex_id(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn extract_numeric_job_id(raw: &str) -> Option<&str> {
    let candidate = raw.strip_prefix("slurm:").unwrap_or(raw).trim();
    if !candidate.is_empty()
        && candidate.len() <= MAX_SLURM_JOB_ID_BYTES
        && candidate.bytes().all(|b| b.is_ascii_digit())
    {
        Some(candidate)
    } else {
        None
    }
}

fn first_line_sanitized(raw: &str) -> String {
    raw.lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(240)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn read_bounded_tail_under(work_dir: &Path, path: &Path, max_bytes: usize) -> Option<String> {
    if path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return None;
    }
    if path.parent() != Some(work_dir) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let len = meta.len();
    let max_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    if len > max_u64 {
        let start = len.saturating_sub(max_u64);
        file.seek(SeekFrom::Start(start)).ok()?;
    }
    let mut buf = Vec::new();
    file.take(max_u64).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    #[derive(Debug)]
    struct MockRunner {
        sinfo_stdout: String,
        squeue_stdout: String,
        sbatch_stdout: String,
        sinfo_calls: AtomicUsize,
        squeue_calls: AtomicUsize,
        sbatch_args: Mutex<Vec<Vec<String>>>,
        scancel_args: Mutex<Vec<Vec<String>>>,
    }

    impl MockRunner {
        fn new(sinfo: &str, squeue: &str, sbatch: &str) -> Self {
            Self {
                sinfo_stdout: sinfo.to_owned(),
                squeue_stdout: squeue.to_owned(),
                sbatch_stdout: sbatch.to_owned(),
                sinfo_calls: AtomicUsize::new(0),
                squeue_calls: AtomicUsize::new(0),
                sbatch_args: Mutex::new(Vec::new()),
                scancel_args: Mutex::new(Vec::new()),
            }
        }
    }

    impl SlurmCommandRunner for MockRunner {
        fn run(
            &self,
            program: &Path,
            args: &[String],
            _current_dir: &Path,
            _stdin: Option<&[u8]>,
        ) -> Result<SlurmCommandOutput, String> {
            let bin = program
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            match bin {
                "sinfo" => {
                    self.sinfo_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(SlurmCommandOutput {
                        exit_code: Some(0),
                        stdout: self.sinfo_stdout.clone(),
                        stderr: String::new(),
                    })
                }
                "squeue" => {
                    self.squeue_calls.fetch_add(1, Ordering::SeqCst);
                    Ok(SlurmCommandOutput {
                        exit_code: Some(0),
                        stdout: self.squeue_stdout.clone(),
                        stderr: String::new(),
                    })
                }
                "sbatch" => {
                    if let Ok(mut guard) = self.sbatch_args.lock() {
                        guard.push(args.to_vec());
                    }
                    Ok(SlurmCommandOutput {
                        exit_code: Some(0),
                        stdout: self.sbatch_stdout.clone(),
                        stderr: String::new(),
                    })
                }
                "scancel" => {
                    if let Ok(mut guard) = self.scancel_args.lock() {
                        guard.push(args.to_vec());
                    }
                    Ok(SlurmCommandOutput {
                        exit_code: Some(0),
                        stdout: String::new(),
                        stderr: String::new(),
                    })
                }
                other => Err(format!("unexpected mock binary {other}")),
            }
        }
    }

    fn test_config(work_dir: PathBuf) -> SlurmFleetConfig {
        SlurmFleetConfig {
            enabled: true,
            cluster: "onix-hpc".to_owned(),
            default_partition: "gpu-a100".to_owned(),
            allowed_partitions: vec!["gpu-a100".to_owned(), "cpu".to_owned()],
            account: Some("research".to_owned()),
            qos: Some("normal".to_owned()),
            sbatch: PathBuf::from("/usr/bin/sbatch"),
            squeue: PathBuf::from("/usr/bin/squeue"),
            scancel: PathBuf::from("/usr/bin/scancel"),
            sacct: PathBuf::from("/usr/bin/sacct"),
            sinfo: PathBuf::from("/usr/bin/sinfo"),
            work_dir,
            max_cpus: 32,
            max_memory_mb: 65_536,
            max_gpus: 4,
            max_time_limit_minutes: 1_440,
            max_in_flight: 8,
            gres_gpu_prefix: Some("gpu:a100".to_owned()),
        }
    }

    #[test]
    fn parse_sinfo_partitions_handles_gres_variants_and_time_limits() {
        let out = "\
gpu-a100*|up|1/3/0/4|32/96/0/128|1-00:00:00|gpu:a100:8(S:0-1)
cpu|up|2/2/0/4|16/48/0/64|infinite|(null)
gpu-fast|down|0/1/1/2|0/16/16/32|02:30:00|gpu:4
";
        let partitions = parse_sinfo_partitions(out);
        assert_eq!(partitions.len(), 3);
        let cpu = partitions.iter().find(|p| p.name == "cpu");
        assert_eq!(
            cpu,
            Some(&SlurmPartitionDto {
                name: "cpu".to_owned(),
                state: "up".to_owned(),
                nodes_idle: 2,
                nodes_allocated: 2,
                nodes_total: 4,
                cpus_idle: 48,
                cpus_total: 64,
                gpus_idle: 0,
                gpus_total: 0,
                max_time_minutes: None,
            })
        );
        let a100 = partitions.iter().find(|p| p.name == "gpu-a100");
        assert_eq!(
            a100,
            Some(&SlurmPartitionDto {
                name: "gpu-a100".to_owned(),
                state: "up".to_owned(),
                nodes_idle: 3,
                nodes_allocated: 1,
                nodes_total: 4,
                cpus_idle: 96,
                cpus_total: 128,
                gpus_idle: 24,
                gpus_total: 32,
                max_time_minutes: Some(1_440),
            })
        );
        let fast = partitions.iter().find(|p| p.name == "gpu-fast");
        assert_eq!(fast.map(|p| p.gpus_total), Some(8));
        assert_eq!(fast.and_then(|p| p.max_time_minutes), Some(150));
    }

    #[test]
    fn parse_squeue_jobs_preserves_blake3_correlation_and_external_ref() {
        let out = "\
42001|kiln-train|gpu-a100|RUNNING|8|32G|gres/gpu:a100:2|01:02:03|04:00:00|gpu01
42002|kiln-test|cpu|PENDING|4|4096M|N/A|00:00|30:00|(null)
";
        let jobs = parse_squeue_jobs(out);
        assert_eq!(jobs.len(), 2);
        let first = jobs.first();
        assert_eq!(first.map(|j| j.external_ref.as_str()), Some("slurm:42001"));
        assert_eq!(first.map(|j| j.correlation_id.len()), Some(64));
        assert_eq!(first.map(|j| j.phase.as_str()), Some("running"));
        assert_eq!(first.map(|j| j.memory_mb), Some(32_768));
        assert_eq!(first.map(|j| j.gpus), Some(2));
        assert_eq!(first.and_then(|j| j.elapsed_secs), Some(3_723));
        assert_eq!(first.and_then(|j| j.time_limit_minutes), Some(240));
        assert_eq!(first.and_then(|j| j.node_list.as_deref()), Some("gpu01"));

        let second = jobs.get(1);
        assert_eq!(second.map(|j| j.external_ref.as_str()), Some("slurm:42002"));
        assert_eq!(second.map(|j| j.phase.as_str()), Some("queued"));
        assert_eq!(second.map(|j| j.memory_mb), Some(4_096));
        assert_eq!(second.map(|j| j.gpus), Some(0));
        assert_eq!(second.and_then(|j| j.node_list.as_deref()), None);
    }

    #[test]
    fn bridge_caches_status_submits_cancels_and_reads_bounded_log_tail() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let runner = Arc::new(MockRunner::new(
            "gpu-a100*|up|0/2/0/2|0/64/0/64|1-00:00:00|gpu:a100:4\n",
            "",
            "98765;onix-hpc\n",
        ));
        let bridge = SlurmClusterBridge::with_runner(
            Some(test_config(dir.path().to_path_buf())),
            Arc::clone(&runner) as Arc<dyn SlurmCommandRunner>,
        );

        // First status fetches; second within TTL hits cache.
        let s1 = bridge.status(10_000);
        let s2 = bridge.status(12_000);
        assert!(s1.configured && s1.enabled);
        assert_eq!(s1.partitions.len(), 1);
        assert_eq!(s2.cached_at_ms, 10_000);
        assert_eq!(runner.sinfo_calls.load(Ordering::SeqCst), 1);
        assert_eq!(runner.squeue_calls.load(Ordering::SeqCst), 1);

        // Submit job validates bounds and invalidates cache.
        let req = SlurmSubmitRequest {
            partition: "gpu-a100".to_owned(),
            cpus: 4,
            memory_mb: 8_192,
            gpus: 2,
            time_limit_minutes: 30,
            command: vec!["nix".to_owned(), "build".to_owned()],
            work_id: None,
            tenant: None,
            job_label: Some("train-1".to_owned()),
            expected_rv: None,
            depends_on_job_ids: Vec::new(),
            working_dir: None,
            repository: None,
            change_id: None,
        };
        let submitted = bridge
            .submit_job(&req, "alice", 12_500)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(submitted.external_ref, "slurm:98765");
        assert_eq!(submitted.correlation_id.len(), 64);
        assert_eq!(submitted.gpus, 2);
        let recorded_sbatch = runner
            .sbatch_args
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert!(
            recorded_sbatch
                .first()
                .is_some_and(|args| args.iter().any(|a| a == "--gres=gpu:a100:2"))
        );

        // Write a >16 KiB stdout log file under work_dir and confirm tail is bounded to 16 KiB.
        let log_file = dir
            .path()
            .join(format!("kiln-{}.out", submitted.correlation_id));
        let oversized = format!("{}END-MARKER", "x".repeat(SLURM_LOG_TAIL_MAX_BYTES + 256));
        fs::write(&log_file, &oversized).unwrap_or_else(|e| unreachable!("{e}"));
        let detail = bridge
            .job_detail(&submitted.correlation_id, 13_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let tail = detail.stdout_tail.unwrap_or_default();
        assert_eq!(tail.len(), SLURM_LOG_TAIL_MAX_BYTES);
        assert!(tail.ends_with("END-MARKER"));

        // Cancel by correlation_id invokes scancel with numeric Slurm ID.
        let cancelled = bridge
            .cancel_job(&submitted.correlation_id, Some("done"), "alice")
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(cancelled.phase, "cancelled");
        let scancel_calls = runner
            .scancel_args
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        assert_eq!(scancel_calls, vec![vec!["98765".to_owned()]]);

        // Negative: disallowed partition, 0 cpus, oversized memory, control char in command.
        let mut bad_part = req.clone();
        bad_part.partition = "secret".to_owned();
        assert_eq!(
            bridge
                .submit_job(&bad_part, "alice", 14_000)
                .err()
                .map(|e| e.code()),
            Some("slurm_partition_denied")
        );
        let mut bad_cmd = req;
        bad_cmd.command = vec!["echo\nrm".to_owned()];
        assert_eq!(
            bridge
                .submit_job(&bad_cmd, "alice", 14_000)
                .err()
                .map(|e| e.code()),
            Some("slurm_command_invalid")
        );
    }

    #[test]
    fn unconfigured_bridge_returns_clean_status_and_fails_closed_on_mutations() {
        let bridge = SlurmClusterBridge::new(None);
        let status = bridge.status(1_000);
        assert!(!status.configured);
        assert!(!status.enabled);
        let req = SlurmSubmitRequest {
            partition: "cpu".to_owned(),
            cpus: 2,
            memory_mb: 1_024,
            gpus: 0,
            time_limit_minutes: 10,
            command: vec!["true".to_owned()],
            work_id: None,
            tenant: None,
            job_label: None,
            expected_rv: None,
            depends_on_job_ids: Vec::new(),
            working_dir: None,
            repository: None,
            change_id: None,
        };
        assert_eq!(
            bridge
                .submit_job(&req, "op", 1_000)
                .err()
                .map(|e| e.status()),
            Some(501)
        );
        assert_eq!(
            bridge.job_detail("123", 1_000).err().map(|e| e.status()),
            Some(501)
        );
        assert_eq!(
            bridge
                .cancel_job("123", None, "op")
                .err()
                .map(|e| e.status()),
            Some(501)
        );
    }

    #[test]
    fn submit_job_validates_and_emits_afterok_dependencies_chdir_and_metadata() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let cfg = test_config(dir.path().to_path_buf());
        let runner = Arc::new(MockRunner::new(
            "cpu|up|0/2/0/2|0/64/0/64|infinite|(null)\n",
            "",
            "54321;onix-hpc\n",
        ));
        let bridge = SlurmClusterBridge::with_runner(
            Some(cfg.clone()),
            Arc::clone(&runner) as Arc<dyn SlurmCommandRunner>,
        );

        let valid = SlurmSubmitRequest {
            partition: "cpu".to_owned(),
            cpus: 4,
            memory_mb: 4_096,
            gpus: 0,
            time_limit_minutes: 45,
            command: vec!["omp".to_owned(), "--print".to_owned(), "ok".to_owned()],
            work_id: None,
            tenant: None,
            job_label: Some("cairn-node-b".to_owned()),
            expected_rv: None,
            depends_on_job_ids: vec!["101".to_owned(), "202".to_owned()],
            working_dir: Some("/srv/checkouts/kiln".to_owned()),
            repository: Some("OnixResearch/Kiln".to_owned()),
            change_id: Some("wire-cairn-dag".to_owned()),
        };
        let submitted = bridge
            .submit_job(&valid, "alice", 20_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(submitted.external_ref, "slurm:54321");

        let sbatch_calls = runner
            .sbatch_args
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        let args = sbatch_calls
            .first()
            .unwrap_or_else(|| unreachable!("expected recorded sbatch invocation"));
        assert!(args.iter().any(|a| a == "--dependency=afterok:101:202"));
        assert!(args.iter().any(|a| a == "--chdir=/srv/checkouts/kiln"));

        let tracked = bridge
            .tracked_job(&submitted.correlation_id)
            .unwrap_or_else(|| unreachable!("expected tracked metadata"));
        assert_eq!(tracked.depends_on_job_ids, vec!["101", "202"]);
        assert_eq!(
            tracked.working_dir,
            Some(PathBuf::from("/srv/checkouts/kiln"))
        );
        assert_eq!(tracked.repository.as_deref(), Some("onixresearch/kiln"));
        assert_eq!(tracked.change_id.as_deref(), Some("wire-cairn-dag"));

        // Negative: non-numeric dependency, empty dependency, >32 digits, >16 deps.
        for bad_deps in [
            vec!["abc".to_owned()],
            vec![String::new()],
            vec!["123;rm -rf /".to_owned()],
            vec!["9".repeat(MAX_SLURM_JOB_ID_BYTES + 1)],
            (1..=MAX_SLURM_DEPENDS_ON_JOBS + 1)
                .map(|i| i.to_string())
                .collect::<Vec<_>>(),
        ] {
            let mut req = valid.clone();
            req.depends_on_job_ids = bad_deps;
            assert_eq!(
                validate_submit_request(&cfg, &req).err().map(|e| e.code()),
                Some("slurm_dependency_invalid")
            );
        }

        // Negative: relative working_dir, parent traversal, NUL/control characters.
        for bad_dir in [
            "relative/path",
            "/srv/../etc",
            "/srv/bad\0dir",
            "/srv/bad\ndir",
            "",
        ] {
            let mut req = valid.clone();
            req.working_dir = Some(bad_dir.to_owned());
            assert_eq!(
                validate_submit_request(&cfg, &req).err().map(|e| e.code()),
                Some("slurm_working_dir_invalid"),
                "expected rejection for working_dir={bad_dir:?}"
            );
        }

        // Negative: invalid repository or change_id.
        let mut bad_repo = valid.clone();
        bad_repo.repository = Some("../escape".to_owned());
        assert_eq!(
            validate_submit_request(&cfg, &bad_repo)
                .err()
                .map(|e| e.code()),
            Some("slurm_repository_invalid")
        );
        let mut bad_change = valid;
        bad_change.change_id = Some("../escape".to_owned());
        assert_eq!(
            validate_submit_request(&cfg, &bad_change)
                .err()
                .map(|e| e.code()),
            Some("slurm_change_id_invalid")
        );
    }

    #[test]
    fn job_detail_handles_pending_missing_logs_post_restart_logs_and_invalid_ids() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| unreachable!("{e}"));
        let work_dir = dir.path().join("slurm-work");
        fs::create_dir_all(&work_dir).unwrap_or_else(|e| unreachable!("{e}"));
        let cfg = test_config(work_dir.clone());

        // Job 42 is live in squeue (simulating a job surviving a kiln-fleet restart).
        let corr_42 = deterministic_observed_correlation_id("42");
        let runner = Arc::new(MockRunner {
            sinfo_stdout: "gpu-a100|up|0/2/0/2|0/32/0/32|infinite|(null)\n".to_owned(),
            squeue_stdout:
                "42|cairn-job|gpu-a100|RUNNING|4|8192M|gres:gpu:0|00:01:00|01:00:00|node1\n"
                    .to_owned(),
            sbatch_stdout: "77;test-cluster\n".to_owned(),
            sinfo_calls: AtomicUsize::new(0),
            squeue_calls: AtomicUsize::new(0),
            sbatch_args: Mutex::new(Vec::new()),
            scancel_args: Mutex::new(Vec::new()),
        });
        let bridge =
            SlurmClusterBridge::with_runner(Some(cfg), runner as Arc<dyn SlurmCommandRunner>);

        // 1. Submit a new tracked job whose log files do NOT exist yet (pending).
        let submitted = bridge
            .submit_job(
                &SlurmSubmitRequest {
                    partition: "gpu-a100".to_owned(),
                    cpus: 2,
                    memory_mb: 1_024,
                    gpus: 0,
                    time_limit_minutes: 15,
                    command: vec!["/bin/true".to_owned()],
                    work_id: None,
                    tenant: None,
                    job_label: Some("pending-job".to_owned()),
                    expected_rv: None,
                    depends_on_job_ids: Vec::new(),
                    working_dir: None,
                    repository: None,
                    change_id: None,
                },
                "operator",
                1_000,
            )
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let pending_detail = bridge
            .job_detail(&submitted.correlation_id, 2_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(pending_detail.stdout_tail, None);
        assert_eq!(pending_detail.stderr_tail, None);

        // 2. Untracked live squeue job (42): missing logs -> None cleanly.
        let live_no_logs = bridge
            .job_detail("42", 2_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(live_no_logs.job.external_ref, "slurm:42");
        assert_eq!(live_no_logs.stdout_tail, None);
        assert_eq!(live_no_logs.stderr_tail, None);

        // 3. When log files appear under work_dir for untracked live job 42, tailing succeeds.
        fs::write(
            work_dir.join(format!("kiln-{corr_42}.out")),
            "hello stdout\n",
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
        fs::write(
            work_dir.join(format!("kiln-{corr_42}.err")),
            "hello stderr\n",
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
        let live_with_logs = bridge
            .job_detail("42", 2_000)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            live_with_logs.stdout_tail.as_deref(),
            Some("hello stdout\n")
        );
        assert_eq!(
            live_with_logs.stderr_tail.as_deref(),
            Some("hello stderr\n")
        );

        // 4. Negative: empty / traversal / control IDs rejected with 400 slurm_job_id_invalid.
        for bad in ["", "   ", "../etc", "a/b", "42\n"] {
            let err = bridge
                .job_detail(bad, 2_000)
                .err()
                .unwrap_or_else(|| unreachable!("expected invalid id error for {bad:?}"));
            assert_eq!(err.status(), 400);
            assert_eq!(err.code(), "slurm_job_id_invalid");
        }

        // 5. Negative: unknown numeric job ID returns 404 slurm_job_not_found.
        let err = bridge
            .job_detail("999999", 2_000)
            .err()
            .unwrap_or_else(|| unreachable!("expected not found error"));
        assert_eq!(err.status(), 404);
        assert_eq!(err.code(), "slurm_job_not_found");
    }
}
