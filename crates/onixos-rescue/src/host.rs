//! Hexagonal [`RescueHostPort`] trait, pure [`RescueService`] orchestration, and live
//! [`SystemRescueHostPort`] implementation.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope,
};
use fs2::FileExt;
use onix_fleet_wire_core::{DEFAULT_MIN_FREE_BYTES, evaluate_disk_health, validate_nix_store_path};
use serde::{Deserialize, Serialize};

use crate::allowlist::read_regular_bytes_bounded;
use crate::protocol::{
    BlessedGenerationState, DEFAULT_BLESSED_GENERATION_PATH, DEFAULT_BOOT_ENTRIES_DIR,
    DEFAULT_CURRENT_SYSTEM_PATH, DEFAULT_GC_LOCK_PATH, DEFAULT_GRUB_CFG_PATH,
    DEFAULT_RPC_TIMEOUT_SECS, DEFAULT_SYSTEM_PROFILE_NAME, DEFAULT_SYSTEM_PROFILES_DIR,
    MAX_BOOT_CFG_BYTES, MAX_BOOT_ENTRY_FILES, MAX_PROFILE_LINKS, MAX_ROLLBACK_ATTEMPTS,
    MAX_STATE_FILE_BYTES, RescueError, RescueGcPayload, RescueRebootPayload, RescueRequest,
    RescueResponse, RescueRollbackPayload, RescueStatusPayload, RollbackAttemptsState,
};

const MAX_CMD_CAPTURE_BYTES: usize = 64 * 1024;
const MAX_BOOT_ENTRY_FILES_USIZE: usize = 512;
const DEFAULT_ONIX_BIN: &str = "/run/current-system/sw/bin/onix";
const DEFAULT_BOOTCTL_BIN: &str = "/run/current-system/sw/bin/bootctl";
const DEFAULT_GRUB_REBOOT_BIN: &str = "/run/current-system/sw/bin/grub-reboot";
const DEFAULT_SYSTEMCTL_BIN: &str = "/run/current-system/sw/bin/systemctl";

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Typed execution mode replacing raw booleans on host-port boundaries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionMode {
    DryRun,
    Apply,
}

impl ExecutionMode {
    #[must_use]
    pub const fn is_dry_run(self) -> bool {
        matches!(self, Self::DryRun)
    }
}

/// Verified bootloader entry backing a rollback target generation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BootEntryMatch {
    /// systemd-boot loader entry under `/boot/loader/entries/<entry_id>`.
    BootctlEntry { path: String, entry_id: String },
    /// GRUB `menuentry` inside `/boot/grub/grub.cfg`.
    GrubCfg { path: String, entry_title: String },
}

impl BootEntryMatch {
    #[must_use]
    pub fn source_label(&self) -> String {
        match self {
            Self::BootctlEntry { entry_id, .. } => format!("bootctl:{entry_id}"),
            Self::GrubCfg { entry_title, .. } => format!("grub:{entry_title}"),
        }
    }
}

/// Atomic snapshot of host rescue status inputs read by [`RescueHostPort::inspect_status_state`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HostStatusSnapshot {
    pub disk_free_bytes: u64,
    pub disk_total_bytes: u64,
    pub current_system: String,
    pub blessed_generation: Option<BlessedGenerationState>,
    pub rollback_attempts: RollbackAttemptsState,
}

/// Result returned by [`RescueHostPort::run_gc`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GcExecOutcome {
    pub lock_acquired: bool,
    pub exit_code: i32,
    pub summary: String,
    pub disk_free_bytes_after: u64,
    pub disk_total_bytes_after: u64,
}

/// Hexagonal host boundary decoupling rescue policy from live OS state and subprocesses.
pub trait RescueHostPort: fmt::Debug + Send + Sync {
    /// Read disk capacity, active `/run/current-system`, symlink-safe blessed generation,
    /// and symlink-safe rollback-attempts guard state.
    ///
    /// # Errors
    /// Returns [`RescueError`] on I/O, symlink, or corrupt state failure.
    fn inspect_status_state(&self) -> Result<HostStatusSnapshot, RescueError>;

    /// Check whether `target_generation` is explicitly linked as a system profile generation
    /// under `/nix/var/nix/profiles/system*`.
    ///
    /// # Errors
    /// Returns [`RescueError`] on symlink or I/O failure.
    fn is_allowed_profile_rollback_target(
        &self,
        target_generation: &str,
    ) -> Result<bool, RescueError>;

    /// Verify a real GRUB or systemd-boot entry exists for `target_generation`.
    ///
    /// # Errors
    /// Returns [`RescueError::BootEntryNotFound`] or I/O/symlink errors.
    fn verify_boot_entry_exists(
        &self,
        target_generation: &str,
    ) -> Result<BootEntryMatch, RescueError>;

    /// Atomically persist the incremented rollback-attempt guard (symlink-safe) BEFORE
    /// staging a one-shot boot rollback to `target_generation`.
    ///
    /// # Errors
    /// Returns [`RescueError`] on symlink, I/O, or subprocess failure.
    fn commit_one_shot_rollback(
        &self,
        target_generation: &str,
        next_attempts: u32,
        boot_match: &BootEntryMatch,
    ) -> Result<(), RescueError>;

    /// Acquire exclusive non-blocking GC flock, invoke `onix gc` via `bounded-exec`,
    /// and return post-GC disk headroom metrics.
    ///
    /// # Errors
    /// Returns [`RescueError`] on symlink lock, busy lock, or command failure.
    fn run_gc(
        &self,
        mode: ExecutionMode,
        min_free_mb: Option<u64>,
    ) -> Result<GcExecOutcome, RescueError>;

    /// Schedule an immediate non-blocking system reboot (`systemctl --no-block reboot`).
    ///
    /// # Errors
    /// Returns [`RescueError`] on command failure.
    fn trigger_reboot(&self) -> Result<(), RescueError>;
}

/// Pure hexagonal rescue orchestrator enforcing every fail-closed invariant across
/// the 4 bounded operations (`Status`, `Gc`, `Rollback`, `Reboot`).
#[derive(Clone, Debug)]
pub struct RescueService {
    host: Arc<dyn RescueHostPort>,
    min_free_bytes: u64,
    max_rollback_attempts: u32,
}

impl RescueService {
    /// Construct a [`RescueService`] with default disk threshold (1 GiB) and capped
    /// 1-attempt rollback guard.
    #[must_use]
    pub fn new(host: Arc<dyn RescueHostPort>) -> Self {
        Self {
            host,
            min_free_bytes: DEFAULT_MIN_FREE_BYTES,
            max_rollback_attempts: MAX_ROLLBACK_ATTEMPTS,
        }
    }

