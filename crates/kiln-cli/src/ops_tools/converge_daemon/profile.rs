//! Atomic zero-Nix system profile generation symlink swap and rollback I/O shell.

use std::ffi::OsString;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use bounded_exec::{
    CommandSpec, Disposition, EnvironmentMode, ExecutionLimits, Input, OutcomePolicy, RunRequest,
    TerminationScope,
};
use kiln_adapter_iroh::validate_nix_store_path;

use super::config::{
    ConvergeDaemonError, DEFAULT_NIX_STORE_DIR, MAX_CMD_CAPTURE_BYTES, MAX_PROFILE_DIR_ENTRIES,
    ProfileGenerationSwap,
};
use super::host_port::{pinned_tool_environment, resolve_executable_path};
use super::validation::{
    parse_profile_generation_link_name, resolve_store_path_on_disk, validate_profile_name,
};

static PROFILE_SWAP_TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn ensure_non_symlink_profile_dir(
    profile_dir: &Path,
    stage: &str,
) -> Result<PathBuf, ConvergeDaemonError> {
    let meta = fs::symlink_metadata(profile_dir).map_err(|err| ConvergeDaemonError::Io {
        path: profile_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!(
                "refusing symlink or non-directory profile_dir '{}'",
                profile_dir.display()
            ),
        });
    }
    if profile_dir.is_absolute() {
        Ok(profile_dir.to_path_buf())
    } else {
        let cwd = std::env::current_dir().map_err(|err| ConvergeDaemonError::Io {
            path: profile_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        Ok(cwd.join(profile_dir))
    }
}

pub(super) fn create_symlink_atomic(
    abs_dir: &Path,
    target: &str,
    dest_path: &Path,
    stage: &str,
    timeout_ms: u64,
) -> Result<(), ConvergeDaemonError> {
    let ln_bin = resolve_executable_path("ln").ok_or_else(|| ConvergeDaemonError::HostPort {
        stage: stage.to_owned(),
        detail: "required executable 'ln' not found on PATH".to_owned(),
    })?;
    let dest_name = dest_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| ConvergeDaemonError::InvalidConfig {
            reason: format!("invalid symlink destination '{}'", dest_path.display()),
        })?;
    let nonce = PROFILE_SWAP_TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = abs_dir.join(format!(".{dest_name}.tmp.{}.{nonce}", std::process::id()));
    let tmp_str = tmp_path.to_string_lossy().into_owned();

    let limits = ExecutionLimits {
        timeout_ms: timeout_ms.max(1_000),
        stdin_max_bytes: 4_096,
        stdout_max_bytes: MAX_CMD_CAPTURE_BYTES,
        stderr_max_bytes: MAX_CMD_CAPTURE_BYTES,
        poll_interval_ms: 25,
        teardown_timeout_ms: 5_000,
    };
    let outcome_policy = OutcomePolicy::new(vec![0], true, true).map_err(|err| {
        ConvergeDaemonError::InvalidConfig {
            reason: format!("invalid bounded-exec outcome policy: {err:?}"),
        }
    })?;
    let output = bounded_exec::run(RunRequest {
        command: CommandSpec {
            program: ln_bin,
            args: vec![
                OsString::from("-s"),
                OsString::from("--"),
                OsString::from(target),
                OsString::from(&tmp_str),
            ],
            current_dir: PathBuf::from("/"),
            environment_mode: EnvironmentMode::Clear,
            environment: pinned_tool_environment(),
            input: Input::Null,
        },
        limits,
        termination_scope: TerminationScope::ProcessGroup,
        outcome_policy,
    })
    .map_err(|err| ConvergeDaemonError::HostPort {
        stage: stage.to_owned(),
        detail: format!("failed to run 'ln -s' for '{}': {err}", dest_path.display()),
    })?;

    match output.disposition {
        Disposition::Succeeded => {}
        Disposition::TimedOut => {
            if let Err(rm_err) = fs::remove_file(&tmp_path)
                && rm_err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!(
                    "onixos-converged: warning: failed to remove timed-out tmp link '{}': {rm_err}",
                    tmp_path.display()
                );
            }
            return Err(ConvergeDaemonError::Timeout {
                operation: format!("{stage}:ln"),
                timeout_ms,
            });
        }
        Disposition::ExitFailed | Disposition::Cancelled | Disposition::OutputLimitExceeded(_) => {
            if let Err(rm_err) = fs::remove_file(&tmp_path)
                && rm_err.kind() != std::io::ErrorKind::NotFound
            {
                eprintln!(
                    "onixos-converged: warning: failed to remove failed tmp link '{}': {rm_err}",
                    tmp_path.display()
                );
            }
            let stderr = String::from_utf8_lossy(&output.stderr.bytes);
            return Err(ConvergeDaemonError::HostPort {
                stage: stage.to_owned(),
                detail: format!(
                    "'ln -s' failed (exit={:?}): {}",
                    output.exit_code,
                    stderr.trim()
                ),
            });
        }
    }

    if let Err(err) = fs::rename(&tmp_path, dest_path) {
        if let Err(rm_err) = fs::remove_file(&tmp_path) {
            eprintln!(
                "onixos-converged: warning: failed to remove tmp link '{}' after rename error: {rm_err}",
                tmp_path.display()
            );
        }
        return Err(ConvergeDaemonError::Io {
            path: dest_path.display().to_string(),
            detail: err.to_string(),
        });
    }

    if let Ok(dir_handle) = File::open(abs_dir)
        && let Err(err) = dir_handle.sync_all()
    {
        return Err(ConvergeDaemonError::Io {
            path: abs_dir.display().to_string(),
            detail: format!("failed to fsync profile directory: {err}"),
        });
    }
    Ok(())
}