    /// Override minimum free disk bytes threshold fail-closed.
    ///
    /// # Errors
    /// Returns [`RescueError::InvalidBounds`] if `min_free_bytes == 0`.
    pub fn with_min_free_bytes(mut self, min_free_bytes: u64) -> Result<Self, RescueError> {
        if min_free_bytes == 0 {
            return Err(RescueError::InvalidBounds {
                reason: "min_free_bytes must be >= 1".to_owned(),
            });
        }
        self.min_free_bytes = min_free_bytes;
        Ok(self)
    }

    /// Override rollback attempt cap fail-closed (must be >= 1).
    ///
    /// # Errors
    /// Returns [`RescueError::InvalidBounds`] if `max_rollback_attempts == 0`.
    pub fn with_max_rollback_attempts(
        mut self,
        max_rollback_attempts: u32,
    ) -> Result<Self, RescueError> {
        if max_rollback_attempts == 0 {
            return Err(RescueError::InvalidBounds {
                reason: "max_rollback_attempts must be >= 1".to_owned(),
            });
        }
        self.max_rollback_attempts = max_rollback_attempts;
        Ok(self)
    }

    /// Execute one validated [`RescueRequest`] fail-closed.
    ///
    /// # Errors
    /// Returns [`RescueError`] on any validation, authorization, guard, symlink, lock,
    /// bootloader, or command failure.
    pub fn handle_request(&self, request: &RescueRequest) -> Result<RescueResponse, RescueError> {
        request.validate()?;
        match request {
            RescueRequest::Status => self.handle_status(),
            RescueRequest::Gc {
                dry_run,
                min_free_mb,
            } => {
                let mode = if *dry_run {
                    ExecutionMode::DryRun
                } else {
                    ExecutionMode::Apply
                };
                self.handle_gc(mode, *min_free_mb)
            }
            RescueRequest::Rollback {
                target_generation,
                dry_run,
            } => {
                let mode = if *dry_run {
                    ExecutionMode::DryRun
                } else {
                    ExecutionMode::Apply
                };
                self.handle_rollback(target_generation, mode)
            }
            RescueRequest::Reboot { confirm_generation } => self.handle_reboot(confirm_generation),
        }
    }

    fn handle_status(&self) -> Result<RescueResponse, RescueError> {
        let snapshot = self.host.inspect_status_state()?;
        let disk_health = evaluate_disk_health(
            snapshot.disk_free_bytes,
            snapshot.disk_total_bytes,
            self.min_free_bytes,
        );
        validate_nix_store_path(&snapshot.current_system).map_err(|err| {
            RescueError::StateCorrupt {
                path: DEFAULT_CURRENT_SYSTEM_PATH.to_owned(),
                detail: format!("invalid current-system store path: {err}"),
            }
        })?;
        let mut rollback_attempts = snapshot.rollback_attempts;
        rollback_attempts.max_attempts = self.max_rollback_attempts;
        rollback_attempts.exhausted = rollback_attempts.attempts >= self.max_rollback_attempts;

        Ok(RescueResponse::Status(RescueStatusPayload {
            disk_health,
            current_system: snapshot.current_system,
            blessed_generation: snapshot.blessed_generation,
            rollback_attempts,
        }))
    }

    fn handle_gc(
        &self,
        mode: ExecutionMode,
        min_free_mb: Option<u64>,
    ) -> Result<RescueResponse, RescueError> {
        let outcome = self.host.run_gc(mode, min_free_mb)?;
        let disk_health_after = evaluate_disk_health(
            outcome.disk_free_bytes_after,
            outcome.disk_total_bytes_after,
            self.min_free_bytes,
        );

        Ok(RescueResponse::Gc(RescueGcPayload {
            dry_run: mode.is_dry_run(),
            min_free_mb,
            lock_acquired: outcome.lock_acquired,
            exit_code: outcome.exit_code,
            summary: outcome.summary,
            disk_health_after,
        }))
    }

    fn handle_rollback(
        &self,
        target_generation: &str,
        mode: ExecutionMode,
    ) -> Result<RescueResponse, RescueError> {
        validate_nix_store_path(target_generation).map_err(|err| RescueError::InvalidRequest {
            reason: format!("invalid target_generation: {err}"),
        })?;

        let snapshot = self.host.inspect_status_state()?;
        let is_blessed_match = snapshot
            .blessed_generation
            .as_ref()
            .is_some_and(|entry| entry.generation == target_generation);
        let is_profile_allowed = if is_blessed_match {
            true
        } else {
            self.host
                .is_allowed_profile_rollback_target(target_generation)?
        };
        if !is_blessed_match && !is_profile_allowed {
            return Err(RescueError::RollbackTargetNotAuthorized {
                target: target_generation.to_owned(),
            });
        }

        let attempts_used = snapshot.rollback_attempts.attempts;
        if attempts_used >= self.max_rollback_attempts {
            return Err(RescueError::RollbackAttemptsExceeded {
                used: attempts_used,
                max: self.max_rollback_attempts,
            });
        }

        let boot_match = self.host.verify_boot_entry_exists(target_generation)?;
        let boot_entry_source = boot_match.source_label();

        if mode.is_dry_run() {
            return Ok(RescueResponse::Rollback(RescueRollbackPayload {
                target_generation: target_generation.to_owned(),
                dry_run: true,
                boot_entry_verified: true,
                boot_entry_source,
                attempts_used,
                max_attempts: self.max_rollback_attempts,
                staged: false,
            }));
        }

        let next_attempts = attempts_used.saturating_add(1);
        self.host
            .commit_one_shot_rollback(target_generation, next_attempts, &boot_match)?;

        Ok(RescueResponse::Rollback(RescueRollbackPayload {
            target_generation: target_generation.to_owned(),
            dry_run: false,
            boot_entry_verified: true,
            boot_entry_source,
            attempts_used: next_attempts,
            max_attempts: self.max_rollback_attempts,
            staged: true,
        }))
    }

    fn handle_reboot(&self, confirm_generation: &str) -> Result<RescueResponse, RescueError> {
        validate_nix_store_path(confirm_generation).map_err(|err| RescueError::InvalidRequest {
            reason: format!("invalid confirm_generation: {err}"),
        })?;
        let snapshot = self.host.inspect_status_state()?;
        validate_nix_store_path(&snapshot.current_system).map_err(|err| {
            RescueError::StateCorrupt {
                path: DEFAULT_CURRENT_SYSTEM_PATH.to_owned(),
                detail: format!("invalid current-system store path: {err}"),
            }
        })?;
        if confirm_generation != snapshot.current_system {
            return Err(RescueError::RebootGenerationMismatch {
                expected: snapshot.current_system,
                provided: confirm_generation.to_owned(),
            });
        }
        self.host.trigger_reboot()?;
        Ok(RescueResponse::Reboot(RescueRebootPayload {
            confirmed_generation: snapshot.current_system,
            scheduled: true,
        }))
    }
}

/// Configuration for [`SystemRescueHostPort`] with real OnixOS production defaults.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SystemRescueHostConfig {
    pub root_fs_path: PathBuf,
    pub current_system_path: PathBuf,
    pub system_profiles_dir: PathBuf,
    pub system_profile_name: String,
    pub blessed_generation_path: PathBuf,
    pub rollback_attempts_path: PathBuf,
    pub gc_lock_path: PathBuf,
    pub boot_entries_dir: PathBuf,
    pub grub_cfg_path: PathBuf,
    pub onix_bin: PathBuf,
    pub bootctl_bin: PathBuf,
    pub grub_reboot_bin: PathBuf,
    pub systemctl_bin: PathBuf,
    pub command_timeout_ms: u64,
    pub max_rollback_attempts: u32,
}

impl SystemRescueHostConfig {
    /// Construct canonical OnixOS production defaults explicitly.
    #[must_use]
    pub fn production_defaults() -> Self {
        Self {
            root_fs_path: PathBuf::from("/"),
            current_system_path: PathBuf::from(DEFAULT_CURRENT_SYSTEM_PATH),
            system_profiles_dir: PathBuf::from(DEFAULT_SYSTEM_PROFILES_DIR),
            system_profile_name: DEFAULT_SYSTEM_PROFILE_NAME.to_owned(),
            blessed_generation_path: PathBuf::from(DEFAULT_BLESSED_GENERATION_PATH),
            rollback_attempts_path: PathBuf::from(crate::protocol::DEFAULT_ROLLBACK_ATTEMPTS_PATH),
            gc_lock_path: PathBuf::from(DEFAULT_GC_LOCK_PATH),
            boot_entries_dir: PathBuf::from(DEFAULT_BOOT_ENTRIES_DIR),
            grub_cfg_path: PathBuf::from(DEFAULT_GRUB_CFG_PATH),
            onix_bin: PathBuf::from(DEFAULT_ONIX_BIN),
            bootctl_bin: PathBuf::from(DEFAULT_BOOTCTL_BIN),
            grub_reboot_bin: PathBuf::from(DEFAULT_GRUB_REBOOT_BIN),
            systemctl_bin: PathBuf::from(DEFAULT_SYSTEMCTL_BIN),
            command_timeout_ms: DEFAULT_RPC_TIMEOUT_SECS.saturating_mul(1_000),
            max_rollback_attempts: MAX_ROLLBACK_ATTEMPTS,
        }
    }
}

/// Persisted JSON format written atomically to `/var/lib/onixos-boot/rollback-attempts`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedRollbackGuard {
    attempts: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_target_generation: Option<String>,
}

/// RAII exclusive `fs2` lock guard for `/nix/var/onixos/gc.lock`.
#[derive(Debug)]
struct GcLockGuard {
    file: File,
}

impl GcLockGuard {
    fn try_acquire(path: &Path) -> Result<Self, RescueError> {
        let path_str = path.display().to_string();
        if let Ok(meta) = fs::symlink_metadata(path)
            && (meta.file_type().is_symlink() || !meta.is_file())
        {
            return Err(RescueError::SymlinkRejected { path: path_str });
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            if let Ok(parent_meta) = fs::symlink_metadata(parent) {
                if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
                    return Err(RescueError::SymlinkRejected {
                        path: parent.display().to_string(),
                    });
                }
            } else {
                fs::create_dir_all(parent).map_err(|err| RescueError::Io {
                    path: parent.display().to_string(),
                    detail: err.to_string(),
                })?;
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|err| RescueError::Io {
                path: path_str.clone(),
                detail: err.to_string(),
            })?;
        file.try_lock_exclusive().map_err(|err| {
            if err.kind() == std::io::ErrorKind::WouldBlock {
                RescueError::GcLockBusy {
                    path: path_str.clone(),
                }
            } else {
                RescueError::GcLockBusy {
                    path: format!("{path_str} ({err})"),
                }
            }
        })?;
        // Re-check symlink_metadata after open+lock to fail closed on symlink swap races.
        let post_meta = fs::symlink_metadata(path).map_err(|err| RescueError::Io {
            path: path_str.clone(),
            detail: err.to_string(),
        })?;
        if post_meta.file_type().is_symlink() || !post_meta.is_file() {
            let _unlocked = file.unlock();
            return Err(RescueError::SymlinkRejected { path: path_str });
        }
        Ok(Self { file })
    }
}

impl Drop for GcLockGuard {
    fn drop(&mut self) {
        let _unlocked = self.file.unlock();
    }
}

/// Live Linux/OnixOS implementation of [`RescueHostPort`].
#[derive(Clone, Debug)]
pub struct SystemRescueHostPort {
    config: SystemRescueHostConfig,
}

impl SystemRescueHostPort {
    /// Construct a [`SystemRescueHostPort`] from explicit [`SystemRescueHostConfig`].
    #[must_use]
    pub fn new(config: SystemRescueHostConfig) -> Self {
        Self { config }
    }

    fn read_disk_stats(&self) -> Result<(u64, u64), RescueError> {
        let root_str = self.config.root_fs_path.display().to_string();
        let free =
            fs2::available_space(&self.config.root_fs_path).map_err(|err| RescueError::Io {
                path: root_str.clone(),
                detail: err.to_string(),
            })?;
        let total = fs2::total_space(&self.config.root_fs_path).map_err(|err| RescueError::Io {
            path: root_str,
            detail: err.to_string(),
        })?;
        Ok((free, total))
    }

    fn read_current_system(&self) -> Result<String, RescueError> {
        let path_str = self.config.current_system_path.display().to_string();
        let target =
            fs::read_link(&self.config.current_system_path).map_err(|err| RescueError::Io {
                path: path_str.clone(),
                detail: err.to_string(),
            })?;
        let Some(target_str) = target.to_str() else {
            return Err(RescueError::StateCorrupt {
                path: path_str,
                detail: "current-system symlink target is not valid UTF-8".to_owned(),
            });
        };
        validate_nix_store_path(target_str).map_err(|err| RescueError::StateCorrupt {
            path: path_str,
            detail: format!("invalid current-system target: {err}"),
        })?;
        Ok(target_str.to_owned())
    }