pub(super) fn read_active_profile_generation_num(
    profile_dir: &Path,
    profile_name: &str,
    stage: &str,
) -> Result<Option<u64>, ConvergeDaemonError> {
    let profile_link_path = profile_dir.join(profile_name);
    let meta = match fs::symlink_metadata(&profile_link_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(ConvergeDaemonError::Io {
                path: profile_link_path.display().to_string(),
                detail: err.to_string(),
            });
        }
    };
    if !meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: stage.to_owned(),
            detail: format!(
                "refusing non-symlink profile path '{}'",
                profile_link_path.display()
            ),
        });
    }
    let link_target = fs::read_link(&profile_link_path).map_err(|err| ConvergeDaemonError::Io {
        path: profile_link_path.display().to_string(),
        detail: err.to_string(),
    })?;
    let Some(target_name) = link_target.file_name().and_then(|n| n.to_str()) else {
        return Ok(None);
    };
    Ok(parse_profile_generation_link_name(
        profile_name,
        target_name,
    ))
}

pub(super) fn find_profile_generation_num_for_store_path(
    profile_dir: &Path,
    profile_name: &str,
    store_path: &str,
) -> Result<Option<u64>, ConvergeDaemonError> {
    validate_profile_name(profile_name)?;
    validate_nix_store_path(store_path, "store_path")?;
    let abs_dir = ensure_non_symlink_profile_dir(profile_dir, "find_profile_generation")?;
    let mut best_num: Option<u64> = None;
    let mut entry_count: usize = 0;

    let read_dir = fs::read_dir(&abs_dir).map_err(|err| ConvergeDaemonError::Io {
        path: abs_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    for entry_res in read_dir {
        entry_count = entry_count.saturating_add(1);
        if entry_count > MAX_PROFILE_DIR_ENTRIES {
            let max_u64 = u64::try_from(MAX_PROFILE_DIR_ENTRIES).map_err(|_| {
                ConvergeDaemonError::InvalidConfig {
                    reason: "MAX_PROFILE_DIR_ENTRIES overflow".to_owned(),
                }
            })?;
            return Err(ConvergeDaemonError::InputTooLarge {
                len: max_u64.saturating_add(1),
                max: max_u64,
            });
        }
        let entry = entry_res.map_err(|err| ConvergeDaemonError::Io {
            path: abs_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let Some(name_str) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(gen_num) = parse_profile_generation_link_name(profile_name, &name_str) else {
            continue;
        };
        let entry_path = entry.path();
        let meta = fs::symlink_metadata(&entry_path).map_err(|err| ConvergeDaemonError::Io {
            path: entry_path.display().to_string(),
            detail: err.to_string(),
        })?;
        if !meta.file_type().is_symlink() {
            continue;
        }
        let target = fs::read_link(&entry_path).map_err(|err| ConvergeDaemonError::Io {
            path: entry_path.display().to_string(),
            detail: err.to_string(),
        })?;
        if target.to_string_lossy() == store_path {
            best_num = Some(best_num.map_or(gen_num, |prev| prev.max(gen_num)));
        }
    }
    Ok(best_num)
}

/// Pure zero-Nix atomic profile generation swap against `/nix/store`.
///
/// Scans `profile_dir` (bounded to 4,096 entries) for `<profile_name>-<N>-link` symlinks,
/// computes `next_gen = max_n.checked_add(1)`, validates `target_gen_store_path` via
/// [`validate_nix_store_path`] and confirms it exists on disk, atomically creates
/// `<profile_name>-<next_gen>-link`, and atomically flips `<profile_name>` via temp symlink
/// + `rename` + directory fsync (zero `std::os::unix`, zero `nix-env`!).
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid profile name/store path, symlinked `profile_dir`,
/// non-symlink profile collision, missing store target, or I/O error.
pub fn switch_profile_generation_atomic(
    profile_dir: &Path,
    profile_name: &str,
    target_gen_store_path: &str,
) -> Result<ProfileGenerationSwap, ConvergeDaemonError> {
    switch_profile_generation_atomic_in_store(
        profile_dir,
        profile_name,
        target_gen_store_path,
        Path::new(DEFAULT_NIX_STORE_DIR),
    )
}

/// Pure zero-Nix atomic profile generation swap validating target existence under `store_root`.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on validation, symlink-safety, existence, or atomic swap failure.
pub fn switch_profile_generation_atomic_in_store(
    profile_dir: &Path,
    profile_name: &str,
    target_gen_store_path: &str,
    store_root: &Path,
) -> Result<ProfileGenerationSwap, ConvergeDaemonError> {
    const STAGE: &str = "switch_profile_generation_atomic";
    validate_profile_name(profile_name)?;
    let abs_dir = ensure_non_symlink_profile_dir(profile_dir, STAGE)?;
    let disk_target = resolve_store_path_on_disk(store_root, target_gen_store_path)?;
    let target_meta =
        fs::symlink_metadata(&disk_target).map_err(|err| ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "target generation store path '{}' does not exist on disk at '{}': {err}",
                target_gen_store_path,
                disk_target.display()
            ),
        })?;
    if target_meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "refusing symlink target generation store path '{}'",
                disk_target.display()
            ),
        });
    }

    let mut max_n: Option<u64> = None;
    let mut entry_count: usize = 0;
    let read_dir = fs::read_dir(&abs_dir).map_err(|err| ConvergeDaemonError::Io {
        path: abs_dir.display().to_string(),
        detail: err.to_string(),
    })?;
    for entry_res in read_dir {
        entry_count = entry_count.saturating_add(1);
        if entry_count > MAX_PROFILE_DIR_ENTRIES {
            let max_u64 = u64::try_from(MAX_PROFILE_DIR_ENTRIES).map_err(|_| {
                ConvergeDaemonError::InvalidConfig {
                    reason: "MAX_PROFILE_DIR_ENTRIES overflow".to_owned(),
                }
            })?;
            return Err(ConvergeDaemonError::InputTooLarge {
                len: max_u64.saturating_add(1),
                max: max_u64,
            });
        }
        let entry = entry_res.map_err(|err| ConvergeDaemonError::Io {
            path: abs_dir.display().to_string(),
            detail: err.to_string(),
        })?;
        let Some(name_str) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(gen_num) = parse_profile_generation_link_name(profile_name, &name_str) else {
            continue;
        };
        let entry_path = entry.path();
        let meta = fs::symlink_metadata(&entry_path).map_err(|err| ConvergeDaemonError::Io {
            path: entry_path.display().to_string(),
            detail: err.to_string(),
        })?;
        if !meta.file_type().is_symlink() {
            return Err(ConvergeDaemonError::HostPort {
                stage: STAGE.to_owned(),
                detail: format!(
                    "refusing non-symlink generation entry '{}'",
                    entry_path.display()
                ),
            });
        }
        max_n = Some(max_n.map_or(gen_num, |prev| prev.max(gen_num)));
    }

    let prev_gen_num = read_active_profile_generation_num(&abs_dir, profile_name, STAGE)?;
    let new_gen_num = match max_n {
        Some(n) => n
            .checked_add(1)
            .ok_or_else(|| ConvergeDaemonError::InvalidConfig {
                reason: "profile generation number overflowed u64".to_owned(),
            })?,
        None => 1,
    };

    let new_gen_link_name = format!("{profile_name}-{new_gen_num}-link");
    let new_gen_link_path = abs_dir.join(&new_gen_link_name);
    let profile_link_path = abs_dir.join(profile_name);

    create_symlink_atomic(
        &abs_dir,
        target_gen_store_path,
        &new_gen_link_path,
        STAGE,
        30_000,
    )?;
    create_symlink_atomic(
        &abs_dir,
        &new_gen_link_name,
        &profile_link_path,
        STAGE,
        30_000,
    )?;

    Ok(ProfileGenerationSwap {
        profile_dir: abs_dir,
        profile_name: profile_name.to_owned(),
        prev_gen_num,
        new_gen_num,
        new_gen_link_path,
        profile_link_path,
        target_gen_store_path: target_gen_store_path.to_owned(),
    })
}