    fn read_blessed_generation(&self) -> Result<Option<BlessedGenerationState>, RescueError> {
        let path = &self.config.blessed_generation_path;
        let path_str = path.display().to_string();
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(RescueError::SymlinkRejected { path: path_str });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(RescueError::Io {
                    path: path_str,
                    detail: err.to_string(),
                });
            }
        }
        let raw = read_regular_bytes_bounded(path, MAX_STATE_FILE_BYTES)?;
        let text = String::from_utf8(raw).map_err(|err| RescueError::StateCorrupt {
            path: path_str.clone(),
            detail: format!("blessed-generation file is not valid UTF-8: {err}"),
        })?;
        let state: BlessedGenerationState =
            serde_json::from_str(&text).map_err(|err| RescueError::StateCorrupt {
                path: path_str.clone(),
                detail: format!("malformed blessed-generation JSON: {err}"),
            })?;
        state.validate(&path_str)?;
        Ok(Some(state))
    }

    fn read_rollback_attempts(&self) -> Result<RollbackAttemptsState, RescueError> {
        let path = &self.config.rollback_attempts_path;
        let path_str = path.display().to_string();
        match fs::symlink_metadata(path) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.is_file() {
                    return Err(RescueError::SymlinkRejected { path: path_str });
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Ok(RollbackAttemptsState {
                    attempts: 0,
                    max_attempts: self.config.max_rollback_attempts,
                    last_target_generation: None,
                    exhausted: false,
                });
            }
            Err(err) => {
                return Err(RescueError::Io {
                    path: path_str,
                    detail: err.to_string(),
                });
            }
        }
        let raw = read_regular_bytes_bounded(path, MAX_STATE_FILE_BYTES)?;
        let text = String::from_utf8(raw).map_err(|err| RescueError::StateCorrupt {
            path: path_str.clone(),
            detail: format!("rollback-attempts file is not valid UTF-8: {err}"),
        })?;
        parse_rollback_attempts_text(&text, &path_str, self.config.max_rollback_attempts)
    }

    fn run_bounded_command(
        &self,
        program: &Path,
        args: &[&str],
    ) -> Result<(i32, String), RescueError> {
        let program_str = program.display().to_string();
        let meta = fs::metadata(program).map_err(|err| RescueError::CommandFailed {
            program: program_str.clone(),
            detail: format!("executable unavailable: {err}"),
        })?;
        if !meta.is_file() {
            return Err(RescueError::CommandFailed {
                program: program_str,
                detail: "configured executable path is not a regular file".to_owned(),
            });
        }

        let limits = ExecutionLimits {
            timeout_ms: self.config.command_timeout_ms,
            stdin_max_bytes: 1,
            stdout_max_bytes: MAX_CMD_CAPTURE_BYTES,
            stderr_max_bytes: MAX_CMD_CAPTURE_BYTES,
            poll_interval_ms: 25,
            teardown_timeout_ms: 5_000,
        };
        let outcome_policy =
            OutcomePolicy::new(vec![0], true, true).map_err(|err| RescueError::InvalidBounds {
                reason: format!("invalid bounded-exec outcome policy: {err:?}"),
            })?;
        let output = bounded_exec::run(RunRequest {
            command: CommandSpec {
                program: program.to_path_buf(),
                args: args.iter().map(OsString::from).collect(),
                current_dir: PathBuf::from("/"),
                environment_mode: EnvironmentMode::Inherit,
                environment: Vec::new(),
                input: Input::Null,
            },
            limits,
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy,
        })
        .map_err(|err| RescueError::CommandFailed {
            program: program_str.clone(),
            detail: err.to_string(),
        })?;

        match output.disposition {
            Disposition::Succeeded => {
                let code = output.exit_code.unwrap_or(0);
                let stdout = String::from_utf8_lossy(&output.stdout.bytes)
                    .trim()
                    .to_owned();
                Ok((code, stdout))
            }
            Disposition::TimedOut => Err(RescueError::Deadline),
            Disposition::ExitFailed => {
                let stderr = String::from_utf8_lossy(&output.stderr.bytes);
                Err(RescueError::CommandFailed {
                    program: program_str,
                    detail: format!("exit={:?}: {}", output.exit_code, stderr.trim()),
                })
            }
            Disposition::Cancelled => Err(RescueError::CommandFailed {
                program: program_str,
                detail: "command cancelled".to_owned(),
            }),
            Disposition::OutputLimitExceeded(_) => Err(RescueError::CommandFailed {
                program: program_str,
                detail: "command exceeded bounded output capture limit".to_owned(),
            }),
        }
    }
}

impl RescueHostPort for SystemRescueHostPort {
    fn inspect_status_state(&self) -> Result<HostStatusSnapshot, RescueError> {
        let (disk_free_bytes, disk_total_bytes) = self.read_disk_stats()?;
        let current_system = self.read_current_system()?;
        let blessed_generation = self.read_blessed_generation()?;
        let rollback_attempts = self.read_rollback_attempts()?;
        Ok(HostStatusSnapshot {
            disk_free_bytes,
            disk_total_bytes,
            current_system,
            blessed_generation,
            rollback_attempts,
        })
    }