/// Pure zero-Nix atomic rollback flipping `<profile_name>` back to an existing
/// `<profile_name>-<prev_gen_num>-link` symlink without invoking `nix-env`.
///
/// # Errors
/// Returns [`ConvergeDaemonError`] on invalid profile name/gen number, missing or non-symlink
/// target generation link, invalid target store path, or atomic rename failure.
pub fn rollback_profile_generation_atomic(
    profile_dir: &Path,
    profile_name: &str,
    prev_gen_num: u64,
) -> Result<ProfileGenerationSwap, ConvergeDaemonError> {
    const STAGE: &str = "rollback_profile_generation_atomic";
    validate_profile_name(profile_name)?;
    if prev_gen_num == 0 {
        return Err(ConvergeDaemonError::InvalidConfig {
            reason: "prev_gen_num must be >= 1".to_owned(),
        });
    }
    let abs_dir = ensure_non_symlink_profile_dir(profile_dir, STAGE)?;
    let target_link_name = format!("{profile_name}-{prev_gen_num}-link");
    let target_link_path = abs_dir.join(&target_link_name);
    let target_meta =
        fs::symlink_metadata(&target_link_path).map_err(|err| ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "rollback target link '{}' not found: {err}",
                target_link_path.display()
            ),
        })?;
    if !target_meta.file_type().is_symlink() {
        return Err(ConvergeDaemonError::HostPort {
            stage: STAGE.to_owned(),
            detail: format!(
                "refusing non-symlink rollback target '{}'",
                target_link_path.display()
            ),
        });
    }
    let resolved_store_target =
        fs::read_link(&target_link_path).map_err(|err| ConvergeDaemonError::Io {
            path: target_link_path.display().to_string(),
            detail: err.to_string(),
        })?;
    let target_gen_store_path = resolved_store_target.to_string_lossy().into_owned();
    validate_nix_store_path(&target_gen_store_path, "rollback_gen_store_path")?;

    let rolled_from = read_active_profile_generation_num(&abs_dir, profile_name, STAGE)?;
    let profile_link_path = abs_dir.join(profile_name);
    create_symlink_atomic(
        &abs_dir,
        &target_link_name,
        &profile_link_path,
        STAGE,
        30_000,
    )?;

    Ok(ProfileGenerationSwap {
        profile_dir: abs_dir,
        profile_name: profile_name.to_owned(),
        prev_gen_num: rolled_from,
        new_gen_num: prev_gen_num,
        new_gen_link_path: target_link_path,
        profile_link_path,
        target_gen_store_path,
    })
}