    fn is_allowed_profile_rollback_target(
        &self,
        target_generation: &str,
    ) -> Result<bool, RescueError> {
        let dir = &self.config.system_profiles_dir;
        let meta = match fs::symlink_metadata(dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => {
                return Err(RescueError::Io {
                    path: dir.display().to_string(),
                    detail: err.to_string(),
                });
            }
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(RescueError::SymlinkRejected {
                path: dir.display().to_string(),
            });
        }
        let entries = fs::read_dir(dir).map_err(|err| RescueError::Io {
            path: dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let mut scanned: u64 = 0;
        for entry_res in entries {
            scanned = scanned.saturating_add(1);
            if scanned > MAX_PROFILE_LINKS {
                break;
            }
            let Ok(entry) = entry_res else {
                continue;
            };
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !is_system_profile_link_name(&self.config.system_profile_name, name_str) {
                continue;
            }
            let link_path = entry.path();
            if let Some(resolved) = resolve_profile_link_to_store_path(dir, &link_path)
                && resolved == target_generation
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn verify_boot_entry_exists(
        &self,
        target_generation: &str,
    ) -> Result<BootEntryMatch, RescueError> {
        if let Some(found) = find_bootctl_entry(&self.config.boot_entries_dir, target_generation)? {
            return Ok(found);
        }
        if let Some(found) = find_grub_entry(&self.config.grub_cfg_path, target_generation)? {
            return Ok(found);
        }
        Err(RescueError::BootEntryNotFound {
            target: target_generation.to_owned(),
        })
    }

    fn commit_one_shot_rollback(
        &self,
        target_generation: &str,
        next_attempts: u32,
        boot_match: &BootEntryMatch,
    ) -> Result<(), RescueError> {
        let record = PersistedRollbackGuard {
            attempts: next_attempts,
            last_target_generation: Some(target_generation.to_owned()),
        };
        let serialized =
            serde_json::to_string_pretty(&record).map_err(|err| RescueError::StateCorrupt {
                path: self.config.rollback_attempts_path.display().to_string(),
                detail: err.to_string(),
            })?;
        let payload = format!("{serialized}\n");
        write_atomic_symlink_safe(&self.config.rollback_attempts_path, payload.as_bytes())?;

        match boot_match {
            BootEntryMatch::BootctlEntry { entry_id, .. } => {
                let _out =
                    self.run_bounded_command(&self.config.bootctl_bin, &["set-oneshot", entry_id])?;
                Ok(())
            }
            BootEntryMatch::GrubCfg { entry_title, .. } => {
                let _out =
                    self.run_bounded_command(&self.config.grub_reboot_bin, &[entry_title])?;
                Ok(())
            }
        }
    }

    fn run_gc(
        &self,
        mode: ExecutionMode,
        min_free_mb: Option<u64>,
    ) -> Result<GcExecOutcome, RescueError> {
        let _lock = GcLockGuard::try_acquire(&self.config.gc_lock_path)?;
        let mut owned_args: Vec<String> = Vec::with_capacity(4);
        owned_args.push("gc".to_owned());
        if mode.is_dry_run() {
            owned_args.push("--dry-run".to_owned());
        }
        if let Some(mb) = min_free_mb {
            owned_args.push("--min-free-mb".to_owned());
            owned_args.push(mb.to_string());
        }
        let arg_refs: Vec<&str> = owned_args.iter().map(String::as_str).collect();
        let (exit_code, stdout) = self.run_bounded_command(&self.config.onix_bin, &arg_refs)?;
        let summary = if stdout.is_empty() {
            "onix gc completed".to_owned()
        } else {
            stdout
        };
        let (disk_free_bytes_after, disk_total_bytes_after) = self.read_disk_stats()?;
        Ok(GcExecOutcome {
            lock_acquired: true,
            exit_code,
            summary,
            disk_free_bytes_after,
            disk_total_bytes_after,
        })
    }

    fn trigger_reboot(&self) -> Result<(), RescueError> {
        let _out =
            self.run_bounded_command(&self.config.systemctl_bin, &["--no-block", "reboot"])?;
        Ok(())
    }
}

/// Parse `/var/lib/onixos-boot/rollback-attempts` (either plain unsigned integer or
/// structured JSON `{"attempts": N, "last_target_generation": "..."}`).
pub(crate) fn parse_rollback_attempts_text(
    raw: &str,
    path: &str,
    max_attempts: u32,
) -> Result<RollbackAttemptsState, RescueError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RescueError::StateCorrupt {
            path: path.to_owned(),
            detail: "rollback-attempts file is empty".to_owned(),
        });
    }
    if trimmed.starts_with('{') {
        let parsed: PersistedRollbackGuard =
            serde_json::from_str(trimmed).map_err(|err| RescueError::StateCorrupt {
                path: path.to_owned(),
                detail: format!("malformed rollback-attempts JSON: {err}"),
            })?;
        if let Some(last_gen) = &parsed.last_target_generation {
            validate_nix_store_path(last_gen).map_err(|err| RescueError::StateCorrupt {
                path: path.to_owned(),
                detail: format!("invalid last_target_generation: {err}"),
            })?;
        }
        return Ok(RollbackAttemptsState {
            attempts: parsed.attempts,
            max_attempts,
            last_target_generation: parsed.last_target_generation,
            exhausted: parsed.attempts >= max_attempts,
        });
    }
    let attempts = trimmed
        .parse::<u32>()
        .map_err(|err| RescueError::StateCorrupt {
            path: path.to_owned(),
            detail: format!("invalid rollback-attempts integer: {err}"),
        })?;
    Ok(RollbackAttemptsState {
        attempts,
        max_attempts,
        last_target_generation: None,
        exhausted: attempts >= max_attempts,
    })
}

fn is_system_profile_link_name(profile_name: &str, candidate: &str) -> bool {
    if candidate == profile_name {
        return true;
    }
    let Some(rest) = candidate.strip_prefix(profile_name) else {
        return false;
    };
    let Some(rest) = rest.strip_prefix('-') else {
        return false;
    };
    let Some(digits) = rest.strip_suffix("-link") else {
        return false;
    };
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn resolve_profile_link_to_store_path(profiles_dir: &Path, link_path: &Path) -> Option<String> {
    let first = fs::read_link(link_path).ok()?;
    if let Some(s) = first.to_str()
        && validate_nix_store_path(s).is_ok()
    {
        return Some(s.to_owned());
    }
    // Single-hop relative symlink (e.g. `system -> system-42-link -> /nix/store/...`), no recursion.
    let second_path = if first.is_relative() {
        profiles_dir.join(first)
    } else {
        first
    };
    let second = fs::read_link(&second_path).ok()?;
    let second_str = second.to_str()?;
    validate_nix_store_path(second_str).ok()?;
    Some(second_str.to_owned())
}

fn text_references_generation(text: &str, target_generation: &str) -> bool {
    let init_needle = format!("init={target_generation}/init");
    let slash_needle = format!("{target_generation}/");
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c| matches!(c, '\'' | '"' | ';' | ','));
        if trimmed == target_generation
            || trimmed == init_needle
            || trimmed.starts_with(&slash_needle)
            || trimmed.starts_with(&format!("init={slash_needle}"))
        {
            return true;
        }
    }
    false
}

fn find_bootctl_entry(
    entries_dir: &Path,
    target_generation: &str,
) -> Result<Option<BootEntryMatch>, RescueError> {
    let meta = match fs::symlink_metadata(entries_dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(RescueError::Io {
                path: entries_dir.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(RescueError::SymlinkRejected {
            path: entries_dir.display().to_string(),
        });
    }
    let dir_entries = fs::read_dir(entries_dir).map_err(|err| RescueError::Io {
        path: entries_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    let mut conf_paths: Vec<PathBuf> = Vec::with_capacity(MAX_BOOT_ENTRY_FILES_USIZE);
    let mut scanned: u64 = 0;
    for entry_res in dir_entries {
        scanned = scanned.saturating_add(1);
        if scanned > MAX_BOOT_ENTRY_FILES {
            break;
        }
        let Ok(entry) = entry_res else {
            continue;
        };
        let path = entry.path();
        if path.extension().and_then(OsStr::to_str) == Some("conf")
            && conf_paths.len() < MAX_BOOT_ENTRY_FILES_USIZE
        {
            conf_paths.push(path);
        }
    }
    conf_paths.sort();

    for conf_path in conf_paths {
        let raw = read_regular_bytes_bounded(&conf_path, MAX_STATE_FILE_BYTES)?;
        let Ok(text) = String::from_utf8(raw) else {
            continue;
        };
        if text_references_generation(&text, target_generation) {
            let Some(entry_id) = conf_path.file_name().and_then(OsStr::to_str) else {
                continue;
            };
            return Ok(Some(BootEntryMatch::BootctlEntry {
                path: conf_path.display().to_string(),
                entry_id: entry_id.to_owned(),
            }));
        }
    }
    Ok(None)
}

fn parse_grub_menuentry_title(line: &str) -> Option<String> {
    let trimmed = line.trim();
    let rest = trimmed.strip_prefix("menuentry")?;
    let after_space = rest.trim_start();
    if let Some(quoted) = after_space.strip_prefix('\'') {
        let (title, _) = quoted.split_once('\'')?;
        if !title.is_empty() && !title.bytes().any(|b| b.is_ascii_control()) {
            return Some(title.to_owned());
        }
    } else if let Some(quoted) = after_space.strip_prefix('"') {
        let (title, _) = quoted.split_once('"')?;
        if !title.is_empty() && !title.bytes().any(|b| b.is_ascii_control()) {
            return Some(title.to_owned());
        }
    }
    None
}

fn find_grub_entry(
    grub_cfg_path: &Path,
    target_generation: &str,
) -> Result<Option<BootEntryMatch>, RescueError> {
    match fs::symlink_metadata(grub_cfg_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(RescueError::SymlinkRejected {
                    path: grub_cfg_path.display().to_string(),
                });
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(RescueError::Io {
                path: grub_cfg_path.display().to_string(),
                detail: err.to_string(),
            });
        }
    }
    let raw = read_regular_bytes_bounded(grub_cfg_path, MAX_BOOT_CFG_BYTES)?;
    let text = String::from_utf8(raw).map_err(|err| RescueError::StateCorrupt {
        path: grub_cfg_path.display().to_string(),
        detail: format!("grub.cfg is not valid UTF-8: {err}"),
    })?;

    let mut current_title: Option<String> = None;
    for line in text.lines() {
        if let Some(title) = parse_grub_menuentry_title(line) {
            current_title = Some(title);
            continue;
        }
        if let Some(title) = &current_title
            && text_references_generation(line, target_generation)
        {
            return Ok(Some(BootEntryMatch::GrubCfg {
                path: grub_cfg_path.display().to_string(),
                entry_title: title.clone(),
            }));
        }
    }
    Ok(None)
}

const SECRET_KEY_FILE_MODE: u32 = 0o600;

fn prepare_atomic_temp_file_with_mode(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> Result<(PathBuf, PathBuf), RescueError> {
    let path_str = path.display().to_string();
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .to_path_buf();
    if let Ok(parent_meta) = fs::symlink_metadata(&parent) {
        if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
            return Err(RescueError::SymlinkRejected {
                path: parent.display().to_string(),
            });
        }
    } else {
        fs::create_dir_all(&parent).map_err(|err| RescueError::Io {
            path: parent.display().to_string(),
            detail: err.to_string(),
        })?;
        let created_meta = fs::symlink_metadata(&parent).map_err(|err| RescueError::Io {
            path: parent.display().to_string(),
            detail: err.to_string(),
        })?;
        if created_meta.file_type().is_symlink() || !created_meta.is_dir() {
            return Err(RescueError::SymlinkRejected {
                path: parent.display().to_string(),
            });
        }
    }
    let Some(file_name) = path.file_name().and_then(OsStr::to_str) else {
        return Err(RescueError::Io {
            path: path_str,
            detail: "invalid target file name".to_owned(),
        });
    };

    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));
    let mut open_opts = OpenOptions::new();
    open_opts.write(true).create_new(true);
    #[cfg(unix)]
    if let Some(file_mode) = mode {
        use std::os::unix::fs::OpenOptionsExt as _;
        open_opts.mode(file_mode);
    }
    #[cfg(not(unix))]
    let _ = mode;

    let mut tmp = open_opts.open(&tmp_path).map_err(|err| RescueError::Io {
        path: tmp_path.display().to_string(),
        detail: err.to_string(),
    })?;

    #[cfg(unix)]
    if let Some(file_mode) = mode {
        use std::os::unix::fs::PermissionsExt as _;
        if let Err(err) = tmp.set_permissions(fs::Permissions::from_mode(file_mode)) {
            drop(tmp);
            let _removed = fs::remove_file(&tmp_path);
            return Err(RescueError::Io {
                path: tmp_path.display().to_string(),
                detail: format!("failed to enforce mode {file_mode:#o}: {err}"),
            });
        }
    }

    let write_res = tmp.write_all(bytes).and_then(|()| tmp.sync_all());
    drop(tmp);
    if let Err(err) = write_res {
        let _removed = fs::remove_file(&tmp_path);
        return Err(RescueError::Io {
            path: tmp_path.display().to_string(),
            detail: err.to_string(),
        });
    }
    Ok((parent, tmp_path))
}

fn write_atomic_symlink_safe_mode(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> Result<(), RescueError> {
    let path_str = path.display().to_string();
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        return Err(RescueError::SymlinkRejected { path: path_str });
    }
    let (parent, tmp_path) = prepare_atomic_temp_file_with_mode(path, bytes, mode)?;

    // Re-check target path immediately prior to rename to fail closed on symlink races.
    if let Ok(meta) = fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.is_file())
    {
        let _removed = fs::remove_file(&tmp_path);
        return Err(RescueError::SymlinkRejected { path: path_str });
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _removed = fs::remove_file(&tmp_path);
        return Err(RescueError::Io {
            path: path_str,
            detail: format!("atomic rename failed: {err}"),
        });
    }
    if let Ok(dir) = File::open(&parent) {
        let _synced = dir.sync_all();
    }
    Ok(())
}

/// Atomically persist `bytes` to `path` via sibling `create_new(true)` + `sync_all` + `rename`
/// + parent directory `sync_all`, failing closed on any symlink target or symlink parent.
pub(crate) fn write_atomic_symlink_safe(path: &Path, bytes: &[u8]) -> Result<(), RescueError> {
    write_atomic_symlink_safe_mode(path, bytes, None)
}

/// Atomically persist secret material to `path` with strict `0o600` owner-only permissions.
pub(crate) fn write_atomic_secret_symlink_safe(
    path: &Path,
    bytes: &[u8],
) -> Result<(), RescueError> {
    write_atomic_symlink_safe_mode(path, bytes, Some(SECRET_KEY_FILE_MODE))
}

fn write_atomic_new_symlink_safe_mode(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
) -> Result<(), RescueError> {
    let path_str = path.display().to_string();
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(RescueError::SymlinkRejected { path: path_str });
            }
            return Err(RescueError::Io {
                path: path_str,
                detail: "target file already exists".to_owned(),
            });
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(RescueError::Io {
                path: path_str,
                detail: err.to_string(),
            });
        }
    }
    let (parent, tmp_path) = prepare_atomic_temp_file_with_mode(path, bytes, mode)?;

    if let Err(err) = fs::hard_link(&tmp_path, path) {
        let _removed = fs::remove_file(&tmp_path);
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            if let Ok(meta) = fs::symlink_metadata(path)
                && (meta.file_type().is_symlink() || !meta.is_file())
            {
                return Err(RescueError::SymlinkRejected { path: path_str });
            }
            return Err(RescueError::Io {
                path: path_str,
                detail: "target file already exists".to_owned(),
            });
        }
        return Err(RescueError::Io {
            path: path_str,
            detail: format!("atomic link failed: {err}"),
        });
    }
    let _removed = fs::remove_file(&tmp_path);
    if let Ok(dir) = File::open(&parent) {
        let _synced = dir.sync_all();
    }
    Ok(())
}

/// Atomically create a brand-new secret regular file at `path` with strict `0o600` owner-only
/// permissions, failing closed if `path` already exists or is a symlink/non-regular path.
pub(crate) fn write_atomic_new_secret_symlink_safe(
    path: &Path,
    bytes: &[u8],
) -> Result<(), RescueError> {
    write_atomic_new_symlink_safe_mode(path, bytes, Some(SECRET_KEY_FILE_MODE))
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    const CURRENT_GEN: &str =
        "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-nixos-system-aspen1-25.05";
    const BLESSED_GEN: &str =
        "/nix/store/zyxwvsqrpnmlkjihgfdcba9876543210-nixos-system-aspen1-25.05";
    const UNBLESSED_GEN: &str =
        "/nix/store/11111111111111111111111111111111-nixos-system-aspen1-25.05";

    static HOST_TEST_SEQ: AtomicU64 = AtomicU64::new(1);

    struct ScopedHostEnv {
        root: PathBuf,
        config: SystemRescueHostConfig,
    }

    fn find_true_binary() -> Result<PathBuf, RescueError> {
        for candidate in [
            "/run/current-system/sw/bin/true",
            "/usr/bin/true",
            "/bin/true",
        ] {
            let p = PathBuf::from(candidate);
            if p.is_file() {
                return Ok(p);
            }
        }
        if let Some(path_var) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_var) {
                let candidate = dir.join("true");
                if candidate.is_file() {
                    return Ok(candidate);
                }
            }
        }
        Err(RescueError::CommandFailed {
            program: "true".to_owned(),
            detail: "could not locate `true` binary for bounded-exec test".to_owned(),
        })
    }

    impl ScopedHostEnv {
        fn new(tag: &str) -> Result<Self, RescueError> {
            let true_bin = find_true_binary()?;
            let seq = HOST_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "onixos-rescue-host-{tag}-{}-{seq}",
                std::process::id()
            ));
            let boot_entries_dir = root.join("boot/loader/entries");
            let profiles_dir = root.join("nix/var/nix/profiles");
            let state_dir = root.join("var/lib/onixos-boot");
            let gc_dir = root.join("nix/var/onixos");
            for dir in [&boot_entries_dir, &profiles_dir, &state_dir, &gc_dir] {
                fs::create_dir_all(dir).map_err(|err| RescueError::Io {
                    path: dir.display().to_string(),
                    detail: err.to_string(),
                })?;
            }
            let current_system_path = root.join("current-system");
            let status = Command::new("ln")
                .arg("-s")
                .arg(CURRENT_GEN)
                .arg(&current_system_path)
                .status()
                .map_err(|err| RescueError::Io {
                    path: current_system_path.display().to_string(),
                    detail: err.to_string(),
                })?;
            assert!(status.success());

            let blessed_generation_path = state_dir.join("blessed-generation.json");
            fs::write(
                &blessed_generation_path,
                format!(r#"{{"generation":"{BLESSED_GEN}"}}"#),
            )
            .map_err(|err| RescueError::Io {
                path: blessed_generation_path.display().to_string(),
                detail: err.to_string(),
            })?;

            let boot_entry = boot_entries_dir.join("nixos-generation-42.conf");
            fs::write(
                &boot_entry,
                format!(
                    "title NixOS Gen 42\nlinux /efi/nixos/kernel\noptions init={BLESSED_GEN}/init\n"
                ),
            )
            .map_err(|err| RescueError::Io {
                path: boot_entry.display().to_string(),
                detail: err.to_string(),
            })?;

            let config = SystemRescueHostConfig {
                root_fs_path: root.clone(),
                current_system_path,
                system_profiles_dir: profiles_dir,
                system_profile_name: "system".to_owned(),
                blessed_generation_path,
                rollback_attempts_path: state_dir.join("rollback-attempts"),
                gc_lock_path: gc_dir.join("gc.lock"),
                boot_entries_dir,
                grub_cfg_path: root.join("boot/grub/grub.cfg"),
                onix_bin: true_bin.clone(),
                bootctl_bin: true_bin.clone(),
                grub_reboot_bin: true_bin.clone(),
                systemctl_bin: true_bin,
                command_timeout_ms: 5_000,
                max_rollback_attempts: 1,
            };
            Ok(Self { root, config })
        }
    }

    impl Drop for ScopedHostEnv {
        fn drop(&mut self) {
            let _removed = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn status_and_rollback_dry_run_then_apply_enforces_one_attempt_cap() -> Result<(), RescueError>
    {
        let env = ScopedHostEnv::new("rollback")?;
        let port = Arc::new(SystemRescueHostPort::new(env.config.clone()));
        let service = RescueService::new(port);

        let status = service.handle_request(&RescueRequest::Status)?;
        let RescueResponse::Status(payload) = status else {
            return Err(RescueError::InvalidRequest {
                reason: "expected Status response".to_owned(),
            });
        };
        assert_eq!(payload.current_system, CURRENT_GEN);
        assert_eq!(
            payload
                .blessed_generation
                .as_ref()
                .map(|b| b.generation.as_str()),
            Some(BLESSED_GEN)
        );
        assert_eq!(payload.rollback_attempts.attempts, 0);
        assert!(!payload.rollback_attempts.exhausted);

        // Non-blessed rollback target fails closed.
        let unblessed = service.handle_request(&RescueRequest::Rollback {
            target_generation: UNBLESSED_GEN.to_owned(),
            dry_run: true,
        });
        assert!(matches!(
            unblessed,
            Err(RescueError::RollbackTargetNotAuthorized { .. })
        ));

        // Dry-run succeeds without mutating rollback-attempts!
        let dry_res = service.handle_request(&RescueRequest::Rollback {
            target_generation: BLESSED_GEN.to_owned(),
            dry_run: true,
        })?;
        assert!(matches!(
            dry_res,
            RescueResponse::Rollback(RescueRollbackPayload {
                dry_run: true,
                boot_entry_verified: true,
                attempts_used: 0,
                staged: false,
                ..
            })
        ));
        assert!(!env.config.rollback_attempts_path.exists());

        // Live GC executes bounded-exec holding exclusive flock cleanly!
        let gc_res = service.handle_request(&RescueRequest::Gc {
            dry_run: true,
            min_free_mb: Some(512),
        })?;
        assert!(matches!(
            gc_res,
            RescueResponse::Gc(RescueGcPayload {
                dry_run: true,
                min_free_mb: Some(512),
                lock_acquired: true,
                exit_code: 0,
                ..
            })
        ));

        // Live rollback records attempt atomically and invokes bootctl via bounded-exec!
        let live_res = service.handle_request(&RescueRequest::Rollback {
            target_generation: BLESSED_GEN.to_owned(),
            dry_run: false,
        })?;
        assert!(matches!(
            live_res,
            RescueResponse::Rollback(RescueRollbackPayload {
                dry_run: false,
                attempts_used: 1,
                staged: true,
                ..
            })
        ));
        assert!(env.config.rollback_attempts_path.is_file());
        // Second attempt exceeds capped 1-attempt rollback guard!
        let second = service.handle_request(&RescueRequest::Rollback {
            target_generation: BLESSED_GEN.to_owned(),
            dry_run: false,
        });
        assert_eq!(
            second,
            Err(RescueError::RollbackAttemptsExceeded { used: 1, max: 1 })
        );

        // Reboot with matching current generation succeeds via bounded-exec.
        let reboot_res = service.handle_request(&RescueRequest::Reboot {
            confirm_generation: CURRENT_GEN.to_owned(),
        })?;
        assert!(matches!(
            reboot_res,
            RescueResponse::Reboot(RescueRebootPayload {
                scheduled: true,
                ..
            })
        ));
        Ok(())
    }

    #[test]
    fn symlinked_guard_and_blessed_files_and_mismatched_reboot_fail_closed()
    -> Result<(), RescueError> {
        let env = ScopedHostEnv::new("symlinks")?;
        let decoy = env.root.join("decoy.txt");
        fs::write(&decoy, "0\n").map_err(|err| RescueError::Io {
            path: decoy.display().to_string(),
            detail: err.to_string(),
        })?;
        let status = Command::new("ln")
            .arg("-s")
            .arg(&decoy)
            .arg(&env.config.rollback_attempts_path)
            .status()
            .map_err(|err| RescueError::Io {
                path: env.config.rollback_attempts_path.display().to_string(),
                detail: err.to_string(),
            })?;
        assert!(status.success());

        let port = Arc::new(SystemRescueHostPort::new(env.config.clone()));
        let service = RescueService::new(port);

        assert!(matches!(
            service.handle_request(&RescueRequest::Status),
            Err(RescueError::SymlinkRejected { .. })
        ));
        assert!(matches!(
            service.handle_request(&RescueRequest::Rollback {
                target_generation: BLESSED_GEN.to_owned(),
                dry_run: true,
            }),
            Err(RescueError::SymlinkRejected { .. })
        ));

        // Reboot with mismatched generation fails closed.
        let env2 = ScopedHostEnv::new("reboot-mismatch")?;
        let port2 = Arc::new(SystemRescueHostPort::new(env2.config.clone()));
        let service2 = RescueService::new(port2);
        assert!(matches!(
            service2.handle_request(&RescueRequest::Reboot {
                confirm_generation: BLESSED_GEN.to_owned(),
            }),
            Err(RescueError::RebootGenerationMismatch { .. })
        ));
        Ok(())
    }

    #[test]
    fn gc_lock_rejects_symlinks_and_concurrent_flock_holders() -> Result<(), RescueError> {
        let env = ScopedHostEnv::new("gclock")?;
        let held = GcLockGuard::try_acquire(&env.config.gc_lock_path)?;
        assert!(matches!(
            GcLockGuard::try_acquire(&env.config.gc_lock_path),
            Err(RescueError::GcLockBusy { .. })
        ));
        drop(held);

        // Replace lock file with a symlink and verify fail-closed rejection.
        let decoy = env.root.join("lock-decoy");
        fs::write(&decoy, "").map_err(|err| RescueError::Io {
            path: decoy.display().to_string(),
            detail: err.to_string(),
        })?;
        fs::remove_file(&env.config.gc_lock_path).map_err(|err| RescueError::Io {
            path: env.config.gc_lock_path.display().to_string(),
            detail: err.to_string(),
        })?;
        let status = Command::new("ln")
            .arg("-s")
            .arg(&decoy)
            .arg(&env.config.gc_lock_path)
            .status()
            .map_err(|err| RescueError::Io {
                path: env.config.gc_lock_path.display().to_string(),
                detail: err.to_string(),
            })?;
        assert!(status.success());
        assert!(matches!(
            GcLockGuard::try_acquire(&env.config.gc_lock_path),
            Err(RescueError::SymlinkRejected { .. })
        ));
        Ok(())
    }

    #[test]
    fn grub_cfg_entry_verification_matches_real_menuentry_and_rejects_substrings()
    -> Result<(), RescueError> {
        let env = ScopedHostEnv::new("grub")?;
        // Remove bootctl entry so lookup falls through to grub.cfg.
        fs::remove_dir_all(&env.config.boot_entries_dir).map_err(|err| RescueError::Io {
            path: env.config.boot_entries_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        if let Some(parent) = env.config.grub_cfg_path.parent() {
            fs::create_dir_all(parent).map_err(|err| RescueError::Io {
                path: parent.display().to_string(),
                detail: err.to_string(),
            })?;
        }
        fs::write(
            &env.config.grub_cfg_path,
            format!(
                "menuentry 'OnixOS Blessed Gen 41' {{\n  linux /kernel init={BLESSED_GEN}/init\n}}\n"
            ),
        )
        .map_err(|err| RescueError::Io {
            path: env.config.grub_cfg_path.display().to_string(),
            detail: err.to_string(),
        })?;

        let port = SystemRescueHostPort::new(env.config.clone());
        let matched = port.verify_boot_entry_exists(BLESSED_GEN)?;
        assert_eq!(matched.source_label(), "grub:OnixOS Blessed Gen 41");
        assert!(matches!(
            port.verify_boot_entry_exists(UNBLESSED_GEN),
            Err(RescueError::BootEntryNotFound { .. })
        ));
        Ok(())
    }
}
